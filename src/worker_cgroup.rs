//! Linux cgroup-v2 resource boundary for a future isolated worker launcher.
//! Creating a cgroup does not itself launch or isolate a worker.
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, process::CommandExt},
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
        let path = parent.join(format!("ollo-worker-{}", Uuid::new_v4()));
        fs::create_dir(&path).context("cannot create delegated worker cgroup")?;
        let group = Self { path };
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
