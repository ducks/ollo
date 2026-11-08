//! Minimal mediated workspace file access. This is not a command sandbox.
use crate::store::{event, Store};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Read;
use std::path::{Component, Path};

pub const READ_TOOL: &str = "workspace.read";
pub const MAX_READ_BYTES: usize = 8192;
pub const WRITE_NEW_TOOL: &str = "workspace.write_new";
pub const MAX_WRITE_BYTES: usize = 8192;

pub(crate) fn canonical_model_tool(name: &str) -> Option<&'static str> {
    match name {
        "workspace_read" => Some(READ_TOOL),
        "workspace_write_new" => Some(WRITE_NEW_TOOL),
        _ => None,
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
}

#[derive(Debug, Serialize)]
pub struct ReadResult {
    pub path: String,
    pub content: String,
    pub bytes: usize,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    content: String,
}

#[derive(Debug, Serialize)]
pub struct WriteResult {
    pub path: String,
    pub bytes: usize,
    pub sha256: String,
}

fn validate_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty() && path.len() <= 4096,
        "invalid workspace path"
    );
    ensure!(
        Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "workspace path must contain only relative normal components"
    );
    Ok(())
}

/// Validate a model-authored tool proposal before it enters the action journal.
pub(crate) fn validate_tool_request(tool: &str, args: &serde_json::Value) -> Result<()> {
    match tool {
        READ_TOOL => {
            let input: ReadArgs = serde_json::from_value(args.clone())?;
            validate_path(&input.path)
        }
        WRITE_NEW_TOOL => {
            let input: WriteArgs = serde_json::from_value(args.clone())?;
            validate_path(&input.path)?;
            ensure!(
                input.content.len() <= MAX_WRITE_BYTES,
                "workspace content exceeds write limit"
            );
            Ok(())
        }
        _ => anyhow::bail!("unsupported tool"),
    }
}

impl Store {
    /// Bind the current workspace identity for a pre-v6 agent. This is an
    /// explicit operator action and changes the policy revision.
    #[cfg(unix)]
    pub fn pin_workspace(&mut self, agent: &str) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let info = self.inspect(agent)?;
        ensure!(
            matches!(info.state.as_str(), "created" | "ready" | "paused"),
            "workspace cannot be rebound while work is pending"
        );
        let path = Path::new(&info.workspace);
        ensure!(
            path.canonicalize()? == path,
            "workspace path changed or became a symlink"
        );
        ensure!(
            !self.db_path.starts_with(path),
            "workspace cannot contain the Ollo database"
        );
        let metadata = std::fs::metadata(path)?;
        ensure!(metadata.is_dir(), "workspace must be a directory");
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute("UPDATE agents SET workspace_device=?2,workspace_inode=?3,policy_revision=policy_revision+1 WHERE id=?1",params![agent,metadata.dev().to_string(),metadata.ino().to_string()])?;
        event(
            &tx,
            agent,
            "workspace_pinned",
            json!({"device":metadata.dev().to_string(),"inode":metadata.ino().to_string()}),
        )?;
        tx.commit()?;
        Ok(())
    }
    #[cfg(not(unix))]
    pub fn pin_workspace(&mut self, _agent: &str) -> Result<()> {
        anyhow::bail!("workspace tools are unavailable on this platform")
    }

    pub fn request_workspace_read(&mut self, agent: &str, path: &str) -> Result<String> {
        validate_path(path)?;
        self.propose(agent, READ_TOOL, json!({"path":path}))
    }

    pub fn request_workspace_write_new(
        &mut self,
        agent: &str,
        path: &str,
        content: &str,
    ) -> Result<String> {
        validate_path(path)?;
        ensure!(
            content.len() <= MAX_WRITE_BYTES,
            "workspace content exceeds write limit"
        );
        self.propose(
            agent,
            WRITE_NEW_TOOL,
            json!({"path":path,"content":content}),
        )
    }

    /// Create a new file without replacing any existing path. Failures after
    /// dispatch are uncertain because the file may already have been linked.
    #[cfg(unix)]
    pub fn execute_workspace_write_new(
        &mut self,
        agent: &str,
        action: &str,
    ) -> Result<WriteResult> {
        use cap_std::ambient_authority;
        use cap_std::fs::{Dir, MetadataExt, OpenOptions, OpenOptionsExt};
        use sha2::{Digest, Sha256};
        use std::io::Write;
        let (tool,args,workspace,device,inode):(String,String,String,Option<String>,Option<String>)=self.conn.query_row(
            "SELECT a.tool,a.args,g.workspace,g.workspace_device,g.workspace_inode FROM actions a JOIN agents g ON g.id=a.agent_id WHERE a.id=?1 AND a.agent_id=?2",params![action,agent],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).context("action not found")?;
        ensure!(tool == WRITE_NEW_TOOL, "action is not a workspace write");
        let input: WriteArgs =
            serde_json::from_str(&args).context("invalid workspace write arguments")?;
        validate_path(&input.path)?;
        ensure!(
            input.content.len() <= MAX_WRITE_BYTES,
            "workspace content exceeds write limit"
        );
        let expected_device =
            device.context("workspace identity is not pinned; use pin-workspace")?;
        let expected_inode =
            inode.context("workspace identity is not pinned; use pin-workspace")?;
        ensure!(
            !self.db_path.starts_with(Path::new(&workspace)),
            "workspace cannot contain the Ollo database"
        );
        self.claim_action(agent, action)?;
        let write = (|| -> Result<WriteResult> {
            let dir = Dir::open_ambient_dir(&workspace, ambient_authority())
                .context("cannot open workspace")?;
            let root = dir.dir_metadata()?;
            ensure!(
                root.dev().to_string() == expected_device
                    && root.ino().to_string() == expected_inode,
                "workspace identity changed"
            );
            // Staging name is unguessable per action and remains in the pinned
            // workspace. A crash may leave it behind for reconciliation.
            let staging = format!(".ollo-write-{action}");
            let mut options = OpenOptions::new();
            options
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW);
            let mut file = dir
                .open_with(&staging, &options)
                .context("cannot create workspace staging file")?;
            file.write_all(input.content.as_bytes())?;
            file.sync_all()?;
            // link is atomic and fails when the destination already exists.
            dir.hard_link(&staging, &dir, &input.path)
                .context("cannot create destination")?;
            let parent = Path::new(&input.path)
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let mut directory_options = OpenOptions::new();
            directory_options.read(true);
            dir.open_with(parent, &directory_options)?.sync_all()?;
            dir.remove_file(&staging)?;
            dir.open_with(".", &directory_options)?.sync_all()?;
            Ok(WriteResult {
                path: input.path,
                bytes: input.content.len(),
                sha256: format!("{:x}", Sha256::digest(input.content.as_bytes())),
            })
        })();
        match write {
            Ok(result) => {
                self.finish_action(agent, action, true, &serde_json::to_string(&result)?)?;
                Ok(result)
            }
            Err(error) => {
                self.mark_action_uncertain(agent, action)?;
                Err(error.context("workspace write outcome requires reconciliation"))
            }
        }
    }
    #[cfg(not(unix))]
    pub fn execute_workspace_write_new(
        &mut self,
        _agent: &str,
        _action: &str,
    ) -> Result<WriteResult> {
        anyhow::bail!("workspace tools are unavailable on this platform")
    }

    /// The action is claimed before accessing the workspace. Read results are
    /// recorded in the journal and may contain sensitive project data.
    #[cfg(unix)]
    pub fn execute_workspace_read(&mut self, agent: &str, action: &str) -> Result<ReadResult> {
        use cap_std::ambient_authority;
        use cap_std::fs::{Dir, MetadataExt, OpenOptions, OpenOptionsExt};
        let (tool,args,workspace,device,inode):(String,String,String,Option<String>,Option<String>)=self.conn.query_row(
            "SELECT a.tool,a.args,g.workspace,g.workspace_device,g.workspace_inode FROM actions a JOIN agents g ON g.id=a.agent_id WHERE a.id=?1 AND a.agent_id=?2",params![action,agent],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).context("action not found")?;
        ensure!(tool == READ_TOOL, "action is not a workspace read");
        let input: ReadArgs =
            serde_json::from_str(&args).context("invalid workspace read arguments")?;
        validate_path(&input.path)?;
        let expected_device =
            device.context("workspace identity is not pinned; use pin-workspace")?;
        let expected_inode =
            inode.context("workspace identity is not pinned; use pin-workspace")?;
        ensure!(
            !self.db_path.starts_with(Path::new(&workspace)),
            "workspace cannot contain the Ollo database"
        );
        self.claim_action(agent, action)?;
        let read = (|| -> Result<ReadResult> {
            let dir = Dir::open_ambient_dir(&workspace, ambient_authority())
                .context("cannot open workspace")?;
            let root = dir.dir_metadata()?;
            ensure!(
                root.dev().to_string() == expected_device
                    && root.ino().to_string() == expected_inode,
                "workspace identity changed"
            );
            let mut options = OpenOptions::new();
            options
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
            let file = dir
                .open_with(&input.path, &options)
                .context("cannot open workspace file")?;
            let metadata = file.metadata()?;
            ensure!(
                metadata.is_file() && metadata.nlink() == 1,
                "workspace file must be a regular file without hard links"
            );
            let mut data = Vec::new();
            file.take((MAX_READ_BYTES + 1) as u64)
                .read_to_end(&mut data)?;
            ensure!(
                data.len() <= MAX_READ_BYTES,
                "workspace file exceeds read limit"
            );
            let bytes = data.len();
            let content = String::from_utf8(data).context("workspace file is not UTF-8")?;
            Ok(ReadResult {
                path: input.path,
                content,
                bytes,
            })
        })();
        match read {
            Ok(result) => {
                self.finish_action(agent, action, true, &serde_json::to_string(&result)?)?;
                Ok(result)
            }
            Err(error) => {
                self.finish_action(agent, action, false, "workspace read failed")?;
                Err(error)
            }
        }
    }
    #[cfg(not(unix))]
    pub fn execute_workspace_read(&mut self, _agent: &str, _action: &str) -> Result<ReadResult> {
        anyhow::bail!("workspace tools are unavailable on this platform")
    }
}
