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

fn approved_check(store: &mut Store, agent: &str, worker: &str) -> String {
    store.grant(agent, patch_check::TOOL).unwrap();
    let action = store
        .propose(
            agent,
            patch_check::TOOL,
            json!({"action_id":worker,"target":"tests/new.rs"}),
        )
        .unwrap();
    let hash = store
        .actions(agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == action)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(agent, &action, &hash, true, i64::MAX).unwrap();
    action
}

#[test]
fn failed_outcome_commit_rolls_back_check_evidence() {
    let (root, mut store, agent, worker) = setup(PATCH);
    let action = approved_check(&mut store, &agent, &worker);
    let conn = rusqlite::Connection::open(root.path().join("db")).unwrap();
    conn.execute_batch("CREATE TRIGGER fail_check_finish BEFORE UPDATE OF status ON actions WHEN NEW.tool = 'worker.patch_check' AND NEW.status IN ('succeeded','failed_known') BEGIN SELECT RAISE(ABORT, 'injected failure'); END;").unwrap();
    assert!(store.execute_worker_patch_check(&agent, &action).is_err());
    assert!(!store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "worker_patch_checked"));
    assert_eq!(
        store
            .actions(&agent)
            .unwrap()
            .into_iter()
            .find(|a| a["id"] == action)
            .unwrap()["status"],
        "started"
    );
    drop(conn);
    drop(store);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store
            .actions(&agent)
            .unwrap()
            .into_iter()
            .find(|a| a["id"] == action)
            .unwrap()["status"],
        "outcome_unknown"
    );
    assert!(store.execute_worker_patch_check(&agent, &action).is_err());
}

#[test]
fn patch_check_crash_child() {
    let Ok(db) = std::env::var("OLLO_PATCH_CRASH_DB") else {
        return;
    };
    let mut store = Store::open(std::path::Path::new(&db)).unwrap();
    let agent = std::env::var("OLLO_PATCH_CRASH_AGENT").unwrap();
    let action = std::env::var("OLLO_PATCH_CRASH_ACTION").unwrap();
    store.claim_action(&agent, &action).unwrap();
    std::fs::write(std::env::var("OLLO_PATCH_CRASH_READY").unwrap(), "claimed").unwrap();
    std::thread::sleep(std::time::Duration::from_secs(60));
}

#[test]
fn killed_patch_check_requires_reconciliation_without_replay() {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let (root, mut store, agent, worker) = setup(PATCH);
    let action = approved_check(&mut store, &agent, &worker);
    let marker = root.path().join("ready");
    drop(store);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "patch_check_crash_child", "--nocapture"])
        .env("OLLO_PATCH_CRASH_DB", root.path().join("db"))
        .env("OLLO_PATCH_CRASH_AGENT", &agent)
        .env("OLLO_PATCH_CRASH_ACTION", &action)
        .env("OLLO_PATCH_CRASH_READY", &marker)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !marker.exists() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("child did not claim action");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store
            .actions(&agent)
            .unwrap()
            .into_iter()
            .find(|a| a["id"] == action)
            .unwrap()["status"],
        "outcome_unknown"
    );
    assert!(!store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "worker_patch_checked"));
    assert!(store.execute_worker_patch_check(&agent, &action).is_err());
}

#[test]
fn checks_single_file_edits_and_rejects_malformed_hunks() {
    let valid = "--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -1,3 +1,4 @@\n+# Reviewed by Ollo.\n [package]\n name = \"ollo\"\n default-run = \"ollo\"\n";
    assert_eq!(patch_check::inspect_edit(valid, "Cargo.toml"), Ok(1));
    let two = "--- a/file.rs\n+++ b/file.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n same\n@@ -5,1 +5,0 @@\n-delete\n";
    assert_eq!(patch_check::inspect_edit(two, "file.rs"), Ok(1));
    for bad in [
        valid.replace("+1,4", "+1,5"),
        valid.replace("b/Cargo.toml", "b/other.toml"),
        format!("{valid}{valid}"),
        valid.replace("+# Reviewed by Ollo.\n", ""),
        valid.replace("--- a/Cargo.toml", "--- /dev/null"),
        valid.replace("@@ -1,3 +1,4 @@", "@@ -18446744073709551615,3 +1,4 @@"),
    ] {
        assert!(patch_check::inspect_edit(&bad, "Cargo.toml").is_err());
    }
    let (root, mut store, agent, action) = setup(valid);
    let edit = store
        .check_worker_patch_kind(&agent, &action, "Cargo.toml", patch_check::CheckKind::Edit)
        .unwrap();
    assert_eq!(edit["status"], "passed");
    assert_eq!(edit["check"], "single_file_edit_patch.v1");
    let new_file = store
        .check_worker_patch(&agent, &action, "Cargo.toml")
        .unwrap();
    assert_eq!(new_file["status"], "failed");
    drop(store);
    let store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(
        store
            .events(&agent)
            .unwrap()
            .iter()
            .filter(|event| event["kind"] == "worker_patch_checked")
            .count(),
        2
    );
}

#[test]
fn snapshot_patch_application_checks_context_ranges_and_line_endings() {
    let patch = "--- a/file.rs\n+++ b/file.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n same\n";
    assert_eq!(
        patch_check::apply_to_snapshot(patch, "file.rs", "old\nsame\nlast\n").unwrap(),
        "new\nsame\nlast\n"
    );
    assert_eq!(
        patch_check::apply_to_snapshot(patch, "file.rs", "OLD\nsame\nlast\n"),
        Err("snapshot_context_mismatch")
    );
    assert_eq!(
        patch_check::apply_to_snapshot(&patch.replace("+1,2", "+2,2"), "file.rs", "old\nsame\n"),
        Err("snapshot_range_mismatch")
    );
    assert_eq!(
        patch_check::apply_to_snapshot(patch, "file.rs", "old\nsame"),
        Err("unsupported_snapshot")
    );
    assert_eq!(
        patch_check::apply_to_snapshot(patch, "file.rs", "old\r\nsame\r\n"),
        Err("unsupported_snapshot")
    );
    let insert = "--- a/file.rs\n+++ b/file.rs\n@@ -2,0 +3 @@\n+last\n";
    assert_eq!(
        patch_check::apply_to_snapshot(insert, "file.rs", "old\nsame\n").unwrap(),
        "old\nsame\nlast\n"
    );
    let delete = "--- a/file.rs\n+++ b/file.rs\n@@ -1 +0,0 @@\n-old\n";
    assert_eq!(
        patch_check::apply_to_snapshot(delete, "file.rs", "old\n").unwrap(),
        ""
    );
    let two = "--- a/file.rs\n+++ b/file.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n same\n@@ -4 +4 @@\n-last\n+end\n";
    assert_eq!(
        patch_check::apply_to_snapshot(two, "file.rs", "old\nsame\nthird\nlast\n").unwrap(),
        "new\nsame\nthird\nend\n"
    );
}

#[test]
fn compares_against_approved_read_not_the_current_file() {
    use sha2::{Digest, Sha256};
    let patch = "--- a/file.rs\n+++ b/file.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n same\n";
    let (root, mut store, agent, worker) = setup(patch);
    let file = root.path().join("work/file.rs");
    std::fs::write(&file, "old\nsame\n").unwrap();
    store.grant(&agent, ollo::workspace::READ_TOOL).unwrap();
    store.grant(&agent, patch_check::TOOL).unwrap();
    let read = store.request_workspace_read(&agent, "file.rs").unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == read)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&agent, &read, &hash, true, i64::MAX).unwrap();
    store.execute_workspace_read(&agent, &read).unwrap();
    std::fs::write(&file, "changed\nsame\n").unwrap();
    let result = store
        .check_worker_patch_snapshot(
            &agent,
            &worker,
            "file.rs",
            patch_check::CheckKind::EditAgainstRead,
            Some(&read),
        )
        .unwrap();
    assert_eq!(result["status"], "passed");
    assert_eq!(result["base_action_id"], read);
    assert_eq!(
        result["base_sha256"],
        format!("{:x}", Sha256::digest(b"old\nsame\n"))
    );
    assert_eq!(
        result["result_sha256"],
        format!("{:x}", Sha256::digest(b"new\nsame\n"))
    );
    assert!(!result.to_string().contains("old\\n"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed\nsame\n");
    assert!(store
        .check_worker_patch_snapshot(
            &agent,
            &worker,
            "other.rs",
            patch_check::CheckKind::EditAgainstRead,
            Some(&read)
        )
        .is_err());
    assert!(store
        .check_worker_patch_snapshot(
            &agent,
            &worker,
            "file.rs",
            patch_check::CheckKind::EditAgainstRead,
            Some(&worker)
        )
        .is_err());
    assert!(store
        .check_worker_patch_snapshot(
            &agent,
            &worker,
            "file.rs",
            patch_check::CheckKind::EditAgainstRead,
            None
        )
        .is_err());
    let other_workspace = root.path().join("other-work");
    std::fs::create_dir(&other_workspace).unwrap();
    std::fs::write(other_workspace.join("file.rs"), "old\nsame\n").unwrap();
    let other = store.create_agent("other", &other_workspace).unwrap();
    store.grant(&other, ollo::workspace::READ_TOOL).unwrap();
    let other_read = store.request_workspace_read(&other, "file.rs").unwrap();
    let other_hash = store.actions(&other).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&other, &other_read, &other_hash, true, i64::MAX)
        .unwrap();
    store.execute_workspace_read(&other, &other_read).unwrap();
    assert!(store
        .check_worker_patch_snapshot(
            &agent,
            &worker,
            "file.rs",
            patch_check::CheckKind::EditAgainstRead,
            Some(&other_read)
        )
        .is_err());
    let second = store.request_workspace_read(&agent, "file.rs").unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == second)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &second, &hash, true, i64::MAX)
        .unwrap();
    store.execute_workspace_read(&agent, &second).unwrap();
    let failed = store
        .check_worker_patch_snapshot(
            &agent,
            &worker,
            "file.rs",
            patch_check::CheckKind::EditAgainstRead,
            Some(&second),
        )
        .unwrap();
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["reason"], "snapshot_context_mismatch");
    assert!(failed["result_sha256"].is_null());
    let events: Vec<_> = store
        .events(&agent)
        .unwrap()
        .into_iter()
        .filter(|e| e["kind"] == "worker_patch_checked")
        .collect();
    assert_eq!(events.len(), 2);
}

#[test]
fn snapshot_result_matches_git_for_controlled_edits() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    for (base, patch) in [
        (
            "old\nsame\nlast\n",
            "--- a/file.rs\n+++ b/file.rs\n@@ -1,2 +1,2 @@\n-old\n+new\n same\n",
        ),
        (
            "old\nsame\n",
            "--- a/file.rs\n+++ b/file.rs\n@@ -2,0 +3 @@\n+last\n",
        ),
        (
            "old\n",
            "--- a/file.rs\n+++ b/file.rs\n@@ -1 +0,0 @@\n-old\n",
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file.rs"), base).unwrap();
        let expected = patch_check::apply_to_snapshot(patch, "file.rs", base).unwrap();
        let mut child = Command::new("git")
            .arg("apply")
            .arg("-")
            .current_dir(root.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(patch.as_bytes())
            .unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(root.path().join("file.rs")).unwrap(),
            expected
        );
    }
}

#[tokio::test]
async fn agent_snapshot_check_requires_approval_and_reports_result() {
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
            panic!("unexpected model call")
        }
    }
    let patch = "--- a/file.rs\n+++ b/file.rs\n@@ -1 +1 @@\n-old\n+new\n";
    let (root, mut store, agent, worker) = setup(patch);
    std::fs::write(root.path().join("work/file.rs"), "old\n").unwrap();
    store.grant(&agent, ollo::workspace::READ_TOOL).unwrap();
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
    let read = store.request_workspace_read(&agent, "file.rs").unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == read)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&agent, &read, &hash, true, i64::MAX).unwrap();
    store.execute_workspace_read(&agent, &read).unwrap();
    let context = store.agent_context(&agent).unwrap();
    let (call, _) = store.begin_agent_call(&agent, &context).unwrap();
    let args = json!({"action_id":worker,"target":"file.rs","kind":"edit_against_read","base_action_id":read});
    let reply = ModelReply {
        model: None,
        content: None,
        tool_calls: vec![ToolCall {
            id: "check".into(),
            name: "worker_patch_check".into(),
            arguments: args,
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
    let options = Options {
        max_steps: 1,
        wait: false,
        allow_workers: false,
        worker_template: None,
        max_idle: Duration::from_secs(1),
    };
    supervisor::run(&mut store, &agent, &mut NoCalls, options)
        .await
        .unwrap();
    let record = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == check)
        .unwrap();
    assert_eq!(record["status"], "succeeded");
    let evidence: Value = serde_json::from_str(record["outcome"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["check"], "edit_against_read.v1");
    assert_eq!(evidence["base_action_id"], read);
    assert_eq!(evidence["code_executed"], false);
    assert_eq!(
        std::fs::read_to_string(root.path().join("work/file.rs")).unwrap(),
        "old\n"
    );
}

#[test]
fn fresh_read_detects_changes_and_requires_a_later_same_agent_read() {
    let patch = "--- a/file.rs\n+++ b/file.rs\n@@ -1 +1 @@\n-old\n+new\n";
    let (root, mut store, agent, worker) = setup(patch);
    let file = root.path().join("work/file.rs");
    std::fs::write(&file, "old\n").unwrap();
    store.grant(&agent, ollo::workspace::READ_TOOL).unwrap();
    fn read(store: &mut Store, agent: &str, path: &str) -> String {
        let action = store.request_workspace_read(agent, path).unwrap();
        let hash = store
            .actions(agent)
            .unwrap()
            .into_iter()
            .find(|a| a["id"] == action)
            .unwrap()["action_hash"]
            .as_str()
            .unwrap()
            .to_owned();
        store.decide(agent, &action, &hash, true, i64::MAX).unwrap();
        store.execute_workspace_read(agent, &action).unwrap();
        action
    }
    let base = read(&mut store, &agent, "file.rs");
    let fresh = read(&mut store, &agent, "file.rs");
    let check = |store: &mut Store, base: &str, fresh: &str| {
        store.check_worker_patch_with_fresh_read(
            &agent,
            &worker,
            "file.rs",
            patch_check::CheckKind::EditAgainstFreshRead,
            Some(base),
            Some(fresh),
        )
    };
    let pass = check(&mut store, &base, &fresh).unwrap();
    assert_eq!(pass["status"], "passed");
    assert_eq!(pass["base_sha256"], pass["fresh_read_sha256"]);
    assert_eq!(pass["fresh_read_action_id"], fresh);
    assert!(!pass["result_sha256"].is_null());
    assert_eq!(check(&mut store, &base, &fresh).unwrap(), pass);
    let other_dir = root.path().join("other");
    std::fs::create_dir(&other_dir).unwrap();
    std::fs::write(other_dir.join("file.rs"), "old\n").unwrap();
    let other = store.create_agent("other", &other_dir).unwrap();
    store.grant(&other, ollo::workspace::READ_TOOL).unwrap();
    let other_read = read(&mut store, &other, "file.rs");
    assert!(check(&mut store, &base, &other_read).is_err());
    assert!(check(&mut store, &base, &base).is_err());
    assert!(check(&mut store, &fresh, &base).is_err());
    assert!(check(&mut store, &base, &worker).is_err());
    std::fs::write(&file, "changed\n").unwrap();
    let changed = read(&mut store, &agent, "file.rs");
    let fail = check(&mut store, &base, &changed).unwrap();
    assert_eq!(fail["status"], "failed");
    assert_eq!(fail["reason"], "snapshot_changed");
    assert!(fail["result_sha256"].is_null());
    assert_ne!(fail["base_sha256"], fail["fresh_read_sha256"]);
    assert_eq!(std::fs::read_to_string(file).unwrap(), "changed\n");
    let events: Vec<_> = store
        .events(&agent)
        .unwrap()
        .into_iter()
        .filter(|e| e["kind"] == "worker_patch_checked")
        .collect();
    assert_eq!(events.len(), 2);
}

#[test]
fn fresh_read_request_validates_required_fields() {
    let worker = uuid::Uuid::new_v4().to_string();
    let base = uuid::Uuid::new_v4().to_string();
    let fresh = uuid::Uuid::new_v4().to_string();
    let good = json!({"action_id":worker,"target":"file.rs","kind":"edit_against_fresh_read","base_action_id":base,"fresh_read_action_id":fresh});
    assert!(patch_check::validate_args(&good).is_ok());
    let mut missing = good.clone();
    missing
        .as_object_mut()
        .unwrap()
        .remove("fresh_read_action_id");
    assert!(patch_check::validate_args(&missing).is_err());
    let mut same = good.clone();
    same["fresh_read_action_id"] = same["base_action_id"].clone();
    assert!(patch_check::validate_args(&same).is_err());
    let mut wrong = good.clone();
    wrong["kind"] = json!("edit_against_read");
    assert!(patch_check::validate_args(&wrong).is_err());
}

#[tokio::test]
async fn agent_fresh_read_check_is_approval_bound() {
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
            panic!("unexpected model call")
        }
    }
    let patch = "--- a/file.rs\n+++ b/file.rs\n@@ -1 +1 @@\n-old\n+new\n";
    let (root, mut store, agent, worker) = setup(patch);
    std::fs::write(root.path().join("work/file.rs"), "old\n").unwrap();
    store.grant(&agent, ollo::workspace::READ_TOOL).unwrap();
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
    let mut reads = Vec::new();
    for _ in 0..2 {
        let action = store.request_workspace_read(&agent, "file.rs").unwrap();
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
        store.execute_workspace_read(&agent, &action).unwrap();
        reads.push(action);
    }
    let context = store.agent_context(&agent).unwrap();
    let (call, _) = store.begin_agent_call(&agent, &context).unwrap();
    let args = json!({"action_id":worker,"target":"file.rs","kind":"edit_against_fresh_read","base_action_id":reads[0],"fresh_read_action_id":reads[1]});
    let reply = ModelReply {
        model: None,
        content: None,
        tool_calls: vec![ToolCall {
            id: "fresh-check".into(),
            name: "worker_patch_check".into(),
            arguments: args,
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
    let options = Options {
        max_steps: 1,
        wait: false,
        allow_workers: false,
        worker_template: None,
        max_idle: Duration::from_secs(1),
    };
    supervisor::run(&mut store, &agent, &mut NoCalls, options)
        .await
        .unwrap();
    let action = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == check)
        .unwrap();
    assert_eq!(action["status"], "succeeded");
    let result: Value = serde_json::from_str(action["outcome"].as_str().unwrap()).unwrap();
    assert_eq!(result["check"], "edit_against_fresh_read.v1");
    assert_eq!(result["base_action_id"], reads[0]);
    assert_eq!(result["fresh_read_action_id"], reads[1]);
    assert_eq!(result["code_executed"], false);
    assert_eq!(
        std::fs::read_to_string(root.path().join("work/file.rs")).unwrap(),
        "old\n"
    );
}

#[cfg(target_os = "linux")]
mod apply {
    use super::*;
    use ollo::patch_apply::TOOL;
    use std::fs;
    const EDIT: &str = "--- a/src/file.rs\n+++ b/src/file.rs\n@@ -1 +1 @@\n-old\n+new\n";
    fn approve(store: &mut Store, agent: &str, action: &str) {
        let actions = store.actions(agent).unwrap();
        let row = actions.iter().find(|a| a["id"] == action).unwrap();
        store
            .decide(
                agent,
                action,
                row["action_hash"].as_str().unwrap(),
                true,
                i64::MAX,
            )
            .unwrap();
    }
    fn fixture() -> (tempfile::TempDir, Store, String, String) {
        let (root, mut store, agent, worker) = setup(EDIT);
        let checkout = root.path().join("copy");
        let work = root.path().join("work");
        for dir in [&checkout, &work] {
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(dir.join("src/file.rs"), "old\n").unwrap();
        }
        store.grant(&agent, ollo::workspace::READ_TOOL).unwrap();
        store.grant(&agent, TOOL).unwrap();
        let read = store.request_workspace_read(&agent, "src/file.rs").unwrap();
        approve(&mut store, &agent, &read);
        store.execute_workspace_read(&agent, &read).unwrap();
        assert!(store
            .request_worker_patch_apply(&agent, &worker, "src/file.rs", &read, &work)
            .is_err());
        assert!(store
            .request_worker_patch_apply(&agent, &worker, "src/file.rs", &worker, &checkout)
            .is_err());
        let action = store
            .request_worker_patch_apply(&agent, &worker, "src/file.rs", &read, &checkout)
            .unwrap();
        (root, store, agent, action)
    }
    #[test]
    fn exact_approval_edits_only_the_copy_once() {
        let (root, mut store, agent, action) = fixture();
        let file = root.path().join("copy/src/file.rs");
        assert!(store.execute_worker_patch_apply(&agent, &action).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "old\n");
        approve(&mut store, &agent, &action);
        let result = store.execute_worker_patch_apply(&agent, &action).unwrap();
        assert_eq!(result["verified"], false);
        assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");
        assert_eq!(
            fs::read_to_string(root.path().join("work/src/file.rs")).unwrap(),
            "old\n"
        );
        drop(store);
        let mut store = Store::open(&root.path().join("db")).unwrap();
        assert!(store.execute_worker_patch_apply(&agent, &action).is_err());
        let actions = store.actions(&agent).unwrap();
        let row = actions.iter().find(|a| a["id"] == action).unwrap();
        assert_eq!(row["status"], "succeeded");
        assert_eq!(
            serde_json::from_str::<Value>(row["outcome"].as_str().unwrap()).unwrap(),
            result
        );
    }
    #[test]
    fn refuses_drift_links_and_checkout_replacement_before_staging() {
        for case in ["source", "destination", "symlink", "hardlink", "replace"] {
            let (root, mut store, agent, action) = fixture();
            approve(&mut store, &agent, &action);
            let dir = root.path().join("copy");
            let file = dir.join("src/file.rs");
            let source = root.path().join("work/src/file.rs");
            match case {
                "source" => fs::write(&source, "drift\n").unwrap(),
                "destination" => fs::write(&file, "drift\n").unwrap(),
                "symlink" => {
                    fs::remove_dir_all(dir.join("src")).unwrap();
                    std::os::unix::fs::symlink(source.parent().unwrap(), dir.join("src")).unwrap();
                }
                "hardlink" => {
                    fs::remove_file(&file).unwrap();
                    fs::hard_link(&source, &file).unwrap();
                }
                _ => {
                    fs::rename(&dir, root.path().join("original")).unwrap();
                    fs::create_dir_all(dir.join("src")).unwrap();
                    fs::write(&file, "old\n").unwrap();
                }
            }
            assert!(
                store.execute_worker_patch_apply(&agent, &action).is_err(),
                "{case}"
            );
            assert_ne!(fs::read_to_string(file).unwrap(), "new\n");
            assert_ne!(fs::read_to_string(source).unwrap(), "new\n");
            assert_eq!(
                store
                    .actions(&agent)
                    .unwrap()
                    .iter()
                    .find(|a| a["id"] == action)
                    .unwrap()["status"],
                "failed_known"
            );
        }
    }
    #[test]
    fn staging_collision_requires_reconciliation_without_replay() {
        let (root, mut store, agent, action) = fixture();
        approve(&mut store, &agent, &action);
        let dir = root.path().join("copy/src");
        let stage = dir.join(format!(".ollo-edit-{action}"));
        fs::write(&stage, "keep").unwrap();
        assert!(store.execute_worker_patch_apply(&agent, &action).is_err());
        drop(store);
        let mut store = Store::open(&root.path().join("db")).unwrap();
        assert_eq!(
            store
                .actions(&agent)
                .unwrap()
                .iter()
                .find(|a| a["id"] == action)
                .unwrap()["status"],
            "outcome_unknown"
        );
        assert!(store.execute_worker_patch_apply(&agent, &action).is_err());
        assert_eq!(fs::read_to_string(stage).unwrap(), "keep");
        assert_eq!(fs::read_to_string(dir.join("file.rs")).unwrap(), "old\n");
    }

    #[test]
    fn journal_failure_after_rename_requires_reconciliation() {
        let (root, mut store, agent, action) = fixture();
        approve(&mut store, &agent, &action);
        let db = root.path().join("db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_apply BEFORE UPDATE OF status ON actions
            WHEN NEW.tool='worker.patch_apply' AND OLD.status='started' AND NEW.status='succeeded'
            BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
        )
        .unwrap();
        assert!(store.execute_worker_patch_apply(&agent, &action).is_err());
        drop(conn);
        drop(store);
        let mut store = Store::open(&db).unwrap();
        assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
        assert_eq!(
            fs::read_to_string(root.path().join("copy/src/file.rs")).unwrap(),
            "new\n"
        );
        assert!(store.execute_worker_patch_apply(&agent, &action).is_err());
        store
            .reconcile(&agent, &action, "applied", "checked result on disk")
            .unwrap();
        assert!(store.execute_worker_patch_apply(&agent, &action).is_err());
    }

    #[test]
    fn cli_dispatches_approved_edit() {
        let (root, mut store, agent, action) = fixture();
        approve(&mut store, &agent, &action);
        drop(store);
        let run = std::process::Command::new(env!("CARGO_BIN_EXE_ollo"))
            .arg("--db")
            .arg(root.path().join("db"))
            .args(["worker-patch-apply-execute", &agent, &action])
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let result: Value = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(result["bytes"], 4);
        assert_eq!(result["code_executed"], false);
        assert_eq!(
            fs::read_to_string(root.path().join("copy/src/file.rs")).unwrap(),
            "new\n"
        );
    }
    #[cfg(target_arch = "x86_64")]
    mod verify {
        use super::*;
        use ollo::patch_verify::{Spec, TOOL as VERIFY};
        use sha2::{Digest, Sha256};
        use std::path::PathBuf;

        fn project() -> (tempfile::TempDir, Store, String, String, Spec) {
            let (root, mut store, agent, apply) = fixture();
            approve(&mut store, &agent, &apply);
            store.execute_worker_patch_apply(&agent, &apply).unwrap();
            store.grant(&agent, VERIFY).unwrap();
            let copy = root.path().join("copy");
            fs::create_dir(copy.join("tests")).unwrap();
            let mut files = std::collections::BTreeMap::new();
            for (name, content) in [
                (
                    "Cargo.toml",
                    "[package]\nname='fixture'\nversion='0.1.0'\nedition='2021'\n",
                ),
                (
                    "Cargo.lock",
                    "version = 4\n\n[[package]]\nname = \"fixture\"\nversion = \"0.1.0\"\n",
                ),
                (
                    "src/lib.rs",
                    "pub const VALUE:&str=include_str!(\"file.rs\");\n",
                ),
                (
                    "tests/check.rs",
                    "#[test] fn changed(){assert_eq!(fixture::VALUE, \"new\\n\");}\n",
                ),
                ("src/file.rs", "new\n"),
            ] {
                if name != "src/file.rs" {
                    fs::write(copy.join(name), content).unwrap();
                }
                files.insert(name.to_string(), format!("{:x}", Sha256::digest(content)));
            }
            let dir = root.path().canonicalize().unwrap();
            for part in ["cache", "index", "src"] {
                fs::create_dir(dir.join(part)).unwrap();
            }
            let spec = Spec {
                test: "check".into(),
                files,
                toolchain: dir.clone(),
                registry: dir.clone(),
                cgroup_parent: dir,
            };
            (root, store, agent, apply, spec)
        }

        #[test]
        fn binds_runtime_application_and_all_inputs() {
            let (root, mut store, agent, apply, mut spec) = project();
            fs::create_dir(root.path().join("other")).unwrap();
            let other = store
                .create_agent("other", &root.path().join("other"))
                .unwrap();
            let duplicate =
                |s: &Spec| serde_json::from_value(serde_json::to_value(s).unwrap()).unwrap();
            assert!(store
                .request_patch_verify(&other, &apply, duplicate(&spec))
                .is_err());
            let hash = spec
                .files
                .insert("src/file.rs".into(), "0".repeat(64))
                .unwrap();
            assert!(store
                .request_patch_verify(&agent, &apply, duplicate(&spec))
                .is_err());
            spec.files.insert("src/file.rs".into(), hash);
            spec.test = "--help".into();
            assert!(store
                .request_patch_verify(&agent, &apply, duplicate(&spec))
                .is_err());
            spec.test = "check".into();
            let id = store.request_patch_verify(&agent, &apply, spec).unwrap();
            assert!(store.execute_patch_verify(&agent, &id).is_err());
            approve(&mut store, &agent, &id);
            fs::write(root.path().join("copy/tests/check.rs"), "changed").unwrap();
            let error = store.execute_patch_verify(&agent, &id).unwrap_err();
            assert!(error.to_string().contains("build input changed"), "{error}");
            assert!(store.execute_patch_verify(&agent, &id).is_err());
            assert_eq!(store.inspect(&agent).unwrap().state, "ready");
        }

        #[test]
        fn refuses_target_drift_and_missing_cgroup_without_host_fallback() {
            for changed in [true, false] {
                let (root, mut store, agent, apply, spec) = project();
                let id = store.request_patch_verify(&agent, &apply, spec).unwrap();
                approve(&mut store, &agent, &id);
                if changed {
                    fs::write(root.path().join("copy/src/file.rs"), "old\n").unwrap();
                }
                let error = store.execute_patch_verify(&agent, &id).unwrap_err();
                assert!(
                    error.to_string().contains(if changed {
                        "build input changed"
                    } else {
                        "cgroup v2"
                    }),
                    "{error}"
                );
                assert_eq!(
                    store.actions(&agent).unwrap().last().unwrap()["status"],
                    "failed_known"
                );
                assert!(store
                    .events(&agent)
                    .unwrap()
                    .iter()
                    .all(|e| e["kind"] != "worker_patch_tested"));
            }
        }

        mod promotion {
            use super::*;
            use ollo::patch_promote::TOOL as PROMOTE;
            use std::{path::Path, process::Command};

            fn git(dir: &Path, args: &[&str]) -> String {
                let output = Command::new("git")
                    .current_dir(dir)
                    .args(args)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{args:?}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8(output.stdout).unwrap().trim_end().into()
            }

            // Build a deterministic journal fixture without launching an external worker.
            fn verified() -> (tempfile::TempDir, Store, String, String, PathBuf, String) {
                let (root, mut store, agent, apply, spec) = project();
                let repo = root.path().join("repo");
                fs::create_dir(&repo).unwrap();
                for name in spec.files.keys() {
                    let dest = repo.join(name);
                    fs::create_dir_all(dest.parent().unwrap()).unwrap();
                    fs::copy(root.path().join("copy").join(name), dest).unwrap();
                }
                fs::write(repo.join("src/file.rs"), "old\n").unwrap();
                git(&repo, &["init", "-b", "main"]);
                git(&repo, &["config", "user.name", "Fixture"]);
                git(&repo, &["config", "user.email", "fixture@example.invalid"]);
                git(&repo, &["add", "."]);
                git(&repo, &["commit", "-m", "base"]);
                let base = git(&repo, &["rev-parse", "HEAD"]);
                let worker = store.actions(&agent).unwrap()[0]["id"].clone();
                let report = json!({"source":"runtime","profile":"cargo_integration.v1","status":"passed",
                    "action_id":worker,"apply_action_id":apply,"tests_passed":1,"exit_code":0,
                    "test":spec.test,"result_sha256":spec.files["src/file.rs"],
                    "manifest_sha256":format!("{:x}",Sha256::digest(serde_json::to_vec(&spec.files).unwrap()))});
                let verify = store.request_patch_verify(&agent, &apply, spec).unwrap();
                approve(&mut store, &agent, &verify);
                store.claim_action(&agent, &verify).unwrap();
                let mut report = report;
                report["verification_action_id"] = json!(verify);
                store
                    .finish_action(&agent, &verify, true, &report.to_string())
                    .unwrap();
                store.grant(&agent, PROMOTE).unwrap();
                assert!(store
                    .request_patch_promote(&agent, &verify, &repo, &base, "feature/test", "test")
                    .is_err());
                let conn = rusqlite::Connection::open(root.path().join("db")).unwrap();
                conn.execute(
                    "INSERT INTO events(agent_id,kind,data) VALUES(?1,'worker_patch_tested',?2)",
                    rusqlite::params![agent, report.to_string()],
                )
                .unwrap();
                (root, store, agent, verify, repo, base)
            }

            #[test]
            fn promotes_only_approved_file_and_preserves_dirty_index() {
                let (_root, mut store, agent, verify, repo, base) = verified();
                fs::write(repo.join("src/lib.rs"), "staged").unwrap();
                git(&repo, &["add", "src/lib.rs"]);
                fs::write(repo.join("src/lib.rs"), "unstaged").unwrap();
                let before = fs::read(repo.join(".git/index")).unwrap();
                let id = store
                    .request_patch_promote(
                        &agent,
                        &verify,
                        &repo,
                        &base,
                        "feature/test",
                        "Add test",
                    )
                    .unwrap();
                assert!(store.execute_patch_promote(&agent, &id).is_err());
                approve(&mut store, &agent, &id);
                let result = store.execute_patch_promote(&agent, &id).unwrap();
                assert_eq!(git(&repo, &["rev-parse", "feature/test"]), result["commit"]);
                assert_eq!(git(&repo, &["rev-parse", "feature/test^"]), base);
                assert_eq!(
                    git(&repo, &["diff", "--name-only", "main", "feature/test"]),
                    "src/file.rs"
                );
                assert_eq!(git(&repo, &["show", "feature/test:src/file.rs"]), "new");
                assert_eq!(git(&repo, &["branch", "--show-current"]), "main");
                assert_eq!(fs::read(repo.join(".git/index")).unwrap(), before);
                assert_eq!(
                    fs::read_to_string(repo.join("src/lib.rs")).unwrap(),
                    "unstaged"
                );
                assert!(store.execute_patch_promote(&agent, &id).is_err());
            }

            #[test]
            fn rejects_wrong_inputs_and_branch_collision() {
                let (_root, mut store, agent, verify, repo, base) = verified();
                for name in ["main", "feature/../bad", "feature/test.lock"] {
                    assert!(store
                        .request_patch_promote(&agent, &verify, &repo, &base, name, "test")
                        .is_err());
                }
                fs::write(repo.join("src/lib.rs"), "drift").unwrap();
                git(&repo, &["commit", "-am", "changed"]);
                let changed = git(&repo, &["rev-parse", "HEAD"]);
                let err = store
                    .request_patch_promote(&agent, &verify, &repo, &changed, "feature/test", "test")
                    .unwrap_err();
                assert!(err.to_string().contains("input differs"), "{err}");
                let id = store
                    .request_patch_promote(&agent, &verify, &repo, &base, "feature/test", "test")
                    .unwrap();
                approve(&mut store, &agent, &id);
                git(&repo, &["branch", "feature/test"]);
                assert!(store.execute_patch_promote(&agent, &id).is_err());
                assert_eq!(git(&repo, &["rev-parse", "feature/test"]), changed);
                assert_eq!(
                    store.actions(&agent).unwrap().last().unwrap()["status"],
                    "failed_known"
                );
            }

            #[test]
            fn journal_failure_leaves_planned_commit_for_reconciliation() {
                let (root, mut store, agent, verify, repo, base) = verified();
                let id = store
                    .request_patch_promote(&agent, &verify, &repo, &base, "feature/test", "test")
                    .unwrap();
                approve(&mut store, &agent, &id);
                let db = root.path().join("db");
                let conn = rusqlite::Connection::open(&db).unwrap();
                conn.execute_batch("CREATE TRIGGER fail_create BEFORE INSERT ON events WHEN NEW.kind='worker_branch_created' BEGIN SELECT RAISE(ABORT, 'injected'); END;").unwrap();
                assert!(store.execute_patch_promote(&agent, &id).is_err());
                drop(conn);
                drop(store);
                let mut store = Store::open(&db).unwrap();
                assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
                let events = store.events(&agent).unwrap();
                let plan = events
                    .iter()
                    .find(|e| e["kind"] == "worker_branch_planned")
                    .unwrap();
                assert_eq!(
                    plan["data"]["commit"],
                    git(&repo, &["rev-parse", "feature/test"])
                );
                assert!(store.execute_patch_promote(&agent, &id).is_err());
            }
        }
        #[test]
        #[ignore = "requires delegated cgroup v2, Bubblewrap and Rust toolchain"]
        fn isolated_applied_edit() {
            let (root, mut store, agent, apply, mut spec) = project();
            spec.cgroup_parent = PathBuf::from(std::env::var_os("OLLO_TEST_CGROUP").unwrap());
            spec.toolchain = PathBuf::from(std::env::var_os("OLLO_TEST_TOOLCHAIN").unwrap());
            let worker = store.actions(&agent).unwrap()[0]["id"]
                .as_str()
                .unwrap()
                .to_owned();
            let mut negative: Spec =
                serde_json::from_value(serde_json::to_value(&spec).unwrap()).unwrap();
            let id = store.request_patch_verify(&agent, &apply, spec).unwrap();
            approve(&mut store, &agent, &id);
            let report = store.execute_patch_verify(&agent, &id).unwrap();
            assert_eq!(report["status"], "passed", "{report}");
            assert_eq!(report["tests_passed"], 1);
            assert_eq!(report["apply_action_id"], apply);
            let review = store.worker_review(&agent, &worker).unwrap();
            assert_eq!(review["worker_verified"], false);
            assert!(review["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["kind"] == "worker_patch_tested" && r["data"] == report));

            let bad = r#"#[test] fn changed(){assert_eq!(fixture::VALUE, "old\n");}"#;
            fs::write(root.path().join("copy/tests/check.rs"), bad).unwrap();
            negative.files.insert(
                "tests/check.rs".into(),
                format!("{:x}", Sha256::digest(bad)),
            );
            let retry = store
                .request_patch_verify(&agent, &apply, negative)
                .unwrap();
            approve(&mut store, &agent, &retry);
            let failed = store.execute_patch_verify(&agent, &retry).unwrap();
            assert_eq!(failed["status"], "failed", "{failed}");
            assert_eq!(failed["exit_code"], 101);
            assert_ne!(failed["manifest_sha256"], report["manifest_sha256"]);
            assert_eq!(failed["result_sha256"], report["result_sha256"]);
            assert_eq!(
                store.actions(&agent).unwrap().last().unwrap()["status"],
                "failed_known"
            );
            assert_eq!(
                store.worker_review(&agent, &worker).unwrap()["worker_verified"],
                false
            );
        }
    }
}
