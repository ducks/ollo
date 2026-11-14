use ollo::store::Store;
use serde_json::{json, Value};

fn request() -> Value {
    json!({"schema_version":1,"request_id":uuid::Uuid::new_v4().to_string(),"tool":"Write","input":{"content":"sensitive-value"},"cwd":"/tmp/workspace","read_only":false,"proposed_decision":"allow"})
}

#[test]
fn denied_child_is_durable_idempotent_and_does_not_change_parent_state() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("workspace");
    std::fs::create_dir(&ws).unwrap();
    let db = root.path().join("db");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("objective", &ws).unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    let parent = store.propose(&agent, "claux.worker", json!({})).unwrap();
    let req = request();
    let bytes = serde_json::to_vec(&req).unwrap();
    assert!(store.record_claux_denial(&agent, &parent, &bytes).is_err());
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &parent, &hash, true, i64::MAX)
        .unwrap();
    store.claim_action(&agent, &parent).unwrap();
    let binding = store.record_claux_denial(&agent, &parent, &bytes).unwrap();
    assert_eq!(
        binding,
        store.record_claux_denial(&agent, &parent, &bytes).unwrap()
    );
    let mut changed = req.clone();
    changed["input"]["content"] = json!("different");
    assert!(store
        .record_claux_denial(&agent, &parent, &serde_json::to_vec(&changed).unwrap())
        .is_err());
    assert_eq!(store.inspect(&agent).unwrap().state, "running");
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "started");
    let children = store.claux_children(&agent, &parent).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0]["decision"], "denied");
    assert!(!serde_json::to_string(&children)
        .unwrap()
        .contains("sensitive-value"));
    assert!(!store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|event| event.to_string().contains("sensitive-value")));
    drop(store);
    let mut reopened = Store::open(&db).unwrap();
    assert_eq!(
        reopened.inspect(&agent).unwrap().state,
        "needs_reconciliation"
    );
    assert_eq!(reopened.claux_children(&agent, &parent).unwrap(), children);
    assert!(reopened
        .record_claux_denial(&agent, &parent, &bytes)
        .is_err());
}

#[test]
fn wrong_parent_and_agent_cannot_create_children() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("workspace");
    let other_ws = root.path().join("other");
    std::fs::create_dir(&ws).unwrap();
    std::fs::create_dir(&other_ws).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("objective", &ws).unwrap();
    let other = store.create_agent("other", &other_ws).unwrap();
    store.grant(&agent, "not-claux").unwrap();
    let parent = store.propose(&agent, "not-claux", json!({})).unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &parent, &hash, true, i64::MAX)
        .unwrap();
    store.claim_action(&agent, &parent).unwrap();
    let bytes = serde_json::to_vec(&request()).unwrap();
    assert!(store.record_claux_denial(&agent, &parent, &bytes).is_err());
    assert!(store.record_claux_denial(&other, &parent, &bytes).is_err());
    assert!(store.claux_children(&agent, &parent).unwrap().is_empty());
}

#[test]
fn version_seven_database_migrates_without_losing_agents() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("workspace");
    std::fs::create_dir(&ws).unwrap();
    let db = root.path().join("db");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("preserved objective", &ws).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "DROP TABLE agent_pauses; DROP TABLE claux_child_requests; PRAGMA user_version=7;",
    )
    .unwrap();
    drop(conn);
    let store = Store::open(&db).unwrap();
    assert_eq!(
        store.inspect(&agent).unwrap().objective,
        "preserved objective"
    );
    assert!(store.claux_children(&agent, "none").unwrap().is_empty());
    drop(store);
    assert_eq!(
        rusqlite::Connection::open(&db)
            .unwrap()
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .unwrap(),
        10
    );
}

#[test]
fn supervisor_bridge_commits_before_reply_and_retries_only_the_same_request() {
    struct BrokenWriter;
    impl std::io::Write for BrokenWriter {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("broken pipe"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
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
    let req = request();
    let bytes = serde_json::to_vec(&req).unwrap();
    assert!(ollo::claux_gate::journal_denial(
        &mut store,
        &agent,
        &parent,
        bytes.as_slice(),
        BrokenWriter
    )
    .is_err());
    let client = ollo::store::ApprovalClient::open(&db).unwrap();
    assert_eq!(client.claux_children(&agent, &parent).unwrap().len(), 1);
    let inspected = std::process::Command::new(env!("CARGO_BIN_EXE_ollo"))
        .arg("--db")
        .arg(&db)
        .args(["approval", "claux-children", &agent, &parent])
        .output()
        .unwrap();
    assert!(
        inspected.status.success(),
        "{}",
        String::from_utf8_lossy(&inspected.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&inspected.stdout)
            .unwrap()
            .len(),
        1
    );
    let mut output = Vec::new();
    ollo::claux_gate::journal_denial(&mut store, &agent, &parent, bytes.as_slice(), &mut output)
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        json!({"request_id":req["request_id"],"decision":"deny"})
    );
    assert_eq!(client.claux_children(&agent, &parent).unwrap().len(), 1);
    let mut changed = req.clone();
    changed["input"] = json!({"content":"different"});
    output.clear();
    assert!(ollo::claux_gate::journal_denial(
        &mut store,
        &agent,
        &parent,
        serde_json::to_vec(&changed).unwrap().as_slice(),
        &mut output
    )
    .is_err());
    assert!(output.is_empty());
}

#[test]
fn version_eight_denials_survive_decision_schema_migration() {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    let db = root.path().join("db");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("fixture", &ws).unwrap();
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
    store
        .record_claux_denial(&agent, &parent, &serde_json::to_vec(&request()).unwrap())
        .unwrap();
    let before = store.claux_children(&agent, &parent).unwrap();
    drop(store);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("DROP TABLE agent_pauses; ALTER TABLE claux_child_requests RENAME TO newer; CREATE TABLE claux_child_requests(parent_action_id TEXT NOT NULL REFERENCES actions(id),request_id TEXT NOT NULL,agent_id TEXT NOT NULL REFERENCES agents(id),policy_revision INTEGER NOT NULL,tool TEXT NOT NULL,binding TEXT NOT NULL,decision TEXT NOT NULL CHECK(decision='denied'),created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,PRIMARY KEY(parent_action_id,request_id)); INSERT INTO claux_child_requests SELECT * FROM newer; DROP TABLE newer; PRAGMA user_version=8;").unwrap();
    drop(conn);
    let store = Store::open(&db).unwrap();
    assert_eq!(store.claux_children(&agent, &parent).unwrap(), before);
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
}

#[test]
fn both_version_nine_schemas_migrate_without_losing_data() {
    for worker_schema in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let ws = root.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        let db = root.path().join("db");
        let mut store = Store::open(&db).unwrap();
        let agent = store.create_agent("fixture", &ws).unwrap();
        let action = store.propose(&agent, "claux.worker", json!({})).unwrap();
        if !worker_schema {
            store.set_dispatch_paused(&agent, true).unwrap();
        }
        drop(store);
        let conn = rusqlite::Connection::open(&db).unwrap();
        if worker_schema {
            conn.execute_batch("DROP TABLE agent_pauses; PRAGMA user_version=9;")
                .unwrap();
        } else {
            conn.execute_batch("ALTER TABLE claux_child_requests RENAME TO newer; CREATE TABLE claux_child_requests(parent_action_id TEXT NOT NULL REFERENCES actions(id),request_id TEXT NOT NULL,agent_id TEXT NOT NULL REFERENCES agents(id),policy_revision INTEGER NOT NULL,tool TEXT NOT NULL,binding TEXT NOT NULL,decision TEXT NOT NULL CHECK(decision='denied'),created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,PRIMARY KEY(parent_action_id,request_id)); DROP TABLE newer; PRAGMA user_version=9;").unwrap();
        }
        let decision = if worker_schema { "allowed" } else { "denied" };
        conn.execute("INSERT INTO claux_child_requests(parent_action_id,request_id,agent_id,policy_revision,tool,binding,decision) VALUES(?1,'request',?2,1,'Read','binding',?3)", rusqlite::params![action, agent, decision]).unwrap();
        drop(conn);
        let store = Store::open(&db).unwrap();
        assert_eq!(
            store.inspect(&agent).unwrap().dispatch_paused,
            !worker_schema
        );
        drop(store);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let retained: String = conn
            .query_row(
                "SELECT decision FROM claux_child_requests WHERE request_id='request'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(retained, decision);
        let version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 10);
    }
}
