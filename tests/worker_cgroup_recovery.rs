#![cfg(target_os = "linux")]
use ollo::store::Store;
use serde_json::json;
use std::os::unix::fs::MetadataExt;

#[test]
fn recovery_never_touches_an_unverified_filesystem_or_clears_reconciliation() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let db = root.path().join("db");
    let fake_parent = root.path().join("not-cgroup");
    std::fs::create_dir(&fake_parent).unwrap();
    let fake_group = fake_parent.join(format!("ollo-worker-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&fake_group).unwrap();
    std::fs::write(fake_group.join("keep"), "safe").unwrap();
    let metadata = std::fs::metadata(&fake_group).unwrap();
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    let action = store
        .propose(&agent, "claux.worker", json!({"cgroup_parent":fake_parent}))
        .unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &action, &hash, true, i64::MAX)
        .unwrap();
    store.claim_action(&agent, &action).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute("INSERT INTO events(agent_id,kind,data) VALUES(?1,'worker_cgroup_allocated',?2)",rusqlite::params![agent,json!({"action_id":action,"path":fake_group,"device":metadata.dev().to_string(),"inode":metadata.ino().to_string()}).to_string()]).unwrap();
    drop(conn);
    let mut store = Store::open(&db).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert!(store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "worker_cgroup_cleanup_failed"));
    assert_eq!(
        std::fs::read_to_string(fake_group.join("keep")).unwrap(),
        "safe"
    );
    assert!(store
        .reconcile(&agent, &action, "not_applied", "inspected")
        .is_err());
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
}
