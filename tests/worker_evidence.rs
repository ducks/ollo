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

#[test]
fn review_exposes_proposal_and_scoped_evidence_without_promoting_it() {
    use ollo::store::ApprovalClient;
    let (root, mut store, agent, action) = setup();
    let check = store
        .check_worker_patch(&agent, &action, "tests/example.rs")
        .unwrap();
    assert_eq!(check["status"], "failed");
    let report_bytes = serde_json::to_vec(&report(&action)).unwrap();
    store
        .record_worker_evidence(&agent, &action, &report_bytes)
        .unwrap();
    let client = ApprovalClient::open(&root.path().join("db")).unwrap();
    let review = client.worker_review(&agent, &action).unwrap();
    assert_eq!(
        review["proposal"]["content"],
        "proposal containing private data"
    );
    assert_eq!(review["proposal"]["untrusted"], true);
    assert_eq!(review["worker_verified"], false);
    assert_eq!(review["review_required"], true);
    assert_eq!(review["checks"].as_array().unwrap().len(), 2);
    assert_eq!(review["checks"][0]["data"]["status"], "failed");
    assert_eq!(review["checks"][1]["data"]["source"], "operator_submitted");
    assert!(!review.to_string().contains("not persisted"));
    let other_dir = root.path().join("review-other");
    std::fs::create_dir(&other_dir).unwrap();
    let other = store.create_agent("other", &other_dir).unwrap();
    assert!(client.worker_review(&other, &action).is_err());
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ollo"))
        .args([
            "--db",
            root.path().join("db").to_str().unwrap(),
            "observe",
            "worker-review",
            &agent,
            &action,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli_review: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli_review, review);
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "succeeded");
}

#[test]
fn review_marks_bounded_evidence_as_truncated() {
    let (_root, mut store, agent, action) = setup();
    for n in 0..33 {
        store
            .check_worker_patch(&agent, &action, &format!("tests/{n}.rs"))
            .unwrap();
    }
    let review = store.worker_review(&agent, &action).unwrap();
    assert_eq!(review["checks"].as_array().unwrap().len(), 32);
    assert_eq!(review["checks_truncated"], true);
}

#[test]
fn review_rejects_pending_or_non_worker_actions() {
    let (_root, mut store, agent, _worker) = setup();
    let pending = store.propose(&agent, "claux.worker", json!({})).unwrap();
    assert!(store.worker_review(&agent, &pending).is_err());
    store.abandon(&agent, &pending).unwrap();
    store.grant(&agent, "other.tool").unwrap();
    let other = store.propose(&agent, "other.tool", json!({})).unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == other)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&agent, &other, &hash, true, i64::MAX).unwrap();
    store.claim_action(&agent, &other).unwrap();
    store
        .finish_action(
            &agent,
            &other,
            true,
            &json!({"exit_code":0,"verified":false,"output":json!({"result":"fake"}).to_string()})
                .to_string(),
        )
        .unwrap();
    assert!(store.worker_review(&agent, &other).is_err());
}
