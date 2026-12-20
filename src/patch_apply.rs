//! Operator-only single-file edits in a quiescent, separate disposable checkout.
use crate::{patch_check, store::Store, worker_read::open_beneath, workspace::MAX_READ_BYTES};
use anyhow::{ensure, Context, Result};
use cap_std::fs::{Dir, OpenOptions, OpenOptionsExt};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt as StdOpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub const TOOL: &str = "worker.patch_apply";

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Apply {
    checkout: PathBuf,
    device: u64,
    inode: u64,
    check: Value,
}

fn digest(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

fn directory(path: &Path) -> Result<File> {
    Ok(File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)?)
}

fn read_target(root: &File, path: &Path) -> Result<(String, std::fs::Metadata)> {
    let file = open_beneath(
        root,
        path,
        libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
    )?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1 && meta.len() <= MAX_READ_BYTES as u64,
        "expected a bounded single-link regular file"
    );
    let mut data = String::new();
    file.take(MAX_READ_BYTES as u64 + 1)
        .read_to_string(&mut data)?;
    ensure!(data.len() <= MAX_READ_BYTES, "target too large");
    Ok((data, meta))
}

struct Prepared {
    parent: Dir,
    name: String,
    content: String,
    base: String,
    mode: u32,
}

impl Prepared {
    fn replace(&self, action: &str) -> Result<()> {
        let staging = format!(".ollo-edit-{action}");
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        let mut file = self.parent.open_with(&staging, &options)?;
        file.write_all(self.content.as_bytes())?;
        let file = file.into_std();
        file.set_permissions(std::fs::Permissions::from_mode(self.mode))?;
        file.sync_all()?;
        drop(file);
        let root = self.parent.try_clone()?.into_std_file();
        ensure!(
            read_target(&root, Path::new(&self.name))?.0 == self.base,
            "checkout changed during staging"
        );
        self.parent.rename(&staging, &self.parent, &self.name)?;
        root.sync_all()?;
        ensure!(
            read_target(&root, Path::new(&self.name))?.0 == self.content,
            "result readback failed"
        );
        Ok(())
    }
}

impl Store {
    pub(crate) fn apply_plan(
        &mut self,
        agent: &str,
        worker: &str,
        target: &str,
        base: &str,
        checkout: &Path,
    ) -> Result<(Apply, File, File)> {
        patch_check::validate_target(target)?;
        ensure!(
            !target
                .split('/')
                .any(|s| s.eq_ignore_ascii_case(".git") || s.starts_with(".ollo-")),
            "reserved edit path"
        );
        let (workspace, dev, ino): (String, String, String) = self.conn.query_row(
            "SELECT workspace,workspace_device,workspace_inode FROM agents WHERE id=?1",
            [agent],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let workspace = Path::new(&workspace);
        let checkout = checkout.canonicalize()?;
        ensure!(
            !checkout.starts_with(workspace)
                && !workspace.starts_with(&checkout)
                && !self.db_path.starts_with(&checkout),
            "checkout must be separate from workspace and database"
        );
        let source = directory(workspace)?;
        let src = source.metadata()?;
        ensure!(
            src.is_dir() && src.dev().to_string() == dev && src.ino().to_string() == ino,
            "workspace identity changed"
        );
        let root = directory(&checkout)?;
        let meta = root.metadata()?;
        ensure!(
            meta.is_dir() && (meta.dev(), meta.ino()) != (src.dev(), src.ino()),
            "invalid checkout directory"
        );
        let check = self.check_worker_patch_snapshot(
            agent,
            worker,
            target,
            patch_check::CheckKind::EditAgainstRead,
            Some(base),
        )?;
        ensure!(
            check["status"] == "passed" && check["base_sha256"] != check["result_sha256"],
            "expected an applicable nonempty edit"
        );
        Ok((
            Apply {
                checkout,
                device: meta.dev(),
                inode: meta.ino(),
                check,
            },
            source,
            root,
        ))
    }

    pub fn request_worker_patch_apply(
        &mut self,
        agent: &str,
        worker: &str,
        target: &str,
        base: &str,
        checkout: &Path,
    ) -> Result<String> {
        let (plan, _, _) = self.apply_plan(agent, worker, target, base, checkout)?;
        self.propose(agent, TOOL, serde_json::to_value(plan)?)
    }

    fn prepare_edit(&mut self, agent: &str, plan: &Apply) -> Result<Prepared> {
        let field = |key: &str| plan.check[key].as_str().context("invalid edit check");
        let target = field("target")?;
        let worker = field("action_id")?;
        let (current, source, root) = self.apply_plan(
            agent,
            worker,
            target,
            field("base_action_id")?,
            &plan.checkout,
        )?;
        ensure!(current == *plan, "checkout or proposal changed");
        let path = Path::new(target);
        let (base, source_meta) = read_target(&source, path)?;
        ensure!(digest(&base) == field("base_sha256")?, "workspace changed");
        let parent_path = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let parent = open_beneath(&root, parent_path, libc::O_RDONLY | libc::O_DIRECTORY)?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("missing filename")?;
        let (copy, meta) = read_target(&parent, Path::new(name))?;
        ensure!(
            (meta.dev(), meta.ino()) != (source_meta.dev(), source_meta.ino()),
            "checkout aliases workspace file"
        );
        ensure!(copy == base, "checkout changed");
        let mode = meta.mode() & 0o7777;
        ensure!(
            mode & 0o7111 == 0 && mode & 0o600 == 0o600 && meta.uid() == parent.metadata()?.uid(),
            "expected owner-writable non-executable checkout file"
        );
        let review = self.worker_review(agent, worker)?;
        let proposal = review["proposal"]["content"]
            .as_str()
            .context("missing proposal")?;
        ensure!(
            digest(proposal) == field("proposal_sha256")?,
            "proposal changed"
        );
        let content =
            patch_check::apply_to_snapshot(proposal, target, &base).map_err(anyhow::Error::msg)?;
        ensure!(
            content.len() <= MAX_READ_BYTES && digest(&content) == field("result_sha256")?,
            "unexpected or oversized result"
        );
        Ok(Prepared {
            parent: Dir::from_std_file(parent),
            name: name.to_owned(),
            content,
            base,
            mode,
        })
    }

    pub fn execute_worker_patch_apply(&mut self, agent: &str, action: &str) -> Result<Value> {
        uuid::Uuid::parse_str(action)?;
        let args: String = self.conn.query_row(
            "SELECT args FROM actions WHERE agent_id=?1 AND id=?2 AND tool=?3",
            params![agent, action, TOOL],
            |r| r.get(0),
        )?;
        let plan: Apply = serde_json::from_str(&args)?;
        self.claim_action(agent, action)?;
        let edit = match self.prepare_edit(agent, &plan) {
            Ok(edit) => edit,
            Err(e) => {
                self.finish_action(agent, action, false, "edit preflight failed before staging")?;
                return Err(e);
            }
        };
        if let Err(e) = edit.replace(action) {
            self.mark_action_uncertain(agent, action)?;
            return Err(e.context("inspect checkout and staging file before reconciliation"));
        }
        let result = json!({"worker_action_id":plan.check["action_id"],"target":plan.check["target"],
            "base_sha256":plan.check["base_sha256"],"proposal_sha256":plan.check["proposal_sha256"],
            "result_sha256":digest(&edit.content),"bytes":edit.content.len(),"verified":false,"code_executed":false});
        self.finish_action(agent, action, true, &result.to_string())?;
        Ok(result)
    }
}
