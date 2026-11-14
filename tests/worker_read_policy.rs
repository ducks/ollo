#![cfg(target_os = "linux")]
use ollo::{claux_gate, store::Store};
use serde_json::{json, Value};
use std::{fs::File, os::unix::fs::symlink};

fn request(path: &str) -> Value {
    json!({"schema_version":1,"request_id":uuid::Uuid::new_v4().to_string(),"tool":"Read","input":{"file_path":path},"cwd":"/workspace","read_only":true,"proposed_decision":"allow"})
}
fn decision(
    store: &mut Store,
    agent: &str,
    parent: &str,
    workspace: &File,
    req: &Value,
) -> anyhow::Result<Value> {
    let bytes = serde_json::to_vec(req)?;
    let mut out = Vec::new();
    claux_gate::journal_decision(
        store,
        agent,
        parent,
        Some(workspace),
        bytes.as_slice(),
        &mut out,
    )?;
    Ok(serde_json::from_slice(&out)?)
}
fn fixture(allow: bool, grant: bool) -> (tempfile::TempDir, Store, String, String, File) {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    std::fs::write(ws.join("good.txt"), "hello").unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("fixture", &ws).unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    if grant {
        store.grant(&agent, "workspace.read").unwrap();
    }
    let parent = store
        .propose(
            &agent,
            "claux.worker",
            json!({"allow_workspace_read":allow}),
        )
        .unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &parent, &hash, true, i64::MAX)
        .unwrap();
    store.claim_action(&agent, &parent).unwrap();
    let handle = File::open(ws).unwrap();
    (root, store, agent, parent, handle)
}
#[test]
fn read_requires_both_explicit_scope_and_separate_grant() {
    for (allow, grant, expected) in [
        (false, false, "deny"),
        (false, true, "deny"),
        (true, false, "deny"),
        (true, true, "allow"),
    ] {
        let (_root, mut store, agent, parent, handle) = fixture(allow, grant);
        let req = request("/workspace/good.txt");
        assert_eq!(
            decision(&mut store, &agent, &parent, &handle, &req).unwrap()["decision"],
            expected
        );
        if expected == "allow" {
            assert!(decision(&mut store, &agent, &parent, &handle, &req).is_err());
        }
    }
}
#[test]
fn read_policy_rejects_escapes_special_paths_and_permission_changes() {
    let (root, mut store, agent, parent, handle) = fixture(true, true);
    let ws = root.path().join("ws");
    let wrong_workspace = File::open(root.path()).unwrap();
    assert_eq!(
        decision(
            &mut store,
            &agent,
            &parent,
            &wrong_workspace,
            &request("ws/good.txt")
        )
        .unwrap()["decision"],
        "deny"
    );
    std::fs::write(root.path().join("outside"), "outside").unwrap();
    symlink(root.path().join("outside"), ws.join("link")).unwrap();
    std::fs::create_dir(ws.join("real")).unwrap();
    std::fs::write(ws.join("real/file"), "inner").unwrap();
    symlink("real", ws.join("linked-dir")).unwrap();
    std::fs::write(ws.join("large"), vec![b'a'; 8193]).unwrap();
    std::fs::hard_link(ws.join("good.txt"), ws.join("hard")).unwrap();
    for path in [
        "../outside",
        "/etc/passwd",
        "/workspace/../outside",
        "/workspace/link",
        "/workspace/linked-dir/file",
        "/workspace/large",
        "/workspace/hard",
        "/workspace/real",
    ] {
        assert_eq!(
            decision(&mut store, &agent, &parent, &handle, &request(path)).unwrap()["decision"],
            "deny",
            "{path}"
        );
    }
    std::fs::remove_file(ws.join("hard")).unwrap();
    for (field, value) in [
        ("read_only", json!(false)),
        ("cwd", json!("/tmp")),
        ("proposed_decision", json!("deny")),
        ("tool", json!("Write")),
    ] {
        let mut req = request("good.txt");
        req[field] = value;
        assert_eq!(
            decision(&mut store, &agent, &parent, &handle, &req).unwrap()["decision"],
            "deny",
            "{field}"
        );
    }
    let mut req = request("good.txt");
    req["input"]["limit"] = json!(2001);
    assert_eq!(
        decision(&mut store, &agent, &parent, &handle, &req).unwrap()["decision"],
        "deny"
    );
    assert_eq!(
        decision(&mut store, &agent, &parent, &handle, &request("real/file")).unwrap()["decision"],
        "allow"
    );
    let records = store.claux_children(&agent, &parent).unwrap();
    assert!(records.iter().any(|r| r["decision"] == "allowed"));
    assert!(!serde_json::to_string(&records).unwrap().contains("outside"));
}
