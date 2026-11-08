use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn request() -> Value {
    json!({"schema_version": 1, "request_id": uuid::Uuid::new_v4().to_string(), "tool": "Write", "input": {"content": "sensitive-value"}, "cwd": "/tmp/workspace", "read_only": false, "proposed_decision": "allow"})
}

#[test]
fn valid_requests_always_deny_and_do_not_disclose_input() {
    for decision in ["allow", "ask", "deny"] {
        let mut req = request();
        req["proposed_decision"] = json!(decision);
        let mut response = Vec::new();
        ollo::claux_gate::deny(serde_json::to_vec(&req).unwrap().as_slice(), &mut response)
            .unwrap();
        let reply: Value = serde_json::from_slice(&response).unwrap();
        assert_eq!(
            reply,
            json!({"request_id": req["request_id"], "decision": "deny"})
        );
        assert!(!String::from_utf8(response)
            .unwrap()
            .contains("sensitive-value"));
    }
}

#[test]
fn malformed_requests_fail_closed() {
    let mut cases = Vec::new();
    for (field, value) in [
        ("schema_version", json!(2)),
        ("request_id", json!("00000000-0000-0000-0000-000000000000")),
        ("tool", json!("../bad")),
        ("input", json!([])),
        ("cwd", json!("/tmp/../etc")),
        ("cwd", json!("relative")),
        ("proposed_decision", json!("maybe")),
        ("unexpected", json!(true)),
    ] {
        let mut req = request();
        req[field] = value;
        cases.push(serde_json::to_vec(&req).unwrap());
    }
    cases.push(b"not json".to_vec());
    cases.push(vec![b' '; 1024 * 1024 + 1]);
    for input in cases {
        let mut output = Vec::new();
        assert!(ollo::claux_gate::deny(input.as_slice(), &mut output).is_err());
        assert!(output.is_empty());
    }
}

#[test]
fn executable_fails_closed_without_printing_sensitive_request() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ollo-claux-gate"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"sensitive-value invalid request")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn request_binding_covers_parent_policy_and_exact_request() {
    fn binding(req: &Value, agent: &str, parent: &str, revision: i64) -> String {
        let parsed = ollo::claux_gate::parse(&serde_json::to_vec(req).unwrap()).unwrap();
        ollo::claux_gate::request_binding(&parsed, agent, parent, revision).unwrap()
    }
    let agent = uuid::Uuid::new_v4().to_string();
    let parent = uuid::Uuid::new_v4().to_string();
    let original = request();
    let base = binding(&original, &agent, &parent, 1);
    assert_eq!(base, binding(&original, &agent, &parent, 1));
    assert_ne!(
        base,
        binding(&original, &uuid::Uuid::new_v4().to_string(), &parent, 1)
    );
    assert_ne!(
        base,
        binding(&original, &agent, &uuid::Uuid::new_v4().to_string(), 1)
    );
    assert_ne!(base, binding(&original, &agent, &parent, 2));
    for (field, value) in [
        ("request_id", json!(uuid::Uuid::new_v4().to_string())),
        ("tool", json!("Edit")),
        ("input", json!({"content": "changed"})),
        ("cwd", json!("/tmp/elsewhere")),
        ("read_only", json!(true)),
        ("proposed_decision", json!("ask")),
    ] {
        let mut modified = original.clone();
        modified[field] = value;
        assert_ne!(base, binding(&modified, &agent, &parent, 1), "{field}");
    }
    let parsed = ollo::claux_gate::parse(&serde_json::to_vec(&original).unwrap()).unwrap();
    assert!(ollo::claux_gate::request_binding(&parsed, "bad", &parent, 1).is_err());
    assert!(ollo::claux_gate::request_binding(&parsed, &agent, &parent, 0).is_err());
}
