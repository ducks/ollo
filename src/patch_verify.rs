//! Operator-approved verification of a staged Cargo integration test snapshot.
use crate::{
    patch_apply, patch_check,
    store::{event, Store},
    worker_cgroup::{Limits, WorkerCgroup},
    worker_read::open_beneath,
    worker_seccomp,
};
use anyhow::{ensure, Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{Read, Seek},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const TOOL: &str = "worker.patch_verify";
const PROFILE: &str = "cargo_integration.v1";
const OUTPUT_LIMIT: usize = 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub test: String,
    pub files: BTreeMap<String, String>,
    pub toolchain: PathBuf,
    pub registry: PathBuf,
    pub cgroup_parent: PathBuf,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    profile: String,
    apply_action_id: String,
    apply_hash: String,
    worker_action_id: String,
    target: String,
    result_sha256: String,
    checkout: PathBuf,
    device: u64,
    inode: u64,
    // Recovery looks up the delegated parent in the top-level action arguments.
    cgroup_parent: PathBuf,
    spec: Spec,
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl Store {
    pub(crate) fn verification_plan(&self, agent: &str, apply: &str, spec: Spec) -> Result<Plan> {
        let (args, outcome, apply_hash): (String, String, String) = self.conn.query_row(
            "SELECT args,outcome,action_hash FROM actions WHERE agent_id=?1 AND id=?2 AND tool=?3 AND status='succeeded'
             AND EXISTS(SELECT 1 FROM events WHERE agent_id=?1 AND kind='action_finished' AND json_extract(data,'$.action_id')=?2 AND json_extract(data,'$.success')=1)",
            params![agent, apply, patch_apply::TOOL],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).context("expected a completed runtime patch application")?;
        let args: Value = serde_json::from_str(&args)?;
        let outcome: Value = serde_json::from_str(&outcome)?;
        let check = &args["check"];
        let target = check["target"].as_str().context("missing target")?;
        patch_check::validate_target(target)?;
        ensure!(
            outcome["target"] == target
                && outcome["result_sha256"] == check["result_sha256"]
                && outcome["worker_action_id"] == check["action_id"]
                && outcome["proposal_sha256"] == check["proposal_sha256"],
            "apply outcome mismatch"
        );
        let result_sha256 = check["result_sha256"]
            .as_str()
            .context("missing result hash")?;
        ensure!(
            !spec.test.is_empty()
                && spec.test.len() <= 80
                && !spec.test.starts_with('-')
                && spec
                    .test
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)),
            "invalid integration test name"
        );
        ensure!(
            spec.files.len() <= 256
                && spec.files.get(target).map(String::as_str) == Some(result_sha256),
            "manifest must include the applied result"
        );
        for name in [
            "Cargo.toml",
            "Cargo.lock",
            &format!("tests/{}.rs", spec.test),
        ] {
            ensure!(spec.files.contains_key(name), "missing {name}");
        }
        for (name, digest) in &spec.files {
            patch_check::validate_target(name)?;
            ensure!(
                matches!(name.as_str(), "Cargo.toml" | "Cargo.lock")
                    || ((name.starts_with("src/") || name.starts_with("tests/"))
                        && name.ends_with(".rs")),
                "unsupported build input"
            );
            ensure!(
                digest.len() == 64
                    && digest
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "invalid SHA-256"
            );
        }
        for path in [&spec.toolchain, &spec.registry, &spec.cgroup_parent] {
            ensure!(
                path.is_absolute()
                    && path.parent().is_some()
                    && path.canonicalize()? == *path
                    && path.is_dir(),
                "expected canonical absolute directory"
            );
        }
        Ok(Plan {
            profile: PROFILE.into(),
            apply_action_id: apply.into(),
            apply_hash,
            worker_action_id: check["action_id"]
                .as_str()
                .context("missing worker")?
                .into(),
            target: target.into(),
            result_sha256: result_sha256.into(),
            checkout: serde_json::from_value(args["checkout"].clone())?,
            device: args["device"].as_u64().context("missing device")?,
            inode: args["inode"].as_u64().context("missing inode")?,
            cgroup_parent: spec.cgroup_parent.clone(),
            spec,
        })
    }

    pub fn request_patch_verify(&mut self, agent: &str, apply: &str, spec: Spec) -> Result<String> {
        let plan = self.verification_plan(agent, apply, spec)?;
        self.propose(agent, TOOL, serde_json::to_value(plan)?)
    }

    pub fn execute_patch_verify(&mut self, agent: &str, action: &str) -> Result<Value> {
        let args: String = self.conn.query_row(
            "SELECT args FROM actions WHERE agent_id=?1 AND id=?2 AND tool=?3",
            params![agent, action, TOOL],
            |r| r.get(0),
        )?;
        self.claim_action(agent, action)?;
        let prepared = (|| -> Result<_> {
            let supplied: Plan = serde_json::from_str(&args)?;
            let plan = self.verification_plan(agent, &supplied.apply_action_id, supplied.spec)?;
            ensure!(
                serde_json::to_value(&plan)? == serde_json::from_str::<Value>(&args)?,
                "verification binding changed"
            );
            let snapshot = stage(&plan)?;
            let sandbox = Sandbox::new(&plan.spec, snapshot.path())?;
            let path = WorkerCgroup::plan(&plan.cgroup_parent)?;
            Ok((plan, snapshot, sandbox, path))
        })();
        let (plan, _snapshot, sandbox, path) = match prepared {
            Ok(v) => v,
            Err(e) => {
                self.finish_action(agent, action, false, "verification preflight failed")?;
                return Err(e);
            }
        };
        let run = (|| -> Result<_> {
            let tx = self.conn.transaction()?;
            event(
                &tx,
                agent,
                "worker_cgroup_planned",
                json!({"action_id":action,"path":path}),
            )?;
            let seq = tx.last_insert_rowid();
            tx.commit()?;
            let group = WorkerCgroup::create_planned(
                &plan.cgroup_parent,
                &path,
                Limits {
                    memory_bytes: 4 * 1024 * 1024 * 1024,
                    max_processes: 128,
                    cpu_quota_us: 100_000,
                },
            )?;
            let meta = fs::metadata(&path)?;
            let tx = self.conn.transaction()?;
            event(
                &tx,
                agent,
                "worker_cgroup_allocated",
                json!({"action_id":action,"plan_seq":seq,"path":path,"device":meta.dev().to_string(),"inode":meta.ino().to_string()}),
            )?;
            tx.commit()?;
            let result = sandbox.run(&group);
            group.shutdown(Duration::from_secs(5))?;
            Ok(result)
        })();
        let mut report = match run {
            Err(e) => {
                self.mark_action_uncertain(agent, action)?;
                return Err(e);
            }
            Ok(Err(e)) => {
                self.finish_action(
                    agent,
                    action,
                    false,
                    "isolated verifier failed or exceeded limits",
                )?;
                return Err(e);
            }
            Ok(Ok(v)) => v,
        };
        report["action_id"] = json!(plan.worker_action_id);
        report["verification_action_id"] = json!(action);
        report["apply_action_id"] = json!(plan.apply_action_id);
        report["result_sha256"] = json!(plan.result_sha256);
        report["manifest_sha256"] = json!(hash(&serde_json::to_vec(&plan.spec.files)?));
        report["test"] = json!(plan.spec.test);
        report["profile"] = json!(PROFILE);
        let tx = self.conn.transaction()?;
        event(&tx, agent, "worker_patch_tested", report.clone())?;
        crate::store::finish_action_tx(
            &tx,
            agent,
            action,
            report["status"] == "passed",
            &report.to_string(),
        )?;
        tx.commit()?;
        Ok(report)
    }
}

fn stage(plan: &Plan) -> Result<tempfile::TempDir> {
    let root = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&plan.checkout)?;
    let meta = root.metadata()?;
    ensure!(
        (meta.dev(), meta.ino()) == (plan.device, plan.inode),
        "checkout changed"
    );
    let tmp = tempfile::tempdir()?;
    let mut remaining = 8 * 1024 * 1024;
    for (name, digest) in &plan.spec.files {
        let input = open_beneath(
            &root,
            Path::new(name),
            libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOCTTY,
        )?;
        let meta = input.metadata()?;
        let limit = remaining.min(1024 * 1024);
        ensure!(
            meta.is_file() && meta.nlink() == 1 && meta.len() <= limit,
            "ineligible build input"
        );
        let mut bytes = Vec::new();
        input.take(limit + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= limit && hash(&bytes) == *digest,
            "build input changed: {name}"
        );
        remaining -= bytes.len() as u64;
        let dest = tmp.path().join(name);
        fs::create_dir_all(dest.parent().unwrap())?;
        fs::write(dest, bytes)?;
    }
    Ok(tmp)
}

struct Sandbox {
    command: Command,
    _filter: File,
}

impl Sandbox {
    fn new(spec: &Spec, source: &Path) -> Result<Self> {
        let mut filter = tempfile::tempfile()?;
        worker_seccomp::write_filter(&mut filter)?;
        filter.rewind()?;
        let fd = filter.as_raw_fd();
        let mut command = Command::new("/usr/bin/bwrap");
        command
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .args([
                "--unshare-all",
                "--die-with-parent",
                "--new-session",
                "--cap-drop",
                "ALL",
                "--clearenv",
                "--setenv",
                "PATH",
                "/toolchain/bin:/usr/bin",
                "--setenv",
                "HOME",
                "/tmp",
                "--setenv",
                "CARGO_HOME",
                "/cargo",
                "--setenv",
                "CARGO_TARGET_DIR",
                "/build",
                "--setenv",
                "CARGO_BUILD_JOBS",
                "2",
                "--setenv",
                "CARGO_INCREMENTAL",
                "0",
                "--ro-bind",
                "/usr",
                "/usr",
                "--symlink",
                "usr/lib",
                "/lib",
                "--symlink",
                "usr/lib",
                "/lib64",
                "--symlink",
                "usr/bin",
                "/bin",
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--tmpfs",
                "/build",
                "--tmpfs",
                "/cargo",
                "--dir",
                "/cargo/registry",
                "--ro-bind",
            ])
            .arg(source)
            .args(["/work", "--chdir", "/work", "--ro-bind"])
            .arg(&spec.toolchain)
            .arg("/toolchain");
        for part in ["cache", "index", "src"] {
            let path = spec.registry.join(part);
            ensure!(
                path.symlink_metadata()?.is_dir(),
                "missing offline registry directory"
            );
            command
                .arg("--ro-bind")
                .arg(path)
                .arg(format!("/cargo/registry/{part}"));
        }
        command.args([
            "--seccomp",
            &fd.to_string(),
            "--",
            "/toolchain/bin/cargo",
            "test",
            "--offline",
            "--locked",
            "--test",
            &spec.test,
            "--",
            "--format",
            "pretty",
        ]);
        // SAFETY: fcntl is async-signal-safe and the filter lives through spawn.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(Self {
            command,
            _filter: filter,
        })
    }

    fn run(mut self, group: &WorkerCgroup) -> Result<Value> {
        group.prepare_command(&mut self.command)?;
        let mut child = self.command.spawn()?;
        let start = Instant::now();
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = (|| -> Result<_> {
            let mut out = child.stdout.take().unwrap();
            let mut err = child.stderr.take().unwrap();
            for fd in [out.as_raw_fd(), err.as_raw_fd()] {
                // SAFETY: both pipes are owned and remain open here.
                ensure!(
                    unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } == 0,
                    "cannot configure verifier output"
                );
            }
            loop {
                ensure!(
                    start.elapsed() < Duration::from_secs(300),
                    "verification timeout"
                );
                let out_done = drain(&mut out, &mut stdout)?;
                let err_done = drain(&mut err, &mut stderr)?;
                if let Some(status) = child.try_wait()? {
                    if out_done && err_done {
                        return Ok(status);
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        })();
        if result.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let status = result?;
        Ok(summarize(status.code(), &stdout, &stderr))
    }
}

fn drain(pipe: &mut impl Read, bytes: &mut Vec<u8>) -> Result<bool> {
    let mut buf = [0; 8192];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => {
                ensure!(bytes.len() + n <= OUTPUT_LIMIT, "verification output limit");
                bytes.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e.into()),
        }
    }
}

fn summarize(code: Option<i32>, out: &[u8], err: &[u8]) -> Value {
    let text = std::str::from_utf8(out).unwrap_or_default();
    let mut summaries = text.lines().filter(|s| s.starts_with("test result:"));
    let count = summaries
        .next()
        .and_then(|s| s.strip_prefix("test result: ok. "))
        .and_then(|s| s.split_once(" passed; 0 failed; "))
        .and_then(|(n, _)| n.parse::<usize>().ok());
    let passed = text
        .lines()
        .filter(|s| s.starts_with("test ") && s.ends_with(" ... ok"))
        .count();
    let ok = code == Some(0) && passed > 0 && count == Some(passed) && summaries.next().is_none();
    let status = if ok {
        "passed"
    } else if code == Some(101)
        && text
            .lines()
            .any(|line| line.starts_with("test result: FAILED."))
    {
        "failed"
    } else {
        "inconclusive"
    };
    // Only expose bounded numeric fixture IDs, never untrusted test names or panic text.
    let failed_examples: Vec<u16> = if status == "failed" {
        text.lines()
            .filter_map(|line| {
                let id = line
                    .strip_prefix("test example_")?
                    .strip_suffix(" ... FAILED")?;
                let index = id.parse::<u16>().ok()?;
                (index.to_string() == id).then_some(index)
            })
            .take(16)
            .collect()
    } else {
        Vec::new()
    };
    json!({"status":status,"exit_code":code,"failed_example_indices":failed_examples,
        "tests_passed":if ok {Some(passed)}else{None},"stdout_sha256":hash(out),"stderr_sha256":hash(err),
        "source":"runtime","worker_verified":false})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_numeric_failed_examples_reach_the_coordinator() {
        let text=b"test example_5 ... FAILED\ntest example_untrusted ... FAILED\ntest example_100000 ... FAILED\ntest result: FAILED. 0 passed; 3 failed;\n";
        let report = summarize(Some(101), text, b"private");
        assert_eq!(report["failed_example_indices"], json!([5]));
        assert!(!report.to_string().contains("untrusted"));
        assert!(summarize(Some(0), text, b"")["failed_example_indices"]
            .as_array()
            .unwrap()
            .is_empty());
    }

    #[test]
    fn requires_one_consistent_nonempty_success() {
        let good="test example ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        assert_eq!(summarize(Some(0), good.as_bytes(), b"")["status"], "passed");
        for text in [
            String::new(),
            good.repeat(2),
            good.replace("1 passed", "0 passed"),
            good.replace("0 failed", "1 failed"),
        ] {
            assert_ne!(summarize(Some(0), text.as_bytes(), b"")["status"], "passed");
        }
        assert_ne!(
            summarize(Some(101), good.as_bytes(), b"")["status"],
            "passed"
        );
        assert!(drain(&mut &vec![0; OUTPUT_LIMIT + 1][..], &mut Vec::new()).is_err());
    }
}
