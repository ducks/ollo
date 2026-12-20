//! Narrow, experimental Claux worker launcher for Linux x86-64.
//! Worker identity, isolation and lifecycle stay separate from the store.
use crate::{
    claux_ipc,
    provider::ProviderConfig,
    provider_bridge,
    store::Store,
    worker_cgroup::{Limits, WorkerCgroup},
    worker_seccomp,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    os::{
        fd::AsRawFd,
        unix::{
            fs::{MetadataExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const TOOL: &str = "claux.worker";
const MAX_OUTPUT: u64 = 8 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchSpec {
    pub claux_path: PathBuf,
    pub claux_sha256: String,
    pub gate_path: PathBuf,
    pub gate_sha256: String,
    pub cgroup_parent: PathBuf,
    pub prompt: String,
    pub timeout_seconds: u64,
    pub memory_bytes: u64,
    pub max_processes: u32,
    pub cpu_quota_us: u32,
    pub max_model_calls: usize,
    pub max_gate_calls: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub allow_workspace_read: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// Hash an operator-selected executable for inclusion in the exact approval.
pub fn file_sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "executable must be a regular file"
    );
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn copy_pinned(source: &Path, dest: &Path, expected: &str) -> Result<()> {
    ensure!(
        source.is_absolute()
            && expected.len() == 64
            && expected
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "invalid executable identity"
    );
    ensure!(
        fs::metadata(source)?.len() <= 256 * 1024 * 1024,
        "executable exceeds limit"
    );
    fs::copy(source, dest)?;
    fs::set_permissions(dest, fs::Permissions::from_mode(0o500))?;
    ensure!(file_sha256(dest)? == expected, "executable digest mismatch");
    Ok(())
}

pub struct ManagedWorker {
    child: Child,
    group: Option<WorkerCgroup>,
    gate: claux_ipc::ManagedListener,
    provider: provider_bridge::ManagedListener,
    _files: tempfile::TempDir,
    stdout_path: PathBuf,
    started: Instant,
    timeout: Duration,
    agent: String,
    parent: String,
    done: bool,
}

/// Start only an exact approved `claux.worker` action. The caller owns the
/// supervisor and must poll the returned worker until it completes.
pub fn start(
    store: &mut Store,
    agent: &str,
    parent: &str,
    spec: &LaunchSpec,
) -> Result<ManagedWorker> {
    ensure!(
        !spec.prompt.trim().is_empty() && spec.prompt.len() <= 8192,
        "invalid worker prompt"
    );
    ensure!(
        (1..=600).contains(&spec.timeout_seconds),
        "invalid worker timeout"
    );
    let action = store
        .actions(agent)?
        .into_iter()
        .find(|a| a["id"] == parent)
        .context("worker action not found")?;
    ensure!(
        action["tool"] == TOOL
            && action["args"] == serde_json::to_value(spec)?
            && action["status"] == "approved",
        "worker does not match approved action"
    );
    ensure!(
        crate::worker_cgroup::recover_planned(store, Some((agent, parent)))? == 0,
        "worker cgroup intent requires operator attention"
    );
    let grants = store.granted_tools(agent)?;
    ensure!(
        grants.iter().any(|grant| grant == TOOL),
        "worker capability is not granted"
    );
    if spec.allow_workspace_read {
        ensure!(
            grants
                .iter()
                .any(|grant| grant == crate::workspace::READ_TOOL),
            "workspace.read capability is not granted"
        );
    }
    let (workspace,dev,ino,config):(String,Option<String>,Option<String>,String)=store.conn.query_row("SELECT g.workspace,g.workspace_device,g.workspace_inode,p.config FROM agents g JOIN provider_configs p ON p.agent_id=g.id WHERE g.id=?1",[agent],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).context("worker provider configuration unavailable")?;
    let provider_config: ProviderConfig = serde_json::from_str(&config)?;
    provider_config.validate()?;
    let ws = PathBuf::from(&workspace);
    let workspace_handle = File::open(&ws)?;
    let metadata = workspace_handle.metadata()?;
    ensure!(
        metadata.is_dir()
            && dev.as_deref() == Some(metadata.dev().to_string().as_str())
            && ino.as_deref() == Some(metadata.ino().to_string().as_str()),
        "workspace identity changed"
    );
    ensure!(
        !store.db_path.starts_with(&ws),
        "workspace contains the database"
    );
    let files = tempfile::Builder::new().prefix("ollo-worker-").tempdir()?;
    let claux = files.path().join("claux");
    let gatebin = files.path().join("gatebin");
    copy_pinned(&spec.claux_path, &claux, &spec.claux_sha256)?;
    copy_pinned(&spec.gate_path, &gatebin, &spec.gate_sha256)?;
    let prompt = files.path().join("prompt");
    fs::write(&prompt, &spec.prompt)?;
    let config_path = files.path().join("config.toml");
    fs::write(
        &config_path,
        claux_config(&provider_config.model, provider_config.max_output_tokens)?,
    )?;
    let script = files.path().join("run.sh");
    fs::write(&script,b"#!/bin/sh\nset -eu\n/usr/bin/socat -d -d TCP-LISTEN:18080,bind=127.0.0.1,reuseaddr,fork UNIX-CONNECT:/run/ollo/provider.sock 2>/tmp/relay.log &\nrelay=$!\ntrap 'kill $relay 2>/dev/null || :; wait $relay 2>/dev/null || :' EXIT\nn=0\nuntil grep -q 'listening on' /tmp/relay.log; do\n  kill -0 $relay || exit 1\n  n=$((n+1)); [ $n -le 40 ] || exit 1\n  sleep 0.05\ndone\n/run/ollo/claux --config /run/ollo/config.toml --print \"$(cat /run/ollo/prompt)\" --native-fs-policy workspace_only --permission-mode bypass --permission-gate /run/ollo/gate --output-format json\n")?;
    let gate_script = files.path().join("gate.sh");
    fs::write(
        &gate_script,
        if spec.allow_workspace_read {
            "#!/bin/sh\nexec /run/ollo/gatebin --socket /run/ollo/gate.sock --allow-read\n"
        } else {
            "#!/bin/sh\nexec /run/ollo/gatebin --socket /run/ollo/gate.sock\n"
        },
    )?;
    for path in [&script, &gate_script] {
        fs::set_permissions(path, fs::Permissions::from_mode(0o500))?;
    }
    let stdout_path = files.path().join("stdout");
    let stdout = File::create(&stdout_path)?;
    let stderr = File::create(files.path().join("stderr"))?;
    let gate = claux_ipc::ManagedListener::bind(agent, parent, spec.max_gate_calls)?
        .with_workspace(workspace_handle.try_clone()?);
    let provider =
        provider_bridge::ManagedListener::bind(agent, parent, TOOL, spec.max_model_calls)?;
    let planned_path = WorkerCgroup::plan(&spec.cgroup_parent)?;
    let tx = store.conn.transaction()?;
    crate::store::event(
        &tx,
        agent,
        "worker_cgroup_planned",
        json!({"action_id":parent,"path":planned_path}),
    )?;
    let plan_seq = tx.last_insert_rowid();
    tx.commit()?;
    let group = WorkerCgroup::create_planned(
        &spec.cgroup_parent,
        &planned_path,
        Limits {
            memory_bytes: spec.memory_bytes,
            max_processes: spec.max_processes,
            cpu_quota_us: spec.cpu_quota_us,
        },
    )?;
    let mut filter = tempfile::tempfile()?;
    worker_seccomp::write_loopback_relay_filter(&mut filter)?;
    filter.seek(SeekFrom::Start(0))?;
    let fd = filter.as_raw_fd();
    let workspace_fd = workspace_handle.as_raw_fd();
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.args([
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--clearenv",
        "--setenv",
        "PATH",
        "/usr/bin",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "CLAUX_BRIDGE_KEY",
        "local-placeholder",
        "--setenv",
        "TOKIO_WORKER_THREADS",
        "2",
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
        "--dir",
        "/run",
        "--dir",
        "/run/ollo",
        "--ro-bind",
    ])
    .arg(gate.path())
    .args(["/run/ollo/gate.sock", "--ro-bind"])
    .arg(provider.path())
    .args(["/run/ollo/provider.sock", "--ro-bind"])
    .arg(&claux)
    .args(["/run/ollo/claux", "--ro-bind"])
    .arg(&gatebin)
    .args(["/run/ollo/gatebin", "--ro-bind"])
    .arg(&script)
    .args(["/run/ollo/run.sh", "--ro-bind"])
    .arg(&gate_script)
    .args(["/run/ollo/gate", "--ro-bind"])
    .arg(&config_path)
    .args(["/run/ollo/config.toml", "--ro-bind"])
    .arg(&prompt)
    .args(["/run/ollo/prompt", "--ro-bind-fd"])
    .arg(workspace_fd.to_string())
    .args([
        "/workspace",
        "--chdir",
        "/workspace",
        "--seccomp",
        &fd.to_string(),
        "--",
        "/run/ollo/run.sh",
    ]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    group.prepare_command(&mut cmd)?;
    // SAFETY: only async-signal-safe fcntl and setrlimit are called after fork.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::fcntl(workspace_fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            let limit = libc::rlimit {
                rlim_cur: 512 * 1024,
                rlim_max: 512 * 1024,
            };
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    store.claim_action(agent, parent)?;
    // Persist the kernel resource identity before spawning. If the supervisor
    // dies, recovery can identify the group without trusting a worker path.
    let group_metadata = fs::metadata(group.path())?;
    let tx = store.conn.transaction()?;
    crate::store::event(
        &tx,
        agent,
        "worker_cgroup_allocated",
        json!({
            "action_id": parent,
            "plan_seq": plan_seq,
            "path": group.path(),
            "device": group_metadata.dev().to_string(),
            "inode": group_metadata.ino().to_string(),
        }),
    )?;
    tx.commit()?;
    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            store.finish_action(agent, parent, false, "worker failed to start")?;
            return Err(error.into());
        }
    };
    Ok(ManagedWorker {
        child,
        group: Some(group),
        gate,
        provider,
        _files: files,
        stdout_path,
        started: Instant::now(),
        timeout: Duration::from_secs(spec.timeout_seconds),
        agent: agent.into(),
        parent: parent.into(),
        done: false,
    })
}

impl ManagedWorker {
    /// Inspect the process and cgroup for supervision and recovery evidence.
    pub fn process_id(&self) -> u32 {
        self.child.id()
    }

    pub fn cgroup_path(&self) -> Option<&Path> {
        self.group.as_ref().map(|group| group.path())
    }

    fn uncertain(&mut self, store: &mut Store) -> Result<()> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let cleanup = self
            .group
            .take()
            .map(|group| group.shutdown(Duration::from_secs(5)))
            .transpose();
        if store
            .actions(&self.agent)?
            .iter()
            .any(|a| a["id"] == self.parent && a["status"] == "started")
        {
            store.mark_action_uncertain(&self.agent, &self.parent)?;
        }
        self.done = true;
        cleanup?;
        Ok(())
    }
    /// Service ready requests and check completion. Call repeatedly; this does
    /// not perform retries or approve any worker tool request.
    pub async fn poll(&mut self, store: &mut Store) -> Result<Option<Value>> {
        ensure!(!self.done, "worker already finished");
        let remain = self.timeout.saturating_sub(self.started.elapsed());
        if remain.is_zero() {
            self.uncertain(store)?;
            anyhow::bail!("worker deadline exceeded");
        }
        if self.gate.remaining() > 0 {
            if let Err(e) = self.gate.serve_ready(store) {
                self.uncertain(store)?;
                return Err(e);
            }
        }
        let remain = self.timeout.saturating_sub(self.started.elapsed());
        if remain.is_zero() {
            self.uncertain(store)?;
            anyhow::bail!("worker deadline exceeded");
        }
        if self.provider.remaining() > 0 {
            if let Err(e) = self.provider.serve_ready_with_timeout(store, remain).await {
                self.uncertain(store)?;
                return Err(e);
            }
        }
        let status = match self.child.try_wait() {
            Ok(status) => status,
            Err(error) => {
                self.uncertain(store)?;
                return Err(error.into());
            }
        };
        if let Some(status) = status {
            if let Some(group) = self.group.take() {
                if let Err(e) = group.shutdown(Duration::from_secs(5)) {
                    self.uncertain(store)?;
                    return Err(e);
                }
            }
            let mut output = Vec::new();
            if let Err(error) = File::open(&self.stdout_path)
                .and_then(|file| file.take(MAX_OUTPUT + 1).read_to_end(&mut output))
            {
                self.uncertain(store)?;
                return Err(error.into());
            }
            if output.len() as u64 > MAX_OUTPUT {
                self.uncertain(store)?;
                anyhow::bail!("worker output exceeds limit");
            }
            let result = json!({"exit_code":status.code(),"output":String::from_utf8_lossy(&output),"verified":false});
            if let Err(error) = store.finish_action(
                &self.agent,
                &self.parent,
                status.success(),
                &result.to_string(),
            ) {
                self.uncertain(store)?;
                return Err(error);
            }
            self.done = true;
            return Ok(Some(result));
        }
        Ok(None)
    }

    /// Stop a running worker and require reconciliation of its outcome.
    pub fn cancel(&mut self, store: &mut Store) -> Result<()> {
        ensure!(!self.done, "worker already finished");
        self.uncertain(store)
    }
}
impl Drop for ManagedWorker {
    fn drop(&mut self) {
        if !self.done {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

// Claux reserves max_tokens before deciding whether to compact its input.
// Keep room for its instructions, tool schemas and conversation even when
// the coordinator uses a larger response budget.
fn claux_config(model: &str, output_limit: u32) -> Result<String> {
    let model = serde_json::to_string(model)?;
    let max_tokens = output_limit.min(16_384);
    Ok(format!(
        r#"default_model = "worker"
max_tokens = {max_tokens}
[providers.bridge]
type = "openai"
base_url = "http://127.0.0.1:18080/v1"
api_key_env = "CLAUX_BRIDGE_KEY"
[model_profiles.worker]
provider = "bridge"
model = {model}
context_window = 32000
"#
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn worker_output_reservation_leaves_room_for_input() {
        for (limit, expected) in [(512, 512), (16384, 16384), (32768, 16384), (65536, 16384)] {
            let config = super::claux_config("fixture", limit).unwrap();
            assert!(config
                .lines()
                .any(|line| line == format!("max_tokens = {expected}")));
            assert!(config.contains("context_window = 32000"));
        }
    }
}
