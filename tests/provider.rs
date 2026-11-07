use ollo::provider::{parse_response, ProviderConfig};
use ollo::store::Store;
use serde_json::json;
use std::fs;

fn config() -> ProviderConfig {
    ProviderConfig {
        endpoint: "http://127.0.0.1:1234/v1/chat/completions".into(),
        model: "fixture/model".into(),
        credential_env: None,
        max_output_tokens: 100,
        timeout_seconds: 1,
    }
}

#[test]
fn validates_provider_config_and_tool_calls() {
    assert!(config().validate().is_ok());
    let mut invalid = config();
    invalid.endpoint = "http://example.com/v1".into();
    assert!(invalid.validate().is_err());
    invalid.endpoint = "https://user:secret@example.com/v1".into();
    assert!(invalid.validate().is_err());
    let reply=parse_response(&json!({"model":"backend/model","choices":[{"message":{"content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"read","arguments":"{\"path\":\"a\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":3}})).unwrap();
    assert_eq!(reply.model.as_deref(), Some("backend/model"));
    assert_eq!(reply.tool_calls[0].arguments["path"], "a");
    assert!(parse_response(&json!({"choices":[{"message":{"tool_calls":[{"id":"x","type":"function","function":{"name":"bad","arguments":"[]"}}]}}]})).is_err());
}

#[test]
fn interrupted_model_call_is_not_silently_retried_and_uses_budget() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    fs::create_dir(&work).unwrap();
    let db = root.path().join("state");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("research", &work).unwrap();
    store.configure_provider(&agent, &config(), 1).unwrap();
    let (call, _) = store
        .begin_model_call(&agent, &[json!({"role":"user","content":"go"})])
        .unwrap();
    drop(store);
    let mut store = Store::open(&db).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store.model_calls(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
    assert!(store
        .begin_model_call(&agent, &[json!({"role":"user","content":"again"})])
        .is_err());
    store
        .reconcile_model_call(&agent, &call, "response unknown; counted toward budget")
        .unwrap();
    assert!(store
        .begin_model_call(&agent, &[json!({"role":"user","content":"again"})])
        .is_err());
}

#[test]
fn complete_model_response_and_usage_are_durable() {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    fs::create_dir(&work).unwrap();
    let db = root.path().join("state");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("research", &work).unwrap();
    store.configure_provider(&agent, &config(), 2).unwrap();
    let (call, _) = store
        .begin_model_call(&agent, &[json!({"role":"user","content":"go"})])
        .unwrap();
    let reply=parse_response(&json!({"model":"actual/model","choices":[{"message":{"content":"hello"},"finish_reason":"stop"}],"usage":{"total_tokens":5}})).unwrap();
    store.finish_model_call(&agent, &call, &reply).unwrap();
    drop(store);
    let store = Store::open(&db).unwrap();
    let calls = store.model_calls(&agent).unwrap();
    assert_eq!(calls[0]["response"]["content"], "hello");
    assert_eq!(calls[0]["response"]["usage"]["total_tokens"], 5);
}
