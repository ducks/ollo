use ollo::store::Store;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn setup() -> (tempfile::TempDir, Store, String, String) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    let action = store.propose(&agent, "claux.worker", json!({})).unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &action, &hash, true, i64::MAX)
        .unwrap();
    store.claim_action(&agent, &action).unwrap();
    let output = json!({"result":"proposal containing private data"}).to_string();
    store
        .finish_action(
            &agent,
            &action,
            true,
            &json!({"exit_code":0,"verified":false,"output":output}).to_string(),
        )
        .unwrap();
    (root, store, agent, action)
}
fn report(action: &str) -> Value {
    json!({"action_id":action,"status":"passed","verifier":"isolated-test.v1",
        "proposal_sha256":format!("{:x}", Sha256::digest(b"proposal containing private data")),
        "patch_sha256":"a".repeat(64),"private":"not persisted"})
}
#[test]
fn records_only_operator_assertion_and_hashes_and_deduplicates() {
    let (root, mut store, agent, action) = setup();
    let bytes = serde_json::to_vec(&report(&action)).unwrap();
    assert!(store
        .record_worker_evidence(&agent, &action, &bytes)
        .unwrap());
    assert!(!store
        .record_worker_evidence(&agent, &action, &bytes)
        .unwrap());
    let events = store.events(&agent).unwrap();
    let items: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "worker_evidence_submitted")
        .collect();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["data"]["source"], "operator_submitted");
    assert_eq!(items[0]["data"]["status"], "passed");
    assert!(!items[0].to_string().contains("private"));
    let outcome: Value = serde_json::from_str(
        store.actions(&agent).unwrap()[0]["outcome"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(outcome["verified"], false);
    drop(store);
    let store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(
        store
            .events(&agent)
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "worker_evidence_submitted")
            .count(),
        1
    );
}
#[test]
fn rejects_mismatch_wrong_agent_malformed_and_nonterminal_actions() {
    let (root, mut store, agent, action) = setup();
    let workspace = root.path().join("other");
    std::fs::create_dir(&workspace).unwrap();
    let other = store.create_agent("other", &workspace).unwrap();
    let good = report(&action);
    assert!(store
        .record_worker_evidence(&other, &action, &serde_json::to_vec(&good).unwrap())
        .is_err());
    for (key, value) in [
        ("action_id", json!("wrong")),
        ("proposal_sha256", json!("0".repeat(64))),
        ("patch_sha256", json!("BAD")),
        ("status", json!("successful")),
        ("verifier", json!("secret field")),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        assert!(store
            .record_worker_evidence(&agent, &action, &serde_json::to_vec(&bad).unwrap())
            .is_err());
    }
    assert!(store
        .record_worker_evidence(&agent, &action, b"not json")
        .is_err());
    let pending = store.propose(&agent, "claux.worker", json!({})).unwrap();
    assert!(store
        .record_worker_evidence(
            &agent,
            &pending,
            &serde_json::to_vec(&report(&pending)).unwrap()
        )
        .is_err());
    assert!(!store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "worker_evidence_submitted"));
}

#[test]
fn failed_and_inconclusive_reports_stay_distinct_from_success() {
    let (_root, mut store, agent, action) = setup();
    for status in ["failed", "inconclusive"] {
        let mut evidence = report(&action);
        evidence["status"] = json!(status);
        assert!(store
            .record_worker_evidence(&agent, &action, &serde_json::to_vec(&evidence).unwrap())
            .unwrap());
    }
    let entries: Vec<_> = store
        .events(&agent)
        .unwrap()
        .into_iter()
        .filter(|event| event["kind"] == "worker_evidence_submitted")
        .collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["data"]["status"], "failed");
    assert_eq!(entries[1]["data"]["status"], "inconclusive");
}
