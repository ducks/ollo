use ollo::{provider::ProviderConfig, provider_bridge, store::Store};
use serde_json::json;

fn fixture(tool: &str, max_calls: u32) -> (tempfile::TempDir, Store, String, String) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store
        .configure_provider(
            &agent,
            &ProviderConfig {
                endpoint: "http://127.0.0.1:1234/v1/chat/completions".into(),
                model: "fixture".into(),
                credential_env: None,
                max_output_tokens: 1024,
                timeout_seconds: 10,
            },
            max_calls,
        )
        .unwrap();
    store.grant(&agent, tool).unwrap();
    let parent = store.propose(&agent, tool, json!({})).unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &parent, &hash, true, i64::MAX)
        .unwrap();
    store.claim_action(&agent, &parent).unwrap();
    (root, store, agent, parent)
}
fn request() -> Vec<u8> {
    serde_json::to_vec(&json!({"model":"fixture","messages":[{"role":"user","content":"private"}],"max_tokens":128,"stream":true})).unwrap()
}
#[test]
fn worker_identity_and_budget_are_bound_to_the_parent() {
    for tool in ["claux.worker", "another.worker"] {
        let (_root, mut store, agent, parent) = fixture(tool, 1);
        assert!(provider_bridge::reserve(
            &mut store,
            &agent,
            &parent,
            "wrong.worker",
            "POST",
            "/v1/chat/completions",
            &request()
        )
        .is_err());
        let (call, _, _) = provider_bridge::reserve(
            &mut store,
            &agent,
            &parent,
            tool,
            "POST",
            "/v1/chat/completions",
            &request(),
        )
        .unwrap();
        assert!(provider_bridge::reserve(
            &mut store,
            &agent,
            &parent,
            tool,
            "POST",
            "/v1/chat/completions",
            &request()
        )
        .is_err());
        assert!(provider_bridge::finish(
            &mut store,
            &agent,
            &parent,
            &call,
            true,
            42,
            Some(json!({"secret":"not-usage"}))
        )
        .is_err());
        provider_bridge::finish(&mut store, &agent, &parent, &call, true, 42, None).unwrap();
        assert_eq!(store.inspect(&agent).unwrap().state, "running");
        let calls = store.model_calls(&agent).unwrap();
        assert_eq!(calls[0]["kind"], "worker");
        assert_eq!(calls[0]["request"]["worker_tool"], tool);
        assert!(!calls[0]["request"].to_string().contains("private"));
        assert!(provider_bridge::reserve(
            &mut store,
            &agent,
            &parent,
            tool,
            "POST",
            "/v1/chat/completions",
            &request()
        )
        .is_err());
        let event = store
            .events(&agent)
            .unwrap()
            .into_iter()
            .find(|x| x["kind"] == "worker_model_started")
            .unwrap();
        assert_eq!(event["data"]["worker_tool"], tool);
    }
}
#[test]
fn failed_or_interrupted_worker_call_requires_reconciliation() {
    let (root, mut store, agent, parent) = fixture("claux.worker", 2);
    let (call, _, _) = provider_bridge::reserve(
        &mut store,
        &agent,
        &parent,
        "claux.worker",
        "POST",
        "/v1/chat/completions",
        &request(),
    )
    .unwrap();
    provider_bridge::finish(&mut store, &agent, &parent, &call, false, 0, None).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store.actions(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
    assert_eq!(
        store.model_calls(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
    drop(store);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    store
        .reconcile_model_call(&agent, &call, "usage unknown")
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    store
        .reconcile(&agent, &parent, "not_applied", "workspace inspected")
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "ready");
}

#[test]
fn reconciling_parent_first_does_not_hide_unknown_model_call() {
    let (_root, mut store, agent, parent) = fixture("another.worker", 2);
    let (call, _, _) = provider_bridge::reserve(
        &mut store,
        &agent,
        &parent,
        "another.worker",
        "POST",
        "/v1/chat/completions",
        &request(),
    )
    .unwrap();
    provider_bridge::finish(&mut store, &agent, &parent, &call, false, 0, None).unwrap();
    store
        .reconcile(&agent, &parent, "not_applied", "workspace inspected")
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    store
        .reconcile_model_call(&agent, &call, "usage unknown")
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "ready");
}

#[test]
fn restart_preserves_both_uncertain_records() {
    let (root, mut store, agent, parent) = fixture("claux.worker", 1);
    let (call, _, _) = provider_bridge::reserve(
        &mut store,
        &agent,
        &parent,
        "claux.worker",
        "POST",
        "/v1/chat/completions",
        &request(),
    )
    .unwrap();
    drop(store);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(
        store.actions(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
    assert_eq!(
        store.model_calls(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
    store
        .reconcile_model_call(&agent, &call, "unknown usage")
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    store
        .reconcile(&agent, &parent, "not_applied", "workspace inspected")
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "ready");
    assert!(provider_bridge::reserve(
        &mut store,
        &agent,
        &parent,
        "claux.worker",
        "POST",
        "/v1/chat/completions",
        &request()
    )
    .is_err());
}
