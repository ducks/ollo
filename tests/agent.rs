use ollo::{
    agent::tool_schemas,
    provider::{ModelReply, ProviderConfig, ToolCall},
    store::Store,
    workspace::READ_TOOL,
};
use serde_json::json;
use std::fs;
fn setup() -> (tempfile::TempDir, Store, String) {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    fs::create_dir(&work).unwrap();
    fs::write(work.join("notes"), "evidence").unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("inspect", &work).unwrap();
    store
        .configure_provider(
            &agent,
            &ProviderConfig {
                endpoint: "http://127.0.0.1:1234/v1".into(),
                model: "mock".into(),
                credential_env: None,
                max_output_tokens: 100,
                timeout_seconds: 1,
            },
            10,
        )
        .unwrap();
    (root, store, agent)
}
fn read_reply() -> ModelReply {
    ModelReply {
        model: Some("mock".into()),
        content: None,
        tool_calls: vec![ToolCall {
            id: "tool-1".into(),
            name: "workspace_read".into(),
            arguments: json!({"path":"notes"}),
        }],
        finish_reason: Some("tool_calls".into()),
        usage: Some(json!({"total_tokens":10})),
    }
}
#[test]
fn model_tool_decision_is_atomic_and_resumes_with_real_tool_result() {
    let (root, mut store, agent) = setup();
    store.grant(&agent, READ_TOOL).unwrap();
    assert_eq!(tool_schemas(&store.granted_tools(&agent).unwrap()).len(), 1);
    let messages = store.agent_context(&agent).unwrap();
    let (call, _) = store.begin_agent_call(&agent, &messages).unwrap();
    let action = store
        .finish_agent_decision(&agent, &call, &read_reply())
        .unwrap()
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_approval");
    assert!(store.agent_context(&agent).is_err());
    drop(store);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &action, &hash, true, i64::MAX)
        .unwrap();
    store.execute_workspace_read(&agent, &action).unwrap();
    let context = store.agent_context(&agent).unwrap();
    assert_eq!(context[2]["role"], "assistant");
    assert_eq!(context[3]["role"], "tool");
    assert!(context[3]["content"].as_str().unwrap().contains("evidence"));
    let (call, _) = store.begin_agent_call(&agent, &context).unwrap();
    let final_reply = ModelReply {
        model: Some("mock".into()),
        content: Some("done".into()),
        tool_calls: vec![],
        finish_reason: Some("stop".into()),
        usage: None,
    };
    assert!(store
        .finish_agent_decision(&agent, &call, &final_reply)
        .unwrap()
        .is_none());
    assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_review");
}

#[test]
fn human_completion_is_bound_to_exact_final_call_and_audited() {
    let (root, mut store, agent) = setup();
    let (call, _) = store
        .begin_agent_call(&agent, &store.agent_context(&agent).unwrap())
        .unwrap();
    let reply = ModelReply {
        model: None,
        content: Some("done".into()),
        tool_calls: vec![],
        finish_reason: Some("stop".into()),
        usage: None,
    };
    store.finish_agent_decision(&agent, &call, &reply).unwrap();
    let mut client = ollo::store::ApprovalClient::open(&root.path().join("db")).unwrap();
    assert!(client
        .accept_completion(&agent, "wrong-call", "checked")
        .is_err());
    assert!(client.accept_completion(&agent, &call, " ").is_err());
    assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_review");
    client
        .accept_completion(&agent, &call, "checked the artifact")
        .unwrap();
    assert!(client.accept_completion(&agent, &call, "again").is_err());
    assert_eq!(store.inspect(&agent).unwrap().state, "completed");
    assert_eq!(
        store
            .events(&agent)
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "completion_accepted")
            .count(),
        1
    );
    drop(client);
    drop(store);
    assert_eq!(
        Store::open(&root.path().join("db"))
            .unwrap()
            .inspect(&agent)
            .unwrap()
            .state,
        "completed"
    );
}

#[test]
fn rejected_truncated_and_empty_responses_cannot_be_accepted() {
    for (content, reason) in [(Some("incomplete"), "length"), (None, "stop")] {
        let (_root, mut store, agent) = setup();
        let (call, _) = store
            .begin_agent_call(&agent, &store.agent_context(&agent).unwrap())
            .unwrap();
        let reply = ModelReply {
            model: None,
            content: content.map(str::to_owned),
            tool_calls: vec![],
            finish_reason: Some(reason.into()),
            usage: None,
        };
        store.finish_agent_decision(&agent, &call, &reply).unwrap();
        assert!(store.accept_completion(&agent, &call, "checked").is_err());
        assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_review");
        assert!(store
            .events(&agent)
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "model_decision_rejected"));
    }
    let (_root, mut store, agent) = setup();
    let (call, _) = store
        .begin_agent_call(&agent, &store.agent_context(&agent).unwrap())
        .unwrap();
    store
        .finish_agent_decision(&agent, &call, &read_reply())
        .unwrap();
    assert!(store.accept_completion(&agent, &call, "checked").is_err());
}
#[test]
fn model_cannot_invent_a_grant_or_escape_workspace() {
    let (_root, mut store, agent) = setup();
    let messages = store.agent_context(&agent).unwrap();
    let (call, _) = store.begin_agent_call(&agent, &messages).unwrap();
    assert!(store
        .finish_agent_decision(&agent, &call, &read_reply())
        .unwrap()
        .is_none());
    assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_review");
    assert!(store.actions(&agent).unwrap().is_empty());
    let (_root, mut store, agent) = setup();
    store.grant(&agent, READ_TOOL).unwrap();
    let messages = store.agent_context(&agent).unwrap();
    let (call, _) = store.begin_agent_call(&agent, &messages).unwrap();
    let mut reply = read_reply();
    reply.tool_calls[0].arguments = json!({"path":"../secret"});
    assert!(store
        .finish_agent_decision(&agent, &call, &reply)
        .unwrap()
        .is_none());
    assert!(store.actions(&agent).unwrap().is_empty());
}

#[test]
fn truncated_or_multiple_tool_calls_are_rejected_without_actions() {
    let (_root, mut store, agent) = setup();
    store.grant(&agent, READ_TOOL).unwrap();
    let messages = store.agent_context(&agent).unwrap();
    let (call, _) = store.begin_agent_call(&agent, &messages).unwrap();
    let mut reply = read_reply();
    reply.finish_reason = Some("length".into());
    assert!(store
        .finish_agent_decision(&agent, &call, &reply)
        .unwrap()
        .is_none());
    assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_review");
    assert!(store.actions(&agent).unwrap().is_empty());
    let (_root, mut store, agent) = setup();
    store.grant(&agent, READ_TOOL).unwrap();
    let messages = store.agent_context(&agent).unwrap();
    let (call, _) = store.begin_agent_call(&agent, &messages).unwrap();
    let mut reply = read_reply();
    reply.tool_calls.push(ToolCall {
        id: "other".into(),
        name: "workspace_read".into(),
        arguments: json!({"path":"notes"}),
    });
    assert!(store
        .finish_agent_decision(&agent, &call, &reply)
        .unwrap()
        .is_none());
    assert!(store.actions(&agent).unwrap().is_empty());
}
