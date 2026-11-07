use ollo::store::Store;
use serde_json::json;
use std::fs;

#[test]
fn timers_and_events_survive_restart_and_are_agent_scoped() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a");
    let b = root.path().join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let db = root.path().join("db");
    let mut store = Store::open(&db).unwrap();
    let first = store.create_agent("a", &a).unwrap();
    let second = store.create_agent("b", &b).unwrap();
    store.wait_until(&first, i64::MAX).unwrap();
    store.wait_event(&second, "build.finished").unwrap();
    assert!(store.signal(&first, "build.finished", json!({})).is_err());
    assert!(store.signal(&second, "wrong", json!({})).is_err());
    drop(store);
    let dbconn = rusqlite::Connection::open(&db).unwrap();
    dbconn
        .execute("UPDATE wakeups SET due_at=1 WHERE agent_id=?1", [&first])
        .unwrap();
    drop(dbconn);
    let mut store = Store::open(&db).unwrap();
    assert_eq!(store.wake_due().unwrap(), 1);
    assert_eq!(store.wake_due().unwrap(), 0);
    assert_eq!(store.inspect(&first).unwrap().state, "ready");
    assert_eq!(store.inspect(&second).unwrap().state, "waiting_event");
    store
        .signal(&second, "build.finished", json!({"ok":true}))
        .unwrap();
    assert_eq!(store.inspect(&second).unwrap().state, "ready");
    assert!(store.signal(&second, "build.finished", json!({})).is_err());
}

#[test]
fn an_approved_action_cannot_be_interleaved_with_a_wait() {
    let root = tempfile::tempdir().unwrap();
    let w = root.path().join("w");
    fs::create_dir(&w).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let a = store.create_agent("objective", &w).unwrap();
    store.grant(&a, "write").unwrap();
    let action = store.propose(&a, "write", json!({})).unwrap();
    let hash = store.actions(&a).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&a, &action, &hash, true, i64::MAX).unwrap();
    assert!(store.wait_event(&a, "x").is_err());
    assert!(store.wait_until(&a, i64::MAX).is_err());
    assert!(store.propose(&a, "write", json!({})).is_err());
    store.claim_action(&a, &action).unwrap();
}
