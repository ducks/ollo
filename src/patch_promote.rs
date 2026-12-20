//! Create one local review branch without checking it out or using the user's index.
use crate::{
    patch_apply, patch_check, patch_verify,
    store::{event, finish_action_tx, Store},
};
use anyhow::{ensure, Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub const TOOL: &str = "worker.patch_promote";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Promotion {
    repo: PathBuf,
    device: u64,
    inode: u64,
    base: String,
    branch: String,
    subject: String,
    target: String,
    report: Value,
    verification_hash: String,
    proposal_sha256: String,
    base_sha256: String,
}

fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}
fn oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(crate) struct Git {
    repo: PathBuf,
    temp: tempfile::TempDir,
}

impl Git {
    pub(crate) fn open(repo: &Path) -> Result<Self> {
        let repo = repo.canonicalize()?;
        ensure!(
            repo.join(".git").symlink_metadata()?.is_dir(),
            "expected a trusted repository root with a local .git directory"
        );
        Ok(Self {
            repo,
            temp: tempfile::tempdir()?,
        })
    }

    fn run(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>> {
        let mut cmd = Command::new("/usr/bin/git");
        for (name, _) in std::env::vars_os() {
            if name.as_encoded_bytes().starts_with(b"GIT_") {
                cmd.env_remove(name);
            }
        }
        let mut child = cmd
            .current_dir(&self.repo)
            .env("GIT_INDEX_FILE", self.temp.path().join("index"))
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args([
                "--no-replace-objects",
                "--git-dir=.git",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.splitIndex=false",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let written = child.stdin.take().unwrap().write_all(input);
        let out = child.wait_with_output()?;
        ensure!(
            out.status.success(),
            "git {} failed: {}",
            args[0],
            String::from_utf8_lossy(&out.stderr).trim()
        );
        written?;
        Ok(out.stdout)
    }

    fn object(&self, args: &[&str], input: &[u8]) -> Result<String> {
        let id = String::from_utf8(self.run(args, input)?)?.trim().to_owned();
        ensure!(oid(&id), "invalid Git object ID");
        Ok(id)
    }

    fn blob(&self, base: &str, name: &str) -> Result<Vec<u8>> {
        patch_check::validate_target(name)?;
        let entry = self.run(&["ls-tree", "-z", base, "--", name], &[])?;
        let (header, path) = std::str::from_utf8(&entry)?
            .split_once('\t')
            .context("missing manifest input in base")?;
        ensure!(
            path.strip_suffix('\0') == Some(name),
            "unexpected tree entry"
        );
        let id = header
            .strip_prefix("100644 blob ")
            .context("expected ordinary non-executable Git file")?;
        ensure!(oid(id), "invalid blob ID");
        let size = String::from_utf8(self.run(&["cat-file", "-s", id], &[])?)?;
        ensure!(
            size.trim().parse::<usize>()? <= 1024 * 1024,
            "oversized Git input"
        );
        self.run(&["cat-file", "blob", id], &[])
    }

    fn available(&self, branch: &str) -> Result<()> {
        ensure!(
            branch.starts_with("feature/")
                && branch.len() <= 128
                && branch
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-/".contains(&b)),
            "expected a feature/ branch"
        );
        let reference = format!("refs/heads/{branch}");
        self.run(&["check-ref-format", &reference], &[])?;
        ensure!(
            self.run(
                &[
                    "for-each-ref",
                    "--count=1",
                    "--format=%(refname)",
                    &reference
                ],
                &[]
            )?
            .is_empty(),
            "branch exists"
        );
        let trees = self.run(&["worktree", "list", "--porcelain", "-z"], &[])?;
        let field = format!("branch {reference}");
        ensure!(
            !trees
                .split(|b| *b == 0)
                .any(|line| line == field.as_bytes()),
            "branch is checked out"
        );
        ensure!(
            !self.repo.join(".git").join(reference).try_exists()?,
            "branch reference exists"
        );
        Ok(())
    }

    fn commit(&self, plan: &Promotion, data: &[u8]) -> Result<String> {
        self.run(&["read-tree", &plan.base], &[])?;
        let blob = self.object(&["hash-object", "-w", "--stdin"], data)?;
        self.run(
            &["update-index", "--cacheinfo", "100644", &blob, &plan.target],
            &[],
        )?;
        let tree = self.object(&["write-tree"], &[])?;
        let diff = self.run(
            &[
                "diff-tree",
                "--no-renames",
                "--no-commit-id",
                "--name-only",
                "-r",
                "-z",
                &plan.base,
                &tree,
            ],
            &[],
        )?;
        ensure!(
            diff == format!("{}\0", plan.target).as_bytes(),
            "unexpected promoted paths"
        );
        let message = format!(
            "{}\n\nOllo-Verification: {}\nOllo-Result-SHA256: {}\n",
            plan.subject,
            plan.report["verification_action_id"].as_str().unwrap(),
            plan.report["result_sha256"].as_str().unwrap()
        );
        self.object(
            &["commit-tree", &tree, "-p", &plan.base],
            message.as_bytes(),
        )
    }
}

impl Store {
    pub(crate) fn promotion_plan(
        &self,
        agent: &str,
        verify: &str,
        git: &Git,
        base: &str,
        branch: &str,
        subject: &str,
    ) -> Result<(Promotion, Vec<u8>)> {
        ensure!(oid(base), "use a full commit ID");
        ensure!(
            !subject.trim().is_empty()
                && subject.len() <= 160
                && !subject.chars().any(char::is_control),
            "expected one short commit subject"
        );
        let (args,outcome,verification_hash):(String,String,String)=self.conn.query_row(
            "SELECT args,outcome,action_hash FROM actions WHERE agent_id=?1 AND id=?2 AND tool=?3 AND status='succeeded'
             AND EXISTS(SELECT 1 FROM events WHERE agent_id=?1 AND kind='worker_patch_tested' AND data=actions.outcome)",
            params![agent,verify,patch_verify::TOOL],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).context("runtime verification evidence missing")?;
        let args: Value = serde_json::from_str(&args)?;
        let report: Value = serde_json::from_str(&outcome)?;
        ensure!(
            report["verification_action_id"] == verify
                && report["source"] == "runtime"
                && report["status"] == "passed"
                && report["exit_code"] == 0
                && report["tests_passed"].as_u64().unwrap_or(0) > 0
                && report["profile"] == args["profile"]
                && report["test"] == args["spec"]["test"]
                && report["apply_action_id"] == args["apply_action_id"]
                && report["action_id"] == args["worker_action_id"],
            "expected a passed runtime test"
        );
        let apply = report["apply_action_id"]
            .as_str()
            .context("missing application")?;
        let raw:String=self.conn.query_row("SELECT args FROM actions WHERE agent_id=?1 AND id=?2 AND tool=?3 AND status='succeeded' AND action_hash=?4",
            params![agent,apply,patch_apply::TOOL,args["apply_hash"].as_str()],|r|r.get(0))?;
        let applied: Value = serde_json::from_str(&raw)?;
        let check = &applied["check"];
        let worker = report["action_id"].as_str().context("missing worker")?;
        let target = args["target"].as_str().context("missing target")?;
        let review = self.worker_review(agent, worker)?;
        let proposal = review["proposal"]["content"]
            .as_str()
            .context("missing diff")?;
        let proposal_sha256 = hash(proposal.as_bytes());
        ensure!(
            check["action_id"] == worker
                && check["target"] == target
                && check["proposal_sha256"] == proposal_sha256
                && check["result_sha256"] == report["result_sha256"]
                && args["result_sha256"] == report["result_sha256"],
            "application mismatch"
        );
        let files: BTreeMap<String, String> =
            serde_json::from_value(args["spec"]["files"].clone())?;
        ensure!(
            files.len() <= 256
                && files.contains_key(target)
                && report["manifest_sha256"] == hash(&serde_json::to_vec(&files)?),
            "manifest mismatch"
        );
        let meta = fs::metadata(git.repo.join(".git"))?;
        git.available(branch)?;
        ensure!(
            git.object(&["rev-parse", "--verify", base], &[])? == base
                && git.run(&["cat-file", "-t", base], &[])? == b"commit\n",
            "base must be a commit"
        );
        let original = git.blob(base, target)?;
        let base_sha256 = hash(&original);
        ensure!(
            check["base_sha256"] == base_sha256,
            "base target differs from approved read"
        );
        let data =
            patch_check::apply_to_snapshot(proposal, target, std::str::from_utf8(&original)?)
                .map_err(anyhow::Error::msg)?
                .into_bytes();
        ensure!(
            report["result_sha256"] == hash(&data) && data != original,
            "reconstructed result mismatch"
        );
        for (name, digest) in files {
            let actual = if name == target {
                hash(&data)
            } else {
                hash(&git.blob(base, &name)?)
            };
            ensure!(actual == digest, "tested input differs from base: {name}");
        }
        Ok((
            Promotion {
                repo: git.repo.clone(),
                device: meta.dev(),
                inode: meta.ino(),
                base: base.into(),
                branch: branch.into(),
                subject: subject.into(),
                target: target.into(),
                report,
                verification_hash,
                proposal_sha256,
                base_sha256,
            },
            data,
        ))
    }

    pub fn request_patch_promote(
        &mut self,
        agent: &str,
        verify: &str,
        repo: &Path,
        base: &str,
        branch: &str,
        subject: &str,
    ) -> Result<String> {
        let (plan, _) =
            self.promotion_plan(agent, verify, &Git::open(repo)?, base, branch, subject)?;
        self.propose(agent, TOOL, serde_json::to_value(plan)?)
    }

    pub fn execute_patch_promote(&mut self, agent: &str, action: &str) -> Result<Value> {
        let args: String = self.conn.query_row(
            "SELECT args FROM actions WHERE agent_id=?1 AND id=?2 AND tool=?3",
            params![agent, action, TOOL],
            |r| r.get(0),
        )?;
        let plan: Promotion = serde_json::from_str(&args)?;
        self.claim_action(agent, action)?;
        let prepared = (|| -> Result<_> {
            let verify = plan.report["verification_action_id"]
                .as_str()
                .context("missing verification")?;
            let git = Git::open(&plan.repo)?;
            let (current, data) =
                self.promotion_plan(agent, verify, &git, &plan.base, &plan.branch, &plan.subject)?;
            ensure!(
                serde_json::to_value(current)? == serde_json::from_str::<Value>(&args)?,
                "approved promotion changed"
            );
            let commit = git.commit(&plan, &data)?;
            Ok((git, commit))
        })();
        let (git, commit) = match prepared {
            Ok(value) => value,
            Err(error) => {
                self.finish_action(
                    agent,
                    action,
                    false,
                    "promotion stopped before creating the branch",
                )?;
                return Err(error);
            }
        };
        let result = json!({
            "action_id":plan.report["action_id"],
            "promotion_action_id":action,
            "verification_action_id":plan.report["verification_action_id"],
            "base":plan.base,
            "branch":plan.branch,
            "commit":commit,
            "target":plan.target,
            "result_sha256":plan.report["result_sha256"]
        });
        let tx = self.conn.transaction()?;
        event(&tx, agent, "worker_branch_planned", result.clone())?;
        tx.commit()?;
        // Only create a previously absent ref. Never advance an existing branch.
        let reference = format!("refs/heads/{}", plan.branch);
        if let Err(error) = git.run(
            &["update-ref", "--no-deref", "--stdin"],
            format!("create {reference} {commit}\n").as_bytes(),
        ) {
            self.mark_action_uncertain(agent, action)?;
            return Err(error.context("inspect the planned ref before reconciliation"));
        }
        let tx = self.conn.transaction()?;
        event(&tx, agent, "worker_branch_created", result.clone())?;
        finish_action_tx(&tx, agent, action, true, &result.to_string())?;
        tx.commit()?;
        Ok(result)
    }
}
