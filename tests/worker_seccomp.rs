#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::{
    io::{Seek, SeekFrom},
    os::{fd::AsRawFd, unix::process::CommandExt},
    process::Command,
};

#[test]
#[ignore = "requires working Bubblewrap user namespaces"]
fn seccomp_blocks_network_and_namespace_creation_inside_bubblewrap() {
    let mut profile = tempfile::tempfile().unwrap();
    ollo::worker_seccomp::write_filter(&mut profile).unwrap();
    profile.seek(SeekFrom::Start(0)).unwrap();
    let fd = profile.as_raw_fd();
    let script = r#"
import ctypes, errno, socket, subprocess, sys
s=socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.close()
try:
    socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    raise AssertionError('network socket allowed')
except OSError as e:
    assert e.errno == errno.EPERM, e
libc=ctypes.CDLL(None, use_errno=True)
assert libc.unshare(0x40000000) == -1
assert ctypes.get_errno() == errno.EPERM
child = subprocess.run([sys.executable, '-c', 'import ctypes; ctypes.CDLL(None).syscall(0x40000000)'])
assert child.returncode == -31, child.returncode  # SIGSYS on x86-64 Linux
"#;
    let mut cmd = Command::new("/usr/bin/bwrap");
    cmd.args([
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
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
        "--seccomp",
        &fd.to_string(),
        "--",
        "/usr/bin/python3",
        "-c",
        script,
    ]);
    // SAFETY: fcntl is async-signal-safe, and fd is held open by profile.
    unsafe {
        cmd.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let output = cmd.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
