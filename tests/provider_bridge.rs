use ollo::{provider::ProviderConfig, provider_bridge::validate_request};
use serde_json::{json, Value};

fn config() -> ProviderConfig {
    ProviderConfig {
        endpoint: "https://example.invalid/v1/chat/completions".into(),
        model: "fixture".into(),
        credential_env: Some("KEY".into()),
        max_output_tokens: 1024,
        timeout_seconds: 10,
    }
}
fn request() -> Value {
    json!({"model":"fixture","messages":[{"role":"user","content":"hello"}],"max_tokens":256,"stream":true,"stream_options":{"include_usage":true}})
}
fn validate(value: &Value) -> bool {
    validate_request(
        &config(),
        "POST",
        "/v1/chat/completions",
        &serde_json::to_vec(value).unwrap(),
    )
    .is_ok()
}

#[test]
fn accepts_bounded_streaming_chat_with_function_tools() {
    let mut v = request();
    v["tools"] =
        json!([{"type":"function","function":{"name":"Read","parameters":{"type":"object"}}}]);
    v["parallel_tool_calls"] = json!(false);
    assert!(validate(&v));
    v["messages"] = json!([
        {"role":"user","content":"hello"},
        {"role":"assistant","tool_calls":[{"id":"call1","type":"function","function":{"name":"Read","arguments":"{}"}}]},
        {"role":"tool","tool_call_id":"call1","content":"denied"}
    ]);
    assert!(validate(&v));
    v["messages"][1]["tool_calls"][0]["type"] = json!("web_search");
    assert!(!validate(&v));
}

#[test]
fn rejects_route_model_budget_and_capability_changes() {
    let v = request();
    let body = serde_json::to_vec(&v).unwrap();
    assert!(validate_request(&config(), "GET", "/v1/chat/completions", &body).is_err());
    assert!(validate_request(&config(), "POST", "/v1/chat/completions?redirect=x", &body).is_err());
    for (key, value) in [
        ("model", json!("other")),
        ("max_tokens", json!(1025)),
        ("max_tokens", json!(0)),
        ("stream", json!(false)),
        ("parallel_tool_calls", json!(true)),
        ("tools", json!([{"type":"web_search"}])),
        ("stream_options", json!({"include_usage":false})),
        ("extra_body", json!({"provider":"other"})),
    ] {
        let mut modified = v.clone();
        modified[key] = value;
        assert!(!validate(&modified), "{key}");
    }
    let mut v = request();
    v["messages"][0]["content"] =
        json!([{"type":"image_url","image_url":{"url":"https://example.invalid"}}]);
    assert!(!validate(&v));
    let mut v = request();
    v["messages"][0]["role"] = json!("developer");
    assert!(!validate(&v));
    assert!(validate_request(
        &config(),
        "POST",
        "/v1/chat/completions",
        &vec![b' '; 512 * 1024 + 1]
    )
    .is_err());
}
