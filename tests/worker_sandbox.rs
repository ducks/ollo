#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use ollo::{
    claux_ipc::ManagedListener,
    store::Store,
    worker_cgroup::{Limits, WorkerCgroup},
    worker_seccomp,
};
use serde_json::json;
use std::{
    io::{Seek, SeekFrom},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires Bubblewrap and a disposable delegated cgroup"]
fn sandboxed_process_uses_journaled_gate_with_enforced_resource_limits() {
    let delegated = std::env::var("OLLO_TEST_CGROUP").expect("set OLLO_TEST_CGROUP");
    let claux = std::env::var("OLLO_TEST_CLAUX").expect("set OLLO_TEST_CLAUX");
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    let parent = store.propose(&agent, "claux.worker", json!({})).unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &parent, &hash, true, i64::MAX)
        .unwrap();
    store.claim_action(&agent, &parent).unwrap();
    let mut listener = ManagedListener::bind(&agent, &parent, 1).unwrap();
    let group = WorkerCgroup::create(
        std::path::Path::new(&delegated),
        Limits {
            memory_bytes: 128 * 1024 * 1024,
            max_processes: 12,
            cpu_quota_us: 50_000,
        },
    )
    .unwrap();
    let mut filter = tempfile::tempfile().unwrap();
    worker_seccomp::write_filter(&mut filter).unwrap();
    filter.seek(SeekFrom::Start(0)).unwrap();
    let fd = filter.as_raw_fd();
    let script = r#"
import errno, json, socket, subprocess
version = subprocess.run(['/run/ollo/claux', '--help'], capture_output=True, text=True)
assert version.returncode == 0 and 'usage:' in version.stdout.lower(), (version.stdout, version.stderr)
try:
    socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    raise AssertionError('network socket allowed')
except OSError as e:
    assert e.errno == errno.EPERM
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect('/run/ollo/gate.sock')
r = {'schema_version': 1, 'request_id': 'fc044877-4daa-4e39-a0b8-d8ef74c5846c', 'tool': 'Write', 'input': {'content':'fixture-secret'}, 'cwd': '/workspace', 'read_only': False, 'proposed_decision': 'allow'}
s.sendall(json.dumps(r).encode())
s.shutdown(socket.SHUT_WR)
a = json.loads(s.recv(4096))
assert a == {'request_id':r['request_id'], 'decision':'deny'}, a
"#;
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
        "--ro-bind",
        "/usr",
        "/usr",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib",
        "/lib64",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--dir",
        "/run",
        "--dir",
        "/run/ollo",
        "--ro-bind",
    ])
    .arg(listener.path())
    .args(["/run/ollo/gate.sock", "--ro-bind"])
    .arg(&claux)
    .args(["/run/ollo/claux", "--ro-bind"])
    .arg(&workspace)
    .args([
        "/workspace",
        "--chdir",
        "/workspace",
        "--seccomp",
        &fd.to_string(),
        "--",
        "/usr/bin/python3",
        "-c",
        script,
    ]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    group.prepare_command(&mut cmd).unwrap();
    // SAFETY: the only operation after fork is async-signal-safe fcntl.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = cmd.spawn().unwrap();
    let started = Instant::now();
    loop {
        match listener.serve_ready(&mut store) {
            Ok(true) => break,
            Ok(false) if started.elapsed() < Duration::from_secs(15) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            result => {
                let _ = child.kill();
                let out = child.wait_with_output().unwrap();
                panic!(
                    "listener {result:?}; worker: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(store.claux_children(&agent, &parent).unwrap().len(), 1);
    group.shutdown(Duration::from_secs(5)).unwrap();
}
