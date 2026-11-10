#![cfg(target_os = "linux")]
use ollo::store::Store;
use serde_json::json;

fn fixture(exists: bool) -> (tempfile::TempDir, String, String, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    let parent = root.path().join("delegation");
    std::fs::create_dir(&parent).unwrap();
    let group = parent.join(format!("ollo-worker-{}", uuid::Uuid::new_v4()));
    if exists {
        std::fs::create_dir(&group).unwrap();
        std::fs::write(group.join("keep"), "safe").unwrap();
    }
    let db = root.path().join("db");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("fixture", &ws).unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    let action = store
        .propose(&agent, "claux.worker", json!({"cgroup_parent":parent}))
        .unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &action, &hash, true, i64::MAX)
        .unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute(
        "INSERT INTO events(agent_id,kind,data) VALUES(?1,'worker_cgroup_planned',?2)",
        rusqlite::params![agent, json!({"action_id":action,"path":group}).to_string()],
    )
    .unwrap();
    drop(conn);
    (root, agent, action, group)
}

#[test]
fn absent_planned_group_is_resolved_without_consuming_approval() {
    let (root, agent, _action, _group) = fixture(false);
    let store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "action_ready");
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    assert!(store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "worker_cgroup_plan_resolved"));
}

#[test]
fn unverified_planned_group_is_preserved_and_blocks_execution() {
    let (root, agent, action, group) = fixture(true);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store.actions(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
    assert!(store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "worker_cgroup_plan_unverified"));
    assert!(store
        .reconcile(&agent, &action, "not_applied", "inspected")
        .is_err());
    assert_eq!(std::fs::read_to_string(group.join("keep")).unwrap(), "safe");
    std::fs::remove_dir_all(&group).unwrap();
    store
        .reconcile(
            &agent,
            &action,
            "not_applied",
            "inspected and removed fixture",
        )
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "ready");
}

#[test]
fn allocation_must_match_its_recorded_plan() {
    use std::os::unix::fs::MetadataExt;
    let (root, agent, action, planned) = fixture(true);
    let other = planned
        .parent()
        .unwrap()
        .join(format!("ollo-worker-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("keep"), "safe").unwrap();
    let metadata = std::fs::metadata(&other).unwrap();
    let db = root.path().join("db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let seq: i64 = conn
        .query_row(
            "SELECT seq FROM events WHERE agent_id=?1 AND kind='worker_cgroup_planned'",
            [&agent],
            |r| r.get(0),
        )
        .unwrap();
    conn.execute("UPDATE actions SET status='started' WHERE id=?1", [&action])
        .unwrap();
    conn.execute("UPDATE agents SET state='running' WHERE id=?1", [&agent])
        .unwrap();
    conn.execute("INSERT INTO events(agent_id,kind,data) VALUES(?1,'worker_cgroup_allocated',?2)",rusqlite::params![agent,json!({"action_id":action,"path":other,"plan_seq":seq,"device":metadata.dev().to_string(),"inode":metadata.ino().to_string()}).to_string()]).unwrap();
    drop(conn);
    let mut store = Store::open(&db).unwrap();
    assert_eq!(std::fs::read_to_string(other.join("keep")).unwrap(), "safe");
    assert!(store.events(&agent).unwrap().iter().any(|e| e["kind"]
        == "worker_cgroup_cleanup_failed"
        && e["data"]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("does not match")));
    assert!(store
        .reconcile(&agent, &action, "not_applied", "inspected")
        .is_err());
}
