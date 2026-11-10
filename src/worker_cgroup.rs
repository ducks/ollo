//! Linux cgroup-v2 resource boundary for a future isolated worker launcher.
//! Creating a cgroup does not itself launch or isolate a worker.
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use uuid::Uuid;

const CGROUP2_SUPER_MAGIC: libc::c_long = 0x6367_7270;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub memory_bytes: u64,
    pub max_processes: u32,
    /// CPU time in microseconds per 100 ms period.
    pub cpu_quota_us: u32,
}

/// A freshly created delegated child cgroup, never an existing operator group.
/// On drop, remaining descendants are killed before the group is removed.
pub struct WorkerCgroup {
    path: PathBuf,
}

impl WorkerCgroup {
    pub fn create(delegated_parent: &Path, limits: Limits) -> Result<Self> {
        let path = Self::plan(delegated_parent)?;
        Self::create_planned(delegated_parent, &path, limits)
    }

    /// Choose and validate a unique name without creating the cgroup.
    pub(crate) fn plan(delegated_parent: &Path) -> Result<PathBuf> {
        let parent = delegated_parent
            .canonicalize()
            .context("cgroup parent unavailable")?;
        let path_c = std::ffi::CString::new(parent.as_os_str().as_bytes())?;
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: path is a valid C string and stat is writable.
        ensure!(
            unsafe { libc::statfs(path_c.as_ptr(), stat.as_mut_ptr()) } == 0,
            "cannot inspect cgroup filesystem"
        );
        // SAFETY: statfs succeeded and initialized stat.
        ensure!(
            unsafe { stat.assume_init() }.f_type == CGROUP2_SUPER_MAGIC,
            "parent is not a cgroup v2 filesystem"
        );
        Ok(parent.join(format!("ollo-worker-{}", Uuid::new_v4())))
    }

    pub(crate) fn create_planned(
        delegated_parent: &Path,
        path: &Path,
        limits: Limits,
    ) -> Result<Self> {
        ensure!(
            limits.memory_bytes > 0
                && limits.max_processes > 0
                && (1000..=100_000).contains(&limits.cpu_quota_us),
            "invalid worker limits"
        );
        let parent = delegated_parent
            .canonicalize()
            .context("cgroup parent unavailable")?;
        let path_c = std::ffi::CString::new(parent.as_os_str().as_bytes())?;
        let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: path is a valid C string, and stat points to writable storage.
        let result = unsafe { libc::statfs(path_c.as_ptr(), stat.as_mut_ptr()) };
        ensure!(result == 0, "cannot inspect cgroup filesystem");
        // SAFETY: a successful statfs initialized the structure.
        let stat = unsafe { stat.assume_init() };
        ensure!(
            stat.f_type == CGROUP2_SUPER_MAGIC,
            "parent is not a cgroup v2 filesystem"
        );
        ensure!(
            path.parent() == Some(parent.as_path()),
            "planned cgroup parent changed"
        );
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("ollo-worker-"))
            .context("invalid planned cgroup name")?;
        ensure!(
            Uuid::parse_str(name)?.get_version_num() == 4,
            "invalid planned cgroup name"
        );
        fs::create_dir(path).context("cannot create delegated worker cgroup")?;
        let group = Self {
            path: path.to_path_buf(),
        };
        group.set_verified("memory.max", &limits.memory_bytes.to_string())?;
        group.set_verified("memory.swap.max", "0")?;
        group.set_verified("pids.max", &limits.max_processes.to_string())?;
        group.set_verified("cpu.max", &format!("{} 100000", limits.cpu_quota_us))?;
        ensure!(
            group.path.join("cgroup.kill").is_file(),
            "cgroup.kill unavailable"
        );
        Ok(group)
    }

    fn set_verified(&self, name: &str, value: &str) -> Result<()> {
        let path = self.path.join(name);
        fs::write(&path, value).with_context(|| format!("cannot configure {name}"))?;
        ensure!(
            fs::read_to_string(&path)?.trim() == value,
            "kernel did not apply {name}"
        );
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Kill all processes and wait for the kernel to report an empty group.
    /// The caller must treat an error as unresolved cleanup, not success.
    pub fn shutdown(self, timeout: Duration) -> Result<()> {
        ensure!(
            timeout <= Duration::from_secs(30),
            "cleanup timeout exceeds limit"
        );
        fs::write(self.path.join("cgroup.kill"), "1").context("cannot kill worker cgroup")?;
        let start = Instant::now();
        loop {
            let events = fs::read_to_string(self.path.join("cgroup.events"))
                .context("cannot inspect worker cgroup")?;
            if !is_populated(&events)? {
                fs::remove_dir(&self.path).context("cannot remove worker cgroup")?;
                return Ok(());
            }
            ensure!(
                start.elapsed() < timeout,
                "worker cgroup is still populated"
            );
            std::thread::sleep(
                Duration::from_millis(10).min(timeout.saturating_sub(start.elapsed())),
            );
        }
    }

    /// Arrange for the child to join this group after fork and before exec.
    /// This only applies resource limits: it is not a sandbox or authority to
    /// run a command. The caller must keep the group alive for the worker.
    pub fn prepare_command(&self, command: &mut Command) -> Result<()> {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(self.path.join("cgroup.procs"))
            .context("cannot open worker cgroup.procs")?;
        attach_before_exec(command, file);
        Ok(())
    }
}

fn is_populated(events: &str) -> Result<bool> {
    let mut value = None;
    for line in events.lines() {
        let parts: Vec<_> = line.split_whitespace().collect();
        if parts.first() == Some(&"populated") {
            ensure!(
                value.is_none() && parts.len() == 2,
                "invalid cgroup population status"
            );
            value = Some(match parts[1] {
                "0" => false,
                "1" => true,
                _ => anyhow::bail!("invalid cgroup population status"),
            });
        }
    }
    value.context("missing cgroup population status")
}

/// Clean up only a recorded worker cgroup whose kernel identity still matches.
/// The action stays uncertain even after this resource cleanup succeeds.
pub(crate) fn cleanup_recorded(parent: &Path, path: &Path, device: u64, inode: u64) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("invalid worker cgroup name")?;
    let suffix = name
        .strip_prefix("ollo-worker-")
        .context("invalid worker cgroup name")?;
    ensure!(
        Uuid::parse_str(suffix)?.get_version_num() == 4,
        "invalid worker cgroup name"
    );
    ensure!(
        path.is_absolute() && parent.is_absolute(),
        "cgroup paths must be absolute"
    );
    let parent = match parent.canonicalize() {
        Ok(parent) => parent,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            ensure!(
                path.parent() == Some(parent),
                "worker cgroup is outside the delegated parent"
            );
            return match fs::symlink_metadata(path) {
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(other) => Err(other.into()),
                Ok(_) => Err(e.into()),
            };
        }
        Err(e) => return Err(e.into()),
    };
    ensure!(
        path.parent() == Some(parent.as_path()),
        "worker cgroup is outside the delegated parent"
    );
    let parent_fd = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&parent)?;
    let mut parent_stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: parent_fd is live and parent_stat points to writable storage.
    ensure!(
        unsafe { libc::fstatfs(parent_fd.as_raw_fd(), parent_stat.as_mut_ptr()) } == 0,
        "cannot inspect delegated cgroup filesystem"
    );
    // SAFETY: successful fstatfs initialized parent_stat.
    ensure!(
        unsafe { parent_stat.assume_init() }.f_type == CGROUP2_SUPER_MAGIC,
        "delegated parent is not on cgroup v2"
    );
    let dir = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(dir) => dir,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    let metadata = dir.metadata()?;
    ensure!(
        metadata.dev() == device && metadata.ino() == inode,
        "worker cgroup identity changed"
    );
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fd is live and stat points to writable storage.
    ensure!(
        unsafe { libc::fstatfs(dir.as_raw_fd(), stat.as_mut_ptr()) } == 0,
        "cannot inspect cgroup filesystem"
    );
    // SAFETY: fstatfs succeeded and initialized stat.
    ensure!(
        unsafe { stat.assume_init() }.f_type == CGROUP2_SUPER_MAGIC,
        "worker group is not on cgroup v2"
    );
    fn open_child(dir: &fs::File, name: &std::ffi::CStr, flags: i32) -> Result<fs::File> {
        // SAFETY: dir and name are valid; the returned descriptor is owned below.
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // SAFETY: fd is newly opened and has a single owner.
        Ok(unsafe { fs::File::from_raw_fd(fd) })
    }
    use std::io::{Read, Write};
    open_child(&dir, c"cgroup.kill", libc::O_WRONLY)?.write_all(b"1")?;
    let start = Instant::now();
    loop {
        let mut events = String::new();
        open_child(&dir, c"cgroup.events", libc::O_RDONLY)?
            .take(4097)
            .read_to_string(&mut events)?;
        ensure!(events.len() <= 4096, "invalid cgroup events");
        if !is_populated(&events)? {
            break;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(5),
            "worker cgroup is still populated"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // A same-user host process could race this final name check. Workers do
    // not receive the cgroup mount, and the host operator is trusted.
    let current = fs::symlink_metadata(path)?;
    ensure!(
        current.is_dir() && current.dev() == device && current.ino() == inode,
        "worker cgroup identity changed"
    );
    fs::remove_dir(path).context("cannot remove worker cgroup")?;
    Ok(())
}

fn attach_before_exec(command: &mut Command, procs: fs::File) {
    // SAFETY: the closure only uses getpid and write, works on a fixed stack
    // buffer, and returns an OS error; it performs no allocation or locking
    // between fork and exec. The captured descriptor remains open until exec.
    unsafe {
        command.pre_exec(move || {
            let mut pid = libc::getpid() as u32;
            let mut bytes = [0u8; 10];
            let mut offset = bytes.len();
            loop {
                offset -= 1;
                bytes[offset] = b'0' + (pid % 10) as u8;
                pid /= 10;
                if pid == 0 {
                    break;
                }
            }
            let data = &bytes[offset..];
            let written = libc::write(procs.as_raw_fd(), data.as_ptr().cast(), data.len());
            if written == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if written as usize != data.len() {
                return Err(std::io::Error::from_raw_os_error(libc::EIO));
            }
            Ok(())
        });
    }
}

impl Drop for WorkerCgroup {
    fn drop(&mut self) {
        // Only this process-created group is touched. Kill before removal to
        // prevent descendants from surviving a normal supervisor shutdown.
        let _ = fs::write(self.path.join("cgroup.kill"), "1");
        let _ = fs::remove_dir(&self.path);
    }
}

/// Retry cleanup only for resources recorded under unresolved actions. Returns
/// the number of failures; resource failure never makes an action successful.
pub(crate) fn recover_recorded(
    store: &mut crate::store::Store,
    only: Option<(&str, &str)>,
) -> Result<usize> {
    use serde_json::{json, Value};
    let actions: Vec<(String, String, String)> = {
        let mut stmt = store
            .conn
            .prepare("SELECT agent_id,id,args FROM actions WHERE status='outcome_unknown'")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut failures = 0;
    for (agent, action, args) in actions {
        if only.is_some_and(|(a, id)| a != agent || id != action) {
            continue;
        }
        let args: Value = serde_json::from_str(&args)?;
        let (allocations, cleaned): (Vec<(i64, Value)>, Vec<i64>) = {
            let mut stmt=store.conn.prepare("SELECT seq,kind,data FROM events WHERE agent_id=?1 AND kind IN ('worker_cgroup_allocated','worker_cgroup_cleaned') ORDER BY seq")?;
            let rows = stmt.query_map([&agent], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut allocations = Vec::new();
            let mut cleaned = Vec::new();
            for row in rows {
                let (seq, kind, data) = row?;
                let value: Value = serde_json::from_str(&data)?;
                if value["action_id"] != action {
                    continue;
                }
                if kind == "worker_cgroup_allocated" {
                    allocations.push((seq, value));
                } else if let Some(id) = value["allocation_seq"].as_i64() {
                    cleaned.push(id);
                }
            }
            (allocations, cleaned)
        };
        for (seq, data) in allocations {
            if cleaned.contains(&seq) {
                continue;
            }
            let attempt = (|| -> Result<()> {
                let parent = args
                    .get("cgroup_parent")
                    .and_then(Value::as_str)
                    .context("missing delegated parent")?;
                let path = data
                    .get("path")
                    .and_then(Value::as_str)
                    .context("missing cgroup path")?;
                if let Some(plan_seq) = data.get("plan_seq") {
                    let plan_seq = plan_seq.as_i64().context("invalid cgroup plan reference")?;
                    let raw: String = store.conn.query_row(
                        "SELECT data FROM events WHERE seq=?1 AND agent_id=?2 AND kind='worker_cgroup_planned'",
                        rusqlite::params![plan_seq, agent], |row| row.get(0),
                    ).context("missing cgroup plan")?;
                    let plan: Value = serde_json::from_str(&raw)?;
                    ensure!(
                        plan["action_id"] == action && plan["path"] == path,
                        "cgroup allocation does not match its plan"
                    );
                }
                let device = data
                    .get("device")
                    .and_then(Value::as_str)
                    .context("missing cgroup device")?
                    .parse::<u64>()?;
                let inode = data
                    .get("inode")
                    .and_then(Value::as_str)
                    .context("missing cgroup inode")?
                    .parse::<u64>()?;
                cleanup_recorded(Path::new(parent), Path::new(path), device, inode)
            })();
            let (kind, reason) = match attempt {
                Ok(()) => ("worker_cgroup_cleaned", None),
                Err(error) => {
                    failures += 1;
                    (
                        "worker_cgroup_cleanup_failed",
                        Some(error.to_string().chars().take(256).collect::<String>()),
                    )
                }
            };
            let tx = store.conn.transaction()?;
            crate::store::event(
                &tx,
                &agent,
                kind,
                json!({"action_id":action,"allocation_seq":seq,"reason":reason}),
            )?;
            tx.commit()?;
        }
    }
    Ok(failures)
}

/// Resolve creation intents after interruption. A path without recorded
/// kernel identity is never killed or removed automatically.
pub(crate) fn recover_planned(
    store: &mut crate::store::Store,
    only: Option<(&str, &str)>,
) -> Result<usize> {
    use serde_json::{json, Value};
    let actions: Vec<(String, String, String, String)> = {
        let mut stmt=store.conn.prepare("SELECT agent_id,id,args,status FROM actions WHERE status IN ('approved','outcome_unknown')")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let mut failures = 0;
    for (agent, action, args, status) in actions {
        if only.is_some_and(|(a, id)| a != agent || id != action) {
            continue;
        }
        let args: Value = serde_json::from_str(&args)?;
        let entries: Vec<(i64, String, Value)> = {
            let mut stmt=store.conn.prepare("SELECT seq,kind,data FROM events WHERE agent_id=?1 AND kind IN ('worker_cgroup_planned','worker_cgroup_allocated','worker_cgroup_cleaned','worker_cgroup_plan_resolved') ORDER BY seq")?;
            let rows = stmt.query_map([&agent], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            let mut entries = Vec::new();
            for row in rows {
                let (seq, kind, data) = row?;
                let value: Value = serde_json::from_str(&data)?;
                if value["action_id"] == action {
                    entries.push((seq, kind, value));
                }
            }
            entries
        };
        for (plan_seq, _, plan) in entries
            .iter()
            .filter(|(_, kind, _)| kind == "worker_cgroup_planned")
        {
            if entries.iter().any(|(_, kind, data)| {
                kind == "worker_cgroup_plan_resolved"
                    && data["plan_seq"].as_i64() == Some(*plan_seq)
            }) {
                continue;
            }
            let allocation = entries.iter().find(|(_, kind, data)| {
                kind == "worker_cgroup_allocated" && data["plan_seq"].as_i64() == Some(*plan_seq)
            });
            let attempt = (|| -> Result<()> {
                if let Some((allocation_seq, _, _)) = allocation {
                    ensure!(
                        entries
                            .iter()
                            .any(|(_, kind, data)| kind == "worker_cgroup_cleaned"
                                && data["allocation_seq"].as_i64() == Some(*allocation_seq)),
                        "recorded cgroup has not been cleaned"
                    );
                    return Ok(());
                }
                let path = Path::new(
                    plan.get("path")
                        .and_then(Value::as_str)
                        .context("missing planned path")?,
                );
                let parent = Path::new(
                    args.get("cgroup_parent")
                        .and_then(Value::as_str)
                        .context("missing delegated parent")?,
                );
                ensure!(
                    path.is_absolute() && parent.is_absolute(),
                    "invalid cgroup path"
                );
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.strip_prefix("ollo-worker-"))
                    .context("invalid planned cgroup name")?;
                ensure!(
                    Uuid::parse_str(name)?.get_version_num() == 4,
                    "invalid planned cgroup name"
                );
                match parent.canonicalize() {
                    Ok(actual) => ensure!(
                        path.parent() == Some(actual.as_path()),
                        "planned cgroup is outside delegated parent"
                    ),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => ensure!(
                        path.parent() == Some(parent),
                        "planned parent cannot be verified"
                    ),
                    Err(e) => return Err(e.into()),
                }
                match fs::symlink_metadata(path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e.into()),
                    Ok(_) => anyhow::bail!("planned cgroup exists without recorded identity"),
                }
            })();
            let tx = store.conn.transaction()?;
            match attempt {
                Ok(()) => crate::store::event(
                    &tx,
                    &agent,
                    "worker_cgroup_plan_resolved",
                    json!({"action_id":action,"plan_seq":plan_seq}),
                )?,
                Err(error) => {
                    failures += 1;
                    if status == "approved" {
                        tx.execute("UPDATE actions SET status='outcome_unknown' WHERE id=?1 AND status='approved'",[&action])?;
                        tx.execute(
                            "UPDATE agents SET state='needs_reconciliation' WHERE id=?1",
                            [&agent],
                        )?;
                    }
                    crate::store::event(
                        &tx,
                        &agent,
                        "worker_cgroup_plan_unverified",
                        json!({"action_id":action,"plan_seq":plan_seq,"reason":error.to_string().chars().take(256).collect::<String>()}),
                    )?;
                }
            }
            tx.commit()?;
        }
    }
    Ok(failures)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn population_status_requires_an_unambiguous_kernel_value() {
        assert!(!is_populated("populated 0\nfrozen 0\n").unwrap());
        assert!(is_populated("populated 1\n").unwrap());
        for invalid in [
            "",
            "frozen 0",
            "populated 2",
            "populated 0 extra",
            "populated 0\npopulated 1",
        ] {
            assert!(is_populated(invalid).is_err());
        }
    }

    #[test]
    fn cleanup_rejects_wrong_identity_and_non_cgroup_filesystems() {
        use std::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(format!("ollo-worker-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), "untouched").unwrap();
        let meta = fs::metadata(&path).unwrap();
        assert!(cleanup_recorded(root.path(), &path, meta.dev(), meta.ino() + 1).is_err());
        assert!(cleanup_recorded(root.path(), &path, meta.dev(), meta.ino()).is_err());
        assert_eq!(fs::read_to_string(path.join("keep")).unwrap(), "untouched");
        assert!(cleanup_recorded(root.path(), &root.path().join("bad-name"), 0, 0).is_err());
    }

    #[test]
    fn placement_runs_before_exec_and_failure_aborts_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pid");
        let file = fs::File::create(&path).unwrap();
        let mut command = Command::new("/usr/bin/true");
        attach_before_exec(&mut command, file);
        let mut child = command.spawn().unwrap();
        let pid = child.id();
        assert!(child.wait().unwrap().success());
        assert_eq!(fs::read_to_string(path).unwrap(), pid.to_string());

        let mut failing = Command::new("/usr/bin/true");
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        attach_before_exec(&mut failing, full);
        assert!(failing.spawn().is_err());
    }
}
