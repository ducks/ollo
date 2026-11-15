use ollo::{patch_check, store::Store};
use serde_json::{json, Value};

fn setup(proposal: &str) -> (tempfile::TempDir, Store, String, String) {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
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
    let output = json!({"result":proposal}).to_string();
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
const PATCH: &str =
    "--- /dev/null\n+++ b/tests/new.rs\n@@ -0,0 +1,2 @@\n+#[test]\n+fn example() {}\n";
#[test]
fn checks_exactly_one_new_file_without_executing_code() {
    assert_eq!(patch_check::inspect(PATCH, "tests/new.rs"), Ok(2));
    assert_eq!(
        patch_check::inspect(&format!("```diff\n{PATCH}```"), "tests/new.rs"),
        Ok(2)
    );
    for bad in [
        PATCH.replace("+1,2", "+1,3"),
        PATCH.replace("tests/new.rs", "../escape"),
        format!("{PATCH}{PATCH}"),
        PATCH.replace('\n', "\r\n"),
        "x".repeat(8193),
        PATCH.replace("--- /dev/null", "--- a/tests/new.rs"),
    ] {
        assert!(patch_check::inspect(&bad, "tests/new.rs").is_err());
    }
    for bad in ["../escape", "/absolute", "tests//new.rs", "tests/../x"] {
        assert!(patch_check::validate_target(bad).is_err());
    }
}
#[test]
fn structural_result_is_durable_and_does_not_verify_worker() {
    let (root, mut store, agent, action) = setup(PATCH);
    let result = store
        .check_worker_patch(&agent, &action, "tests/new.rs")
        .unwrap();
    assert_eq!(result["status"], "passed");
    assert_eq!(result["source"], "runtime");
    assert_eq!(result["code_executed"], false);
    assert_eq!(result["added_lines"], 2);
    assert_eq!(
        store
            .check_worker_patch(&agent, &action, "tests/new.rs")
            .unwrap(),
        result
    );
    let bad = store
        .check_worker_patch(&agent, &action, "tests/wrong.rs")
        .unwrap();
    assert_eq!(bad["status"], "failed");
    let outcome: Value = serde_json::from_str(
        store.actions(&agent).unwrap()[0]["outcome"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(outcome["verified"], false);
    drop(store);
    let store = Store::open(&root.path().join("db")).unwrap();
    let events = store.events(&agent).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "worker_patch_checked")
            .count(),
        2
    );
}
#[test]
fn cli_returns_nonzero_for_a_failed_check() {
    let (root, store, agent, action) = setup(PATCH);
    drop(store);
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ollo"))
        .args([
            "--db",
            root.path().join("db").to_str().unwrap(),
            "worker-patch-check",
            &agent,
            &action,
            "--target",
            "wrong.rs",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["status"], "failed");
}

#[tokio::test]
async fn agent_can_request_a_scoped_approved_check_and_receive_the_result() {
    use ollo::provider::{ModelReply, ProviderConfig, ToolCall};
    use ollo::supervisor::{self, ModelDriver, Options};
    use std::{future::Future, pin::Pin, time::Duration};
    struct NoCalls;
    impl ModelDriver for NoCalls {
        fn complete<'a>(
            &'a mut self,
            _: &'a ProviderConfig,
            _: &'a [Value],
            _: &'a [Value],
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<ModelReply>> + 'a>> {
            panic!("supervisor must not call the model during this action")
        }
    }
    let (_root, mut store, agent, worker) = setup(PATCH);
    store.grant(&agent, patch_check::TOOL).unwrap();
    store
        .configure_provider(
            &agent,
            &ProviderConfig {
                endpoint: "http://127.0.0.1:1/v1".into(),
                model: "fixture".into(),
                credential_env: None,
                max_output_tokens: 256,
                timeout_seconds: 1,
            },
            2,
        )
        .unwrap();
    let schemas = ollo::agent::tool_schemas(&store.granted_tools(&agent).unwrap());
    assert!(schemas
        .iter()
        .any(|v| v["function"]["name"] == "worker_patch_check"));
    let context = store.agent_context(&agent).unwrap();
    let (call, _) = store.begin_agent_call(&agent, &context).unwrap();
    let reply = ModelReply {
        model: None,
        content: None,
        tool_calls: vec![ToolCall {
            id: "check".into(),
            name: "worker_patch_check".into(),
            arguments: json!({"action_id":worker,"target":"tests/new.rs"}),
        }],
        finish_reason: Some("tool_calls".into()),
        usage: None,
    };
    let check = store
        .finish_agent_decision(&agent, &call, &reply)
        .unwrap()
        .unwrap();
    assert!(store.execute_worker_patch_check(&agent, &check).is_err());
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == check)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&agent, &check, &hash, true, i64::MAX).unwrap();
    let opts = Options {
        max_steps: 1,
        wait: false,
        allow_workers: false,
        worker_template: None,
        max_idle: Duration::from_secs(1),
    };
    let run = supervisor::run(&mut store, &agent, &mut NoCalls, opts)
        .await
        .unwrap();
    assert_eq!(run.reason, "step_limit");
    let check_action = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == check)
        .unwrap();
    assert_eq!(check_action["status"], "succeeded");
    let context = store.agent_context(&agent).unwrap();
    let text = context.last().unwrap()["content"].as_str().unwrap();
    assert!(text.contains("single_new_file_patch.v1") && text.contains("code_executed"));
    assert!(text.contains(&worker));
}

#[test]
fn failed_check_and_missing_grant_do_not_become_successes() {
    let (_root, mut store, agent, worker) = setup(PATCH);
    let args = json!({"action_id":worker,"target":"tests/wrong.rs"});
    let pending = store
        .propose(&agent, patch_check::TOOL, args.clone())
        .unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == pending)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &pending, &hash, true, i64::MAX)
        .unwrap();
    assert!(store.execute_worker_patch_check(&agent, &pending).is_err());
    assert_eq!(
        store
            .actions(&agent)
            .unwrap()
            .into_iter()
            .find(|a| a["id"] == pending)
            .unwrap()["status"],
        "approved"
    );
    store.abandon(&agent, &pending).unwrap();
    store.grant(&agent, patch_check::TOOL).unwrap();
    let action = store.propose(&agent, patch_check::TOOL, args).unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == action)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &action, &hash, true, i64::MAX)
        .unwrap();
    let result = store.execute_worker_patch_check(&agent, &action).unwrap();
    assert_eq!(result["status"], "failed");
    assert_eq!(
        store
            .actions(&agent)
            .unwrap()
            .into_iter()
            .find(|a| a["id"] == action)
            .unwrap()["status"],
        "failed_known"
    );
}
