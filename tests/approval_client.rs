use ollo::store::{ApprovalClient, Store};
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn wait(path: &Path) {
    let limit = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < limit, "timed out waiting for worker");
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn owner_process_fixture() {
    let Ok(db) = std::env::var("OLLO_APPROVAL_TEST_DB") else {
        return;
    };
    let mut store = Store::open(Path::new(&db)).unwrap();
    let agent = std::env::var("OLLO_APPROVAL_TEST_AGENT").unwrap();
    let action = std::env::var("OLLO_APPROVAL_TEST_ACTION").unwrap();
    fs::write(std::env::var("OLLO_APPROVAL_TEST_READY").unwrap(), "ready").unwrap();
    let limit = Instant::now() + Duration::from_secs(10);
    while store.inspect(&agent).unwrap().state != "action_ready" {
        assert!(Instant::now() < limit, "approval missing");
        std::thread::sleep(Duration::from_millis(10));
    }
    store.claim_action(&agent, &action).unwrap();
    fs::write(
        std::env::var("OLLO_APPROVAL_TEST_STARTED").unwrap(),
        "started",
    )
    .unwrap();
    std::thread::sleep(Duration::from_secs(60));
}
#[test]
fn approval_client_can_decide_without_stealing_ownership_or_recovering_live_work() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    fs::create_dir(&work).unwrap();
    let db = root.path().join("state.db");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("test", &work).unwrap();
    store.grant(&agent, "write").unwrap();
    let action = store
        .propose(&agent, "write", json!({"path":"report"}))
        .unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(store);
    let ready = root.path().join("ready");
    let started = root.path().join("started");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "owner_process_fixture", "--nocapture"])
        .env("OLLO_APPROVAL_TEST_DB", &db)
        .env("OLLO_APPROVAL_TEST_AGENT", &agent)
        .env("OLLO_APPROVAL_TEST_ACTION", &action)
        .env("OLLO_APPROVAL_TEST_READY", &ready)
        .env("OLLO_APPROVAL_TEST_STARTED", &started)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait(&ready);
    assert!(Store::open(&db).is_err());
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ollo"))
            .arg("--db")
            .arg(&db)
            .args(args)
            .output()
            .unwrap()
    };
    let actions = cli(&["approval", "actions", &agent]);
    assert!(actions.status.success());
    let actions: Value = serde_json::from_slice(&actions.stdout).unwrap();
    assert_eq!(actions[0]["status"], "approval_pending");
    assert!(!cli(&[
        "approval",
        "allow",
        &agent,
        &action,
        "--action-hash",
        "wrong",
        "--expires-at",
        "4102444800"
    ])
    .status
    .success());
    assert!(cli(&[
        "approval",
        "allow",
        &agent,
        &action,
        "--action-hash",
        &hash,
        "--expires-at",
        "4102444800"
    ])
    .status
    .success());
    assert!(!cli(&[
        "approval",
        "allow",
        &agent,
        &action,
        "--action-hash",
        &hash,
        "--expires-at",
        "4102444800"
    ])
    .status
    .success());
    wait(&started);
    let client = ApprovalClient::open(&db).unwrap();
    assert_eq!(client.actions(&agent).unwrap()[0]["status"], "started");
    assert_eq!(client.inspect(&agent).unwrap().state, "running");
    for (command, expected) in [("inspect", "running"), ("actions", "started")] {
        let output = cli(&["observe", command, &agent]);
        assert!(output.status.success());
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        if command == "inspect" {
            assert_eq!(value["state"], expected);
        } else {
            assert_eq!(value[0]["status"], expected);
        }
    }
    let output = cli(&["observe", "logs", &agent]);
    assert!(output.status.success());
    let events: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert!(events.iter().any(|event| event["kind"] == "action_started"));
    let output = cli(&["observe", "calls", &agent]);
    assert!(output.status.success());
    let calls: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert!(calls.is_empty());
    let output = cli(&["observe", "list"]);
    assert!(output.status.success());
    let agents: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(agents[0]["id"], agent);
    assert_eq!(client.actions(&agent).unwrap()[0]["status"], "started");
    drop(client);
    child.kill().unwrap();
    child.wait().unwrap();
    let store = Store::open(&db).unwrap();
    assert_eq!(
        store.actions(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
}
#[test]
fn approval_client_never_creates_or_migrates_databases() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("missing.db");
    assert!(ApprovalClient::open(&db).is_err());
    assert!(!db.exists());
    let output = Command::new(env!("CARGO_BIN_EXE_ollo"))
        .arg("--db")
        .arg(&db)
        .args(["observe", "list"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!db.exists());
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.pragma_update(None, "user_version", 99).unwrap();
    drop(conn);
    assert!(ApprovalClient::open(&db).is_err());
}

#[test]
fn simultaneous_decisions_cannot_both_succeed() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    fs::create_dir(&work).unwrap();
    let db = root.path().join("state.db");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("test", &work).unwrap();
    let action = store
        .propose(&agent, "write", json!({"path":"file"}))
        .unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let tasks: Vec<_> = [true, false]
        .into_iter()
        .map(|allow| {
            let db = db.clone();
            let agent = agent.clone();
            let action = action.clone();
            let hash = hash.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let mut client = ApprovalClient::open(&db).unwrap();
                barrier.wait();
                client
                    .decide(&agent, &action, &hash, allow, i64::MAX)
                    .is_ok()
            })
        })
        .collect();
    let successes = tasks
        .into_iter()
        .map(|t| t.join().unwrap())
        .filter(|success| *success)
        .count();
    assert_eq!(successes, 1);
    assert_eq!(
        store
            .events(&agent)
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "approval_decided")
            .count(),
        1
    );
}
