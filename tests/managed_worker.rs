#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use ollo::{
    managed_worker::{self, LaunchSpec},
    provider::ProviderConfig,
    store::Store,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    time::{Duration, Instant},
};

#[test]
#[ignore = "requires Bubblewrap, socat, Claux, and a disposable delegated cgroup"]
fn managed_claux_worker_runs_through_supervisor_and_journals_results() {
    let delegated = std::env::var("OLLO_TEST_CGROUP").unwrap();
    let claux = PathBuf::from(std::env::var("OLLO_TEST_CLAUX").unwrap());
    let gate = PathBuf::from(env!("CARGO_BIN_EXE_ollo-claux-gate"));
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    let manifest = include_str!("../Cargo.toml");
    assert!(manifest.starts_with("[package]\nname = \"ollo\"\ndefault-run = \"ollo\"\n"));
    std::fs::write(workspace.join("Cargo.toml"), manifest).unwrap();
    let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
    upstream.set_nonblocking(true).unwrap();
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        upstream.local_addr().unwrap()
    );
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store
        .configure_provider(
            &agent,
            &ProviderConfig {
                endpoint,
                model: "fixture-model".into(),
                credential_env: None,
                max_output_tokens: 16384,
                timeout_seconds: 60,
            },
            9,
        )
        .unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    store.grant(&agent, "workspace.read").unwrap();
    let spec = LaunchSpec {
        claux_sha256: managed_worker::file_sha256(&claux).unwrap(),
        claux_path: claux,
        gate_sha256: managed_worker::file_sha256(&gate).unwrap(),
        gate_path: gate,
        cgroup_parent: delegated.into(),
        prompt: "Read Cargo.toml and propose a patch adding a first-line comment.".into(),
        timeout_seconds: 180,
        memory_bytes: 512 * 1024 * 1024,
        max_processes: 32,
        cpu_quota_us: 100_000,
        max_model_calls: 3,
        max_gate_calls: 2,
        allow_workspace_read: true,
    };
    struct Delegate;
    impl ollo::supervisor::ModelDriver for Delegate {
        fn complete<'a>(
            &'a mut self,
            _: &'a ProviderConfig,
            _: &'a [Value],
            tools: &'a [Value],
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = anyhow::Result<ollo::provider::ModelReply>> + 'a>,
        > {
            assert!(tools
                .iter()
                .any(|tool| tool["function"]["name"] == "request_worker"));
            Box::pin(async {
                Ok(ollo::provider::ModelReply {
                    model: Some("fixture-model".into()),
                    content: None,
                    tool_calls: vec![ollo::provider::ToolCall {
                        id: "delegate".into(),
                        name: "request_worker".into(),
                        arguments: json!({"prompt":"Read Cargo.toml and propose a patch adding a first-line comment."}),
                    }],
                    finish_reason: Some("tool_calls".into()),
                    usage: None,
                })
            })
        }
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let template = serde_json::to_value(&spec).unwrap();
    let proposal = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut Delegate,
            ollo::supervisor::Options {
                max_steps: 1,
                wait: false,
                allow_workers: true,
                worker_template: Some(&template),
                max_idle: Duration::from_secs(2),
            },
        ))
        .unwrap();
    assert_eq!(proposal.reason, "approval_required");
    let parent = proposal.action_id.unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &parent, &hash, true, i64::MAX)
        .unwrap();
    let provider_thread = std::thread::spawn(move || {
        let mut messages = Vec::new();
        let start = Instant::now();
        for n in 0..3 {
            let mut stream = loop {
                match upstream.accept() {
                    Ok((s, _)) => break s,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && start.elapsed() < Duration::from_secs(150) =>
                    {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    Err(e) => panic!("mock provider accept: {e}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            assert!(len > 0 && len < 1024 * 1024);
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            messages.push(serde_json::from_slice::<Value>(&body).unwrap());
            let chunk = if n == 0 {
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"read_fixture","type":"function","function":{"name":"Read","arguments":"{\"file_path\":\"/workspace/Cargo.toml\"}"}}]},"finish_reason":"tool_calls"}]})
            } else if n == 1 {
                json!({"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"write_fixture","type":"function","function":{"name":"Write","arguments":"{\"file_path\":\"/workspace/no-file\",\"content\":\"fixture\"}"}}]},"finish_reason":"tool_calls"}]})
            } else {
                json!({"choices":[{"index":0,"delta":{"content":"--- a/Cargo.toml\n+++ b/Cargo.toml\n@@ -1,3 +1,4 @@\n+# Reviewed by Ollo.\n [package]\n name = \"ollo\"\n default-run = \"ollo\"\n"},"finish_reason":"stop"}]})
            };
            let payload = format!("data: {chunk}\n\ndata: [DONE]\n\n");
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",payload.len(),payload).unwrap();
        }
        messages
    });

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let report = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut ollo::supervisor::LiveModel,
            ollo::supervisor::Options {
                max_steps: 1,
                wait: false,
                allow_workers: true,
                worker_template: None,
                max_idle: Duration::from_secs(2),
            },
        ))
        .unwrap();
    assert_eq!(report.reason, "step_limit");
    let action = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == parent)
        .unwrap();
    let result: Value = serde_json::from_str(action["outcome"].as_str().unwrap()).unwrap();
    let messages = provider_thread.join().unwrap();
    assert!(messages[1]["messages"].to_string().contains("default-run"));
    assert!(messages[2]["messages"]
        .to_string()
        .to_lowercase()
        .contains("denied"));
    assert_eq!(result["exit_code"], 0);
    assert_eq!(result["verified"], false);
    let context = store.agent_context(&agent).unwrap();
    assert!(context.iter().any(|message| message["role"] == "tool"
        && message["tool_call_id"] == "delegate"
        && message["content"]
            .as_str()
            .is_some_and(|text| text.contains("verified"))));
    assert!(context.iter().any(|message| message["role"] == "tool"
        && message["content"]
            .as_str()
            .is_some_and(|text| text.contains(&parent))));
    let worker_output: Value = serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
    let patch = worker_output["result"].as_str().unwrap();
    let verification = tempfile::tempdir().unwrap();
    std::fs::write(verification.path().join("Cargo.toml"), manifest).unwrap();
    for check in [true, false] {
        let mut command = std::process::Command::new("git");
        command.arg("apply");
        if check {
            command.arg("--check");
        }
        let mut child = command
            .arg("-")
            .current_dir(verification.path())
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(patch.as_bytes())
            .unwrap();
        assert!(
            child.wait().unwrap().success(),
            "proposed patch failed verification"
        );
    }
    assert_eq!(
        std::fs::read_to_string(verification.path().join("Cargo.toml")).unwrap(),
        format!("# Reviewed by Ollo.\n{manifest}")
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("Cargo.toml")).unwrap(),
        manifest
    );
    assert!(!workspace.join("no-file").exists());
    assert_eq!(store.model_calls(&agent).unwrap().len(), 4);
    let children = store.claux_children(&agent, &parent).unwrap();
    assert_eq!(children[0]["tool"], "Read");
    assert_eq!(children[0]["decision"], "allowed");
    assert_eq!(children[1]["tool"], "Write");
    assert_eq!(children[1]["decision"], "denied");
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "succeeded");

    // The parent can request a check of that exact result. This fixture's patch
    // modifies an existing file, so the single-new-file check must fail.
    store.grant(&agent, ollo::patch_check::TOOL).unwrap();
    let read = store.request_workspace_read(&agent, "Cargo.toml").unwrap();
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
    struct RequestCheck(String, &'static str, Option<String>, Option<String>);
    impl ollo::supervisor::ModelDriver for RequestCheck {
        fn complete<'a>(
            &'a mut self,
            _: &'a ProviderConfig,
            messages: &'a [Value],
            tools: &'a [Value],
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = anyhow::Result<ollo::provider::ModelReply>> + 'a>,
        > {
            assert!(messages.iter().any(|m| m["role"] == "tool"
                && m["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(&self.0))));
            assert!(tools
                .iter()
                .any(|tool| tool["function"]["name"] == "worker_patch_check"));
            let action = self.0.clone();
            let kind = self.1;
            let base = self.2.clone();
            let fresh = self.3.clone();
            Box::pin(async move {
                Ok(ollo::provider::ModelReply {
                    model: Some("fixture-model".into()),
                    content: None,
                    tool_calls: vec![ollo::provider::ToolCall {
                        id: "check".into(),
                        name: "worker_patch_check".into(),
                        arguments: json!({"action_id":action,"target":"Cargo.toml","kind":kind,"base_action_id":base,"fresh_read_action_id":fresh}),
                    }],
                    finish_reason: Some("tool_calls".into()),
                    usage: None,
                })
            })
        }
    }
    let options = ollo::supervisor::Options {
        max_steps: 1,
        wait: false,
        allow_workers: false,
        worker_template: None,
        max_idle: Duration::from_secs(2),
    };
    let requested = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut RequestCheck(parent.clone(), "new_file", None, None),
            options,
        ))
        .unwrap();
    assert_eq!(requested.reason, "approval_required");
    let check = requested.action_id.unwrap();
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
    let completed = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut RequestCheck(parent.clone(), "new_file", None, None),
            options,
        ))
        .unwrap();
    assert_eq!(completed.reason, "step_limit");
    let check_action = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == check)
        .unwrap();
    assert_eq!(check_action["status"], "failed_known");
    let context = store.agent_context(&agent).unwrap();
    assert!(context.last().unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("wrong_file_headers"));

    let requested = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut RequestCheck(parent.clone(), "edit", None, None),
            options,
        ))
        .unwrap();
    assert_eq!(requested.reason, "approval_required");
    let edit_check = requested.action_id.unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == edit_check)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &edit_check, &hash, true, i64::MAX)
        .unwrap();
    let completed = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut RequestCheck(parent.clone(), "edit", None, None),
            options,
        ))
        .unwrap();
    assert_eq!(completed.reason, "step_limit");
    let edit = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == edit_check)
        .unwrap();
    assert_eq!(edit["status"], "succeeded");
    let result: Value = serde_json::from_str(edit["outcome"].as_str().unwrap()).unwrap();
    assert_eq!(result["check"], "single_file_edit_patch.v1");
    assert_eq!(result["code_executed"], false);

    let requested = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut RequestCheck(
                parent.clone(),
                "edit_against_read",
                Some(read.clone()),
                None,
            ),
            options,
        ))
        .unwrap();
    assert_eq!(requested.reason, "approval_required");
    let snapshot_check = requested.action_id.unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == snapshot_check)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &snapshot_check, &hash, true, i64::MAX)
        .unwrap();
    let completed = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut RequestCheck(
                parent.clone(),
                "edit_against_read",
                Some(read.clone()),
                None,
            ),
            options,
        ))
        .unwrap();
    assert_eq!(completed.reason, "step_limit");
    let snapshot = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == snapshot_check)
        .unwrap();
    assert_eq!(snapshot["status"], "succeeded");
    let result: Value = serde_json::from_str(snapshot["outcome"].as_str().unwrap()).unwrap();
    assert_eq!(result["check"], "edit_against_read.v1");
    assert_eq!(result["base_action_id"], read);
    assert_eq!(result["code_executed"], false);
    assert_eq!(
        std::fs::read_to_string(workspace.join("Cargo.toml")).unwrap(),
        manifest
    );

    let fresh = store.request_workspace_read(&agent, "Cargo.toml").unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == fresh)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(&agent, &fresh, &hash, true, i64::MAX).unwrap();
    store.execute_workspace_read(&agent, &fresh).unwrap();
    let requested = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut RequestCheck(
                parent.clone(),
                "edit_against_fresh_read",
                Some(read.clone()),
                Some(fresh.clone()),
            ),
            options,
        ))
        .unwrap();
    assert_eq!(requested.reason, "approval_required");
    let drift_check = requested.action_id.unwrap();
    let hash = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == drift_check)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &drift_check, &hash, true, i64::MAX)
        .unwrap();
    let completed = runtime
        .block_on(ollo::supervisor::run(
            &mut store,
            &agent,
            &mut RequestCheck(
                parent.clone(),
                "edit_against_fresh_read",
                Some(read.clone()),
                Some(fresh.clone()),
            ),
            options,
        ))
        .unwrap();
    assert_eq!(completed.reason, "step_limit");
    let action = store
        .actions(&agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == drift_check)
        .unwrap();
    assert_eq!(action["status"], "succeeded");
    let result: Value = serde_json::from_str(action["outcome"].as_str().unwrap()).unwrap();
    assert_eq!(result["check"], "edit_against_fresh_read.v1");
    assert_eq!(result["base_action_id"], read);
    assert_eq!(result["fresh_read_action_id"], fresh);
    assert_eq!(result["base_sha256"], result["fresh_read_sha256"]);
    assert_eq!(result["code_executed"], false);

    // A second approved worker is stopped before it can finish. It must not
    // be reported as successful or silently replayed.
    let second = store
        .propose(&agent, "claux.worker", serde_json::to_value(&spec).unwrap())
        .unwrap();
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
    let mut interrupted = managed_worker::start(&mut store, &agent, &second, &spec).unwrap();
    interrupted.cancel(&mut store).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store
            .actions(&agent)
            .unwrap()
            .into_iter()
            .find(|a| a["id"] == second)
            .unwrap()["status"],
        "outcome_unknown"
    );
}

#[test]
fn launcher_requires_exact_approved_action_before_any_sandbox_setup() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store
        .configure_provider(
            &agent,
            &ProviderConfig {
                endpoint: "http://127.0.0.1:1/v1/chat/completions".into(),
                model: "fixture".into(),
                credential_env: None,
                max_output_tokens: 100,
                timeout_seconds: 1,
            },
            1,
        )
        .unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    let mut spec = LaunchSpec {
        claux_path: "/missing-claux".into(),
        claux_sha256: "0".repeat(64),
        gate_path: "/missing-gate".into(),
        gate_sha256: "0".repeat(64),
        cgroup_parent: "/missing-cgroup".into(),
        prompt: "original".into(),
        timeout_seconds: 10,
        memory_bytes: 64 * 1024 * 1024,
        max_processes: 8,
        cpu_quota_us: 50_000,
        max_model_calls: 1,
        max_gate_calls: 1,
        allow_workspace_read: false,
    };
    let parent = store
        .propose(&agent, "claux.worker", serde_json::to_value(&spec).unwrap())
        .unwrap();
    assert!(managed_worker::start(&mut store, &agent, &parent, &spec).is_err());
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &parent, &hash, true, i64::MAX)
        .unwrap();
    spec.prompt = "changed".into();
    assert!(managed_worker::start(&mut store, &agent, &parent, &spec).is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    assert_eq!(store.inspect(&agent).unwrap().state, "action_ready");
}

#[test]
fn cli_can_propose_a_worker_without_launching_it() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    let db = root.path().join("db");
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    drop(store);
    let spec = LaunchSpec {
        claux_path: "/missing-claux".into(),
        claux_sha256: "0".repeat(64),
        gate_path: "/missing-gate".into(),
        gate_sha256: "0".repeat(64),
        cgroup_parent: "/missing-cgroup".into(),
        prompt: "example".into(),
        timeout_seconds: 10,
        memory_bytes: 64 * 1024 * 1024,
        max_processes: 8,
        cpu_quota_us: 50_000,
        max_model_calls: 1,
        max_gate_calls: 1,
        allow_workspace_read: false,
    };
    let path = root.path().join("spec.json");
    std::fs::write(&path, serde_json::to_vec(&spec).unwrap()).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_ollo"))
        .arg("--db")
        .arg(&db)
        .args(["worker-request", &agent, "--spec"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    let store = Store::open(&db).unwrap();
    assert_eq!(store.actions(&agent).unwrap()[0]["id"], result["action_id"]);
    assert_eq!(
        store.actions(&agent).unwrap()[0]["status"],
        "approval_pending"
    );
}

#[test]
fn old_worker_specs_default_to_denying_reads() {
    let value = json!({"claux_path":"/claux","claux_sha256":"0".repeat(64),"gate_path":"/gate","gate_sha256":"0".repeat(64),"cgroup_parent":"/cgroup","prompt":"fixture","timeout_seconds":10,"memory_bytes":67108864,"max_processes":8,"cpu_quota_us":50000,"max_model_calls":1,"max_gate_calls":1});
    let spec: LaunchSpec = serde_json::from_value(value.clone()).unwrap();
    assert!(!spec.allow_workspace_read);
    assert_eq!(serde_json::to_value(spec).unwrap(), value);
}

#[test]
fn read_enabled_worker_requires_separate_grant_before_launch() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store.grant(&agent, "claux.worker").unwrap();
    let spec = LaunchSpec {
        claux_path: "/missing".into(),
        claux_sha256: "0".repeat(64),
        gate_path: "/missing".into(),
        gate_sha256: "0".repeat(64),
        cgroup_parent: "/missing".into(),
        prompt: "fixture".into(),
        timeout_seconds: 10,
        memory_bytes: 67108864,
        max_processes: 8,
        cpu_quota_us: 50000,
        max_model_calls: 1,
        max_gate_calls: 1,
        allow_workspace_read: true,
    };
    let action = store
        .propose(&agent, "claux.worker", serde_json::to_value(&spec).unwrap())
        .unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store
        .decide(&agent, &action, &hash, true, i64::MAX)
        .unwrap();
    let error = match managed_worker::start(&mut store, &agent, &action, &spec) {
        Ok(_) => panic!("unexpected worker"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("workspace.read"));
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
}
