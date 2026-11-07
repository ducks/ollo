use ollo::store::Store;
use serde_json::json;
use std::fs;

#[test]
fn agents_persist_without_mixing_and_approvals_bind_exact_action() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("ollo.db");
    let a = root.path().join("a");
    let b = root.path().join("b");
    fs::create_dir_all(&a).unwrap();
    fs::create_dir_all(&b).unwrap();
    let mut store = Store::open(&db).unwrap();
    let one = store.create_agent("first objective", &a).unwrap();
    let two = store.create_agent("second objective", &b).unwrap();
    assert!(store.create_agent("duplicate workspace", &a).is_err());
    let action = store
        .propose(&one, "write", json!({"path":"report.md","content":"hello"}))
        .unwrap();
    let hash = store.actions(&one).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(store.decide(&two, &action, &hash, true, i64::MAX).is_err());
    assert!(store
        .decide(&one, &action, "wrong", true, i64::MAX)
        .is_err());
    assert!(store.decide(&one, &action, &hash, true, 0).is_err());
    store.decide(&one, &action, &hash, true, i64::MAX).unwrap();
    assert!(store.decide(&one, &action, &hash, true, i64::MAX).is_err());
    assert!(store.actions(&two).unwrap().is_empty());
    drop(store);
    let store = Store::open(&db).unwrap();
    assert_eq!(store.inspect(&one).unwrap().objective, "first objective");
    assert_eq!(store.inspect(&two).unwrap().objective, "second objective");
    assert_eq!(store.actions(&one).unwrap()[0]["status"], "approved");
    assert_eq!(store.events(&one).unwrap().len(), 3);
}

#[test]
fn refuses_concurrent_database_owners_and_future_schema() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("ollo.db");
    let store = Store::open(&db).unwrap();
    assert!(Store::open(&db).is_err());
    drop(store);
    let dbconn = rusqlite::Connection::open(&db).unwrap();
    dbconn.pragma_update(None, "user_version", 99).unwrap();
    drop(dbconn);
    assert!(Store::open(&db).is_err());
}

#[test]
fn approval_cannot_grant_capability_and_is_single_use() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let id = store.create_agent("objective", &workspace).unwrap();
    let action = store
        .propose(&id, "shell", json!({"command":"true"}))
        .unwrap();
    let hash = store.actions(&id).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&id, &action, &hash, true, i64::MAX).unwrap();
    assert!(store.claim_action(&id, &action).is_err());
    store.grant(&id, "shell").unwrap();
    assert!(store.claim_action(&id, &action).is_err()); // changed policy invalidates approval
}

#[test]
fn crash_worker() {
    let Ok(db) = std::env::var("OLLO_CRASH_TEST_DB") else {
        return;
    };
    let mut store = Store::open(std::path::Path::new(&db)).unwrap();
    store
        .claim_action(
            &std::env::var("OLLO_CRASH_TEST_AGENT").unwrap(),
            &std::env::var("OLLO_CRASH_TEST_ACTION").unwrap(),
        )
        .unwrap();
    // Simulate an external effect committed before the worker records a result.
    fs::write(
        std::env::var("OLLO_CRASH_TEST_EFFECT").unwrap(),
        "effect once",
    )
    .unwrap();
    fs::write(std::env::var("OLLO_CRASH_TEST_READY").unwrap(), "started").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(60));
}

#[test]
fn killed_process_requires_reconciliation_and_never_replays_action() {
    use std::process::{Command, Stdio};
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    fs::create_dir(&workspace).unwrap();
    let db = root.path().join("db");
    let marker = root.path().join("started");
    let effect = root.path().join("external-effect");
    let mut store = Store::open(&db).unwrap();
    let id = store.create_agent("objective", &workspace).unwrap();
    store.grant(&id, "shell").unwrap();
    let action = store
        .propose(&id, "shell", json!({"command":"publish"}))
        .unwrap();
    let hash = store.actions(&id).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&id, &action, &hash, true, i64::MAX).unwrap();
    drop(store);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "crash_worker", "--nocapture"])
        .env("OLLO_CRASH_TEST_DB", &db)
        .env("OLLO_CRASH_TEST_AGENT", &id)
        .env("OLLO_CRASH_TEST_ACTION", &action)
        .env("OLLO_CRASH_TEST_READY", &marker)
        .env("OLLO_CRASH_TEST_EFFECT", &effect)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !marker.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "child did not dispatch"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(fs::read_to_string(effect).unwrap(), "effect once");
    let mut store = Store::open(&db).unwrap();
    assert_eq!(store.recover().unwrap(), 0); // open already recovered the action
    assert_eq!(store.inspect(&id).unwrap().state, "needs_reconciliation");
    assert!(store.claim_action(&id, &action).is_err());
    assert!(store.reconcile(&id, &action, "applied", "").is_err());
    store
        .reconcile(&id, &action, "applied", "confirmed in target")
        .unwrap();
    assert_eq!(store.actions(&id).unwrap()[0]["status"], "succeeded");
    assert!(store.claim_action(&id, &action).is_err());
    assert_eq!(store.recover().unwrap(), 0);
}

#[test]
fn durable_completed_action_is_never_claimed_twice() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let db = root.path().join("state.db");
    let mut store = Store::open(&db).unwrap();
    let id = store.create_agent("prepare report", &workspace).unwrap();
    store.grant(&id, "write").unwrap();
    let action = store
        .propose(&id, "write", json!({"path":"report.md"}))
        .unwrap();
    let hash = store.actions(&id).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&id, &action, &hash, true, i64::MAX).unwrap();
    store.claim_action(&id, &action).unwrap();
    store.finish_action(&id, &action, true, "written").unwrap();
    drop(store);
    let mut store = Store::open(&db).unwrap();
    assert_eq!(store.actions(&id).unwrap()[0]["status"], "succeeded");
    assert!(store.claim_action(&id, &action).is_err());
    assert!(store.finish_action(&id, &action, true, "again").is_err());
}

#[test]
fn changed_action_arguments_invalidate_an_existing_approval() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    fs::create_dir(&workspace).unwrap();
    let db = root.path().join("state.db");
    let mut store = Store::open(&db).unwrap();
    let id = store.create_agent("prepare report", &workspace).unwrap();
    store.grant(&id, "write").unwrap();
    let action = store
        .propose(&id, "write", json!({"path":"report.md"}))
        .unwrap();
    let hash = store.actions(&id).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&id, &action, &hash, true, i64::MAX).unwrap();
    drop(store);
    let dbconn = rusqlite::Connection::open(&db).unwrap();
    dbconn
        .execute(
            "UPDATE actions SET args=?1 WHERE id=?2",
            rusqlite::params![r#"{"path":"other.md"}"#, action],
        )
        .unwrap();
    drop(dbconn);
    let mut store = Store::open(&db).unwrap();
    assert!(store.claim_action(&id, &action).is_err());
    store.abandon(&id, &action).unwrap();
    assert_eq!(store.inspect(&id).unwrap().state, "ready");
}
