#![cfg(target_os = "linux")]
use ollo::worker_cgroup::{Limits, WorkerCgroup};

fn limits() -> Limits {
    Limits {
        memory_bytes: 64 * 1024 * 1024,
        max_processes: 8,
        cpu_quota_us: 50_000,
    }
}

#[test]
fn rejects_non_cgroup_filesystem_and_invalid_limits() {
    let root = tempfile::tempdir().unwrap();
    assert!(WorkerCgroup::create(root.path(), limits()).is_err());
    assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    let mut invalid = limits();
    invalid.max_processes = 0;
    assert!(WorkerCgroup::create(root.path(), invalid).is_err());
    invalid = limits();
    invalid.cpu_quota_us = 0;
    assert!(WorkerCgroup::create(root.path(), invalid).is_err());
}

#[test]
#[ignore = "requires writable delegated cgroup v2 in OLLO_TEST_CGROUP"]
fn creates_verified_limits_and_removes_group() {
    let parent = std::env::var("OLLO_TEST_CGROUP").expect("set OLLO_TEST_CGROUP");
    let group = WorkerCgroup::create(std::path::Path::new(&parent), limits()).unwrap();
    let path = group.path().to_owned();
    assert_eq!(
        std::fs::read_to_string(path.join("pids.max"))
            .unwrap()
            .trim(),
        "8"
    );
    assert_eq!(
        std::fs::read_to_string(path.join("memory.swap.max"))
            .unwrap()
            .trim(),
        "0"
    );
    let mut command = std::process::Command::new("/usr/bin/sleep");
    command.arg("30");
    group.prepare_command(&mut command).unwrap();
    let mut child = command.spawn().unwrap();
    let members = std::fs::read_to_string(path.join("cgroup.procs")).unwrap();
    assert!(members.lines().any(|line| line == child.id().to_string()));
    group.shutdown(std::time::Duration::from_secs(5)).unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(!path.exists());
}
