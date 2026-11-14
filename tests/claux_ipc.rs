#![cfg(unix)]
use ollo::{claux_ipc, store::Store};
use serde_json::{json, Value};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
};

fn request() -> Value {
    json!({"schema_version":1,"request_id":uuid::Uuid::new_v4().to_string(),"tool":"Write","input":{"content":"private"},"cwd":"/tmp/workspace","read_only":false,"proposed_decision":"allow"})
}

#[test]
#[ignore = "requires Unix socket operations"]
fn supervisor_commits_before_sending_denial_over_channel() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("workspace");
    std::fs::create_dir(&ws).unwrap();
    let db = root.path().join("db");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("objective", &ws).unwrap();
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
    let (client, server) = UnixStream::pair().unwrap();
    let a = agent.clone();
    let p = parent.clone();
    let thread = std::thread::spawn(move || {
        claux_ipc::handle(&mut store, &a, &p, server).unwrap();
        store
    });
    let req = request();
    let mut response = Vec::new();
    claux_ipc::forward_connected(
        client,
        serde_json::to_vec(&req).unwrap().as_slice(),
        &mut response,
    )
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&response).unwrap(),
        json!({"request_id":req["request_id"],"decision":"deny"})
    );
    let store = thread.join().unwrap();
    assert_eq!(store.claux_children(&agent, &parent).unwrap().len(), 1);
    assert_eq!(store.inspect(&agent).unwrap().state, "running");
}

#[test]
#[ignore = "requires Unix socket operations"]
fn invalid_peer_replies_never_reach_claux() {
    for reply in [
        json!({"request_id":"wrong","decision":"deny"}),
        json!({"request_id":"wrong","decision":"allow"}),
        json!({"invalid":true}),
    ] {
        let (client, mut server) = UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            let mut input = Vec::new();
            server.read_to_end(&mut input).unwrap();
            server.write_all(reply.to_string().as_bytes()).unwrap();
        });
        let mut output = Vec::new();
        assert!(claux_ipc::forward_connected(
            client,
            serde_json::to_vec(&request()).unwrap().as_slice(),
            &mut output
        )
        .is_err());
        assert!(output.is_empty());
        thread.join().unwrap();
    }
}

#[test]
#[ignore = "requires Unix socket operations"]
fn matching_allow_reply_is_rejected() {
    let req = request();
    let id = req["request_id"].as_str().unwrap().to_owned();
    let (client, mut server) = UnixStream::pair().unwrap();
    let thread = std::thread::spawn(move || {
        let mut input = Vec::new();
        server.read_to_end(&mut input).unwrap();
        server
            .write_all(
                json!({"request_id":id,"decision":"allow"})
                    .to_string()
                    .as_bytes(),
            )
            .unwrap();
    });
    let mut output = Vec::new();
    assert!(claux_ipc::forward_connected(
        client,
        serde_json::to_vec(&req).unwrap().as_slice(),
        &mut output
    )
    .is_err());
    assert!(output.is_empty());
    thread.join().unwrap();
}

#[test]
#[ignore = "requires local Unix and TCP sockets and OLLO_TEST_CLAUX"]
fn real_claux_gate_denial_is_journaled() {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let claux = std::env::var("OLLO_TEST_CLAUX")
        .expect("set OLLO_TEST_CLAUX to an absolute Claux binary path");
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("workspace");
    std::fs::create_dir(&ws).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("objective", &ws).unwrap();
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
    let mut listener = claux_ipc::ManagedListener::bind(&agent, &parent, 1).unwrap();
    let socket = listener.path().to_owned();
    let mut child = Command::new("python3")
        .arg("tests/claux_gate_smoke.py")
        .arg(claux)
        .arg(env!("CARGO_BIN_EXE_ollo-claux-gate"))
        .arg(&socket)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        match listener.serve_ready(&mut store) {
            Ok(true) => break,
            Ok(false) if start.elapsed() < Duration::from_secs(25) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            result => {
                let _ = child.kill();
                panic!("gate connection failed: {result:?}");
            }
        }
    }
    assert_eq!(listener.remaining(), 0);
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let children = store.claux_children(&agent, &parent).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0]["tool"], "Write");
    assert_eq!(children[0]["decision"], "denied");
    drop(listener);
    assert!(!socket.exists());
}

#[test]
#[ignore = "requires Unix socket operations"]
fn read_opt_in_never_accepts_allow_for_other_tools() {
    use std::os::unix::net::UnixListener;
    for (tool, cwd, expected) in [
        ("Read", "/workspace", true),
        ("Write", "/workspace", false),
        ("Read", "/tmp", false),
    ] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("gate.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let req = json!({"schema_version":1,"request_id":uuid::Uuid::new_v4().to_string(),"tool":tool,"input":{"file_path":"/workspace/a"},"cwd":cwd,"read_only":true,"proposed_decision":"allow"});
        let id = req["request_id"].as_str().unwrap().to_owned();
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut input = Vec::new();
            stream.read_to_end(&mut input).unwrap();
            stream
                .write_all(
                    json!({"request_id":id,"decision":"allow"})
                        .to_string()
                        .as_bytes(),
                )
                .unwrap();
        });
        let mut out = Vec::new();
        let bytes = serde_json::to_vec(&req).unwrap();
        let result = claux_ipc::forward_read(&path, bytes.as_slice(), &mut out);
        thread.join().unwrap();
        assert_eq!(result.is_ok(), expected, "{tool} {cwd}");
        if !expected {
            assert!(out.is_empty());
        }
    }
}
