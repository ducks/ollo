#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use ollo::{
    claux_ipc::ManagedListener,
    store::Store,
    worker_cgroup::{Limits, WorkerCgroup},
    worker_seccomp,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    net::TcpListener,
    os::{
        fd::AsRawFd,
        unix::{net::UnixListener, process::CommandExt},
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires Bubblewrap, socat, Claux, and a disposable delegated cgroup"]
fn real_claux_model_turn_uses_scoped_mock_and_journaled_gate() {
    let delegated = std::env::var("OLLO_TEST_CGROUP").expect("OLLO_TEST_CGROUP");
    let claux = std::env::var("OLLO_TEST_CLAUX").expect("OLLO_TEST_CLAUX");
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    upstream.set_nonblocking(true).unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        upstream.local_addr().unwrap()
    );
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store
        .configure_provider(
            &agent,
            &ollo::provider::ProviderConfig {
                endpoint,
                model: "fixture-model".into(),
                credential_env: None,
                max_output_tokens: 16384,
                timeout_seconds: 10,
            },
            2,
        )
        .unwrap();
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
    let mut gate = ManagedListener::bind(&agent, &parent, 1).unwrap();
    let provider_path = root.path().join("provider.sock");
    let provider = UnixListener::bind(&provider_path).unwrap();
    provider.set_nonblocking(true).unwrap();
    let provider_thread = std::thread::spawn(move || {
        let mut messages = Vec::new();
        let start = Instant::now();
        for n in 0..2 {
            let mut stream = loop {
                match upstream.accept() {
                    Ok((s, _)) => break s,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && start.elapsed() < Duration::from_secs(25) =>
                    {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(e) => panic!("mock provider accept: {e}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            assert!(len > 0 && len < 1024 * 1024);
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            messages.push(serde_json::from_slice::<Value>(&body).unwrap());
            let chunk = if n == 0 {
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_fixture","type":"function","function":{"name":"Write","arguments":"{\"file_path\":\"/workspace/no-file\",\"content\":\"fixture\"}"}}]},"finish_reason":"tool_calls"}]})
            } else {
                json!({"choices":[{"index":0,"delta":{"content":"Finished."},"finish_reason":"stop"}]})
            };
            let payload = format!("data: {chunk}\n\ndata: [DONE]\n\n");
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",payload.len(),payload).unwrap();
        }
        messages
    });
    let group = WorkerCgroup::create(
        std::path::Path::new(&delegated),
        Limits {
            memory_bytes: 512 * 1024 * 1024,
            max_processes: 32,
            cpu_quota_us: 100_000,
        },
    )
    .unwrap();
    let mut filter = tempfile::tempfile().unwrap();
    worker_seccomp::write_loopback_relay_filter(&mut filter).unwrap();
    filter.seek(SeekFrom::Start(0)).unwrap();
    let fd = filter.as_raw_fd();
    let script = r#"
import json, os, socket, subprocess, time
for family in (socket.AF_INET6, socket.AF_NETLINK):
    try:
        socket.socket(family, socket.SOCK_STREAM)
        raise AssertionError('unexpected socket family allowed')
    except OSError as e:
        assert e.errno == 1, e
relay = subprocess.Popen(['/usr/bin/socat', 'TCP-LISTEN:18080,bind=127.0.0.1,reuseaddr,fork', 'UNIX-CONNECT:/run/ollo/provider.sock'])
try:
    time.sleep(0.4)
    assert relay.poll() is None
    open('/tmp/gate','w').write('#!/bin/sh\nexec /run/ollo/gatebin --socket /run/ollo/gate.sock\n')
    os.chmod('/tmp/gate',0o700)
    open('/tmp/config.toml','w').write('default_model = "test"\n[providers.fixture]\ntype = "openai"\nbase_url = "http://127.0.0.1:18080/v1"\napi_key_env = "CLAUX_TEST_KEY"\n[model_profiles.test]\nprovider = "fixture"\nmodel = "fixture-model"\ncontext_window = 32000\n')
    p=subprocess.run(['/run/ollo/claux','--config','/tmp/config.toml','--print','Write the file.','--permission-mode','bypass','--permission-gate','/tmp/gate','--output-format','json'],capture_output=True,text=True,timeout=20)
    assert p.returncode==0, p.stderr
    assert json.loads(p.stdout)['result']=='Finished.', p.stdout
    assert not os.path.exists('/workspace/no-file')
finally:
    relay.terminate()
    relay.wait(timeout=3)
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
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "CLAUX_TEST_KEY",
        "fixture",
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
    .arg(&provider_path)
    .args(["/run/ollo/provider.sock", "--ro-bind"])
    .arg(&claux)
    .args(["/run/ollo/claux", "--ro-bind"])
    .arg(env!("CARGO_BIN_EXE_ollo-claux-gate"))
    .args(["/run/ollo/gatebin", "--ro-bind"])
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
    // SAFETY: fcntl is async-signal-safe and the profile descriptor remains open.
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
    let start = Instant::now();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let mut gate_done = false;
    let mut calls = 0;
    while !gate_done || calls < 2 {
        if !gate_done {
            match gate.serve_ready(&mut store) {
                Ok(true) => gate_done = true,
                Ok(false) => {}
                Err(e) => panic!("gate failed: {e}"),
            }
        }
        match provider.accept() {
            Ok((stream, _)) => {
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let reader = stream.try_clone().unwrap();
                runtime
                    .block_on(ollo::provider_bridge::serve_one(
                        &mut store,
                        &agent,
                        &parent,
                        "claux.worker",
                        reader,
                        stream,
                    ))
                    .unwrap();
                calls += 1;
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("provider bridge accept failed: {e}"),
        }
        if start.elapsed() >= Duration::from_secs(25) || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            panic!(
                "worker ended before bridge completed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let messages = provider_thread.join().unwrap();
    let config = ollo::provider::ProviderConfig {
        endpoint: "http://127.0.0.1:18080/v1/chat/completions".into(),
        model: "fixture-model".into(),
        credential_env: None,
        max_output_tokens: 16384,
        timeout_seconds: 10,
    };
    for message in &messages {
        ollo::provider_bridge::validate_request(
            &config,
            "POST",
            "/v1/chat/completions",
            &serde_json::to_vec(message).unwrap(),
        )
        .expect("Claux fixture request should satisfy the bridge policy");
    }
    assert!(messages[1]["messages"]
        .to_string()
        .to_lowercase()
        .contains("denied"));
    assert_eq!(
        store.claux_children(&agent, &parent).unwrap()[0]["tool"],
        "Write"
    );
    assert_eq!(store.model_calls(&agent).unwrap().len(), 2);
    assert!(store
        .model_calls(&agent)
        .unwrap()
        .iter()
        .all(|c| c["status"] == "completed"));
    group.shutdown(Duration::from_secs(5)).unwrap();
}
