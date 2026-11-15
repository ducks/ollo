use anyhow::Result;
use ollo::{
    provider::{ModelReply, ProviderConfig, ToolCall},
    store::{ApprovalClient, Store},
    supervisor::{self, ModelDriver, Options},
    workspace::{READ_TOOL, WRITE_NEW_TOOL},
};
use serde_json::{json, Value};
use std::{collections::VecDeque, future::Future, pin::Pin, time::Duration};

struct Script {
    replies: VecDeque<ModelReply>,
    seen: Vec<Vec<Value>>,
}
impl Script {
    fn new(replies: Vec<ModelReply>) -> Self {
        Self {
            replies: replies.into(),
            seen: Vec::new(),
        }
    }
}
impl ModelDriver for Script {
    fn complete<'a>(
        &'a mut self,
        _: &'a ProviderConfig,
        messages: &'a [Value],
        _: &'a [Value],
    ) -> Pin<Box<dyn Future<Output = Result<ModelReply>> + 'a>> {
        self.seen.push(messages.to_vec());
        let reply = self.replies.pop_front();
        Box::pin(async move { reply.ok_or_else(|| anyhow::anyhow!("fixture exhausted")) })
    }
}
fn tool(name: &str, args: Value, id: &str) -> ModelReply {
    ModelReply {
        model: Some("fixture".into()),
        content: None,
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: args,
        }],
        finish_reason: Some("tool_calls".into()),
        usage: None,
    }
}
fn final_reply() -> ModelReply {
    ModelReply {
        model: Some("fixture".into()),
        content: Some("report ready".into()),
        tool_calls: vec![],
        finish_reason: Some("stop".into()),
        usage: None,
    }
}
fn options() -> Options<'static> {
    Options {
        max_steps: 20,
        wait: false,
        allow_workers: false,
        worker_template: None,
        max_idle: Duration::from_secs(2),
    }
}
fn setup(max: u32) -> (tempfile::TempDir, Store, String) {
    let root = tempfile::tempdir().unwrap();
    let ws = root.path().join("ws");
    std::fs::create_dir(&ws).unwrap();
    std::fs::write(ws.join("products.txt"),"Alpha: developers; low complexity.\nBeta: operators; medium complexity.\nGamma: enterprises; high complexity.\n").unwrap();
    let mut store = Store::open(&root.path().join("db")).unwrap();
    let agent = store
        .create_agent(
            "Compare the three supplied products and write a report.",
            &ws,
        )
        .unwrap();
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
            max,
        )
        .unwrap();
    store.grant(&agent, READ_TOOL).unwrap();
    store.grant(&agent, WRITE_NEW_TOOL).unwrap();
    (root, store, agent)
}
fn approve(store: &mut Store, agent: &str, action: &str) {
    let hash = store
        .actions(agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == action)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(agent, action, &hash, true, i64::MAX).unwrap();
}

#[tokio::test]
async fn pause_survives_restart_and_preserves_an_approved_action() {
    let (root, mut store, agent) = setup(5);
    let mut model = Script::new(vec![tool(
        "workspace_read",
        json!({"path":"products.txt"}),
        "r",
    )]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    let action = first.action_id.unwrap();
    let mut client = ApprovalClient::open(&root.path().join("db")).unwrap();
    client.set_dispatch_paused(&agent, true).unwrap();
    client.set_dispatch_paused(&agent, true).unwrap();
    approve(&mut store, &agent, &action);
    assert!(store.inspect(&agent).unwrap().dispatch_paused);
    assert!(store.execute_workspace_read(&agent, &action).is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    assert_eq!(
        supervisor::run(&mut store, &agent, &mut model, options())
            .await
            .unwrap()
            .reason,
        "dispatch_paused"
    );
    drop(client);
    drop(store);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    assert!(store.inspect(&agent).unwrap().dispatch_paused);
    let mut client = ApprovalClient::open(&root.path().join("db")).unwrap();
    client.set_dispatch_paused(&agent, false).unwrap();
    let mut model = Script::new(vec![final_reply()]);
    let done = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(done.reason, "review_required");
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "succeeded");
    let events = store.events(&agent).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "dispatch_paused")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["kind"] == "dispatch_resumed")
            .count(),
        1
    );
}

#[tokio::test]
async fn pause_blocks_new_calls_and_event_delivery_does_not_unpause() {
    let (root, mut store, agent) = setup(5);
    store.wait_event(&agent, "continue").unwrap();
    let mut client = ApprovalClient::open(&root.path().join("db")).unwrap();
    client.set_dispatch_paused(&agent, true).unwrap();
    client
        .signal(&agent, "continue", json!({"ok":true}))
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "ready");
    let messages = store.agent_context(&agent).unwrap();
    assert!(store.begin_agent_call(&agent, &messages).is_err());
    assert!(store.begin_model_call(&agent, &messages).is_err());
    let mut model = Script::new(vec![final_reply()]);
    assert_eq!(
        supervisor::run(&mut store, &agent, &mut model, options())
            .await
            .unwrap()
            .reason,
        "dispatch_paused"
    );
    assert!(store.model_calls(&agent).unwrap().is_empty());
    client.set_dispatch_paused(&agent, false).unwrap();
    assert_eq!(
        supervisor::run(&mut store, &agent, &mut model, options())
            .await
            .unwrap()
            .reason,
        "review_required"
    );
    assert!(model.seen[0].last().unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("continue"));
}

#[tokio::test]
async fn pause_during_an_inflight_model_call_takes_effect_after_its_result() {
    struct PauseDuringCall {
        db: std::path::PathBuf,
        agent: String,
    }
    impl ModelDriver for PauseDuringCall {
        fn complete<'a>(
            &'a mut self,
            _: &'a ProviderConfig,
            _: &'a [Value],
            _: &'a [Value],
        ) -> Pin<Box<dyn Future<Output = Result<ModelReply>> + 'a>> {
            Box::pin(async move {
                ApprovalClient::open(&self.db)?.set_dispatch_paused(&self.agent, true)?;
                Ok(tool("workspace_read", json!({"path":"products.txt"}), "r"))
            })
        }
    }
    let (root, mut store, agent) = setup(5);
    let mut model = PauseDuringCall {
        db: root.path().join("db"),
        agent: agent.clone(),
    };
    let result = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(result.reason, "dispatch_paused");
    assert_eq!(result.steps, 1);
    assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_approval");
    assert!(store.inspect(&agent).unwrap().dispatch_paused);
    assert_eq!(store.model_calls(&agent).unwrap()[0]["status"], "completed");
}

#[tokio::test]
async fn service_resumes_only_selected_agents_after_restart() {
    let (root, mut store, agent) = setup(5);
    let other_ws = root.path().join("other");
    std::fs::create_dir(&other_ws).unwrap();
    let other = store.create_agent("Other objective", &other_ws).unwrap();
    let mut model = Script::new(vec![tool(
        "workspace_read",
        json!({"path":"products.txt"}),
        "r",
    )]);
    let report = ollo::service::run(
        &mut store,
        std::slice::from_ref(&agent),
        &mut model,
        8,
        Duration::from_millis(20),
    )
    .await
    .unwrap();
    assert_eq!(report.reason, "idle_timeout");
    assert_eq!(report.steps, 1);
    assert_eq!(store.inspect(&other).unwrap().state, "created");
    let action = store.actions(&agent).unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    drop(store);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    approve(&mut store, &agent, &action);
    let mut model = Script::new(vec![final_reply()]);
    let report = ollo::service::run(
        &mut store,
        std::slice::from_ref(&agent),
        &mut model,
        8,
        Duration::from_millis(20),
    )
    .await
    .unwrap();
    assert_eq!(report.steps, 2);
    assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_review");
    assert_eq!(store.inspect(&other).unwrap().state, "created");
    assert_eq!(store.actions(&agent).unwrap().len(), 1);
}

#[tokio::test]
async fn service_validates_all_agents_before_dispatch() {
    let (_root, mut store, agent) = setup(5);
    let mut model = Script::new(vec![final_reply()]);
    assert!(ollo::service::run(
        &mut store,
        &[agent.clone(), "missing".into()],
        &mut model,
        8,
        Duration::from_millis(20)
    )
    .await
    .is_err());
    assert!(ollo::service::run(
        &mut store,
        &[agent.clone(), agent.clone()],
        &mut model,
        8,
        Duration::from_millis(20)
    )
    .await
    .is_err());
    assert!(model.seen.is_empty());
    assert_eq!(store.inspect(&agent).unwrap().state, "created");
}

#[tokio::test]
async fn drives_approved_actions_and_preserves_review_boundary() {
    let (root, mut store, agent) = setup(5);
    let mut model = Script::new(vec![
        tool("workspace_read", json!({"path":"products.txt"}), "r"),
        tool(
            "workspace_write_new",
            json!({"path":"report.txt","content":"Alpha, Beta, Gamma."}),
            "w",
        ),
        final_reply(),
    ]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(first.reason, "approval_required");
    assert_eq!(first.steps, 1);
    approve(&mut store, &agent, first.action_id.as_deref().unwrap());
    let second = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(second.reason, "approval_required");
    assert_eq!(second.steps, 2);
    assert!(model.seen[1].last().unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("Gamma"));
    assert!(!root.path().join("ws/report.txt").exists());
    approve(&mut store, &agent, second.action_id.as_deref().unwrap());
    let done = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(done.reason, "review_required");
    assert_eq!(done.steps, 2);
    assert_eq!(
        std::fs::read_to_string(root.path().join("ws/report.txt")).unwrap(),
        "Alpha, Beta, Gamma."
    );
    assert_eq!(
        store
            .events(&agent)
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "action_finished")
            .count(),
        2
    );
}

#[tokio::test]
async fn model_can_discover_a_workspace_with_approved_listing() {
    let (_root, mut store, agent) = setup(4);
    store.grant(&agent, ollo::workspace::LIST_TOOL).unwrap();
    let mut model = Script::new(vec![
        tool("workspace_list", json!({"path":"."}), "list"),
        final_reply(),
    ]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(first.reason, "approval_required");
    let action = first.action_id.unwrap();
    assert_eq!(store.actions(&agent).unwrap()[0]["tool"], "workspace.list");
    approve(&mut store, &agent, &action);
    let second = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(second.reason, "review_required");
    assert!(model.seen[1].last().unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("products.txt"));
}

#[tokio::test]
async fn waits_for_external_approval_without_extra_model_calls() {
    let (root, mut store, agent) = setup(3);
    let mut model = Script::new(vec![
        tool("workspace_read", json!({"path":"products.txt"}), "r"),
        final_reply(),
    ]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    let action = first.action_id.unwrap();
    let hash = store.actions(&agent).unwrap()[0]["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = root.path().join("db");
    let actor = agent.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        ApprovalClient::open(&db)
            .unwrap()
            .decide(&actor, &action, &hash, true, i64::MAX)
            .unwrap();
    });
    let mut wait = options();
    wait.wait = true;
    let result = supervisor::run(&mut store, &agent, &mut model, wait)
        .await
        .unwrap();
    thread.join().unwrap();
    assert_eq!(result.reason, "review_required");
    assert_eq!(model.seen.len(), 2);
    assert_eq!(store.model_calls(&agent).unwrap().len(), 2);
}

#[tokio::test]
async fn signals_resume_waiting_agent_and_idle_does_not_call_model() {
    let (root, mut store, agent) = setup(2);
    store.wait_event(&agent, "fixture.ready").unwrap();
    let mut model = Script::new(vec![final_reply()]);
    let mut wait = options();
    wait.wait = true;
    wait.max_idle = Duration::from_millis(100);
    let idle = supervisor::run(&mut store, &agent, &mut model, wait)
        .await
        .unwrap();
    assert_eq!(idle.reason, "wait_timeout");
    assert!(model.seen.is_empty());
    let db = root.path().join("db");
    let actor = agent.clone();
    let thread = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        let mut client = ApprovalClient::open(&db).unwrap();
        assert!(client.signal(&actor, "wrong", json!({})).is_err());
        client
            .signal(&actor, "fixture.ready", json!({"ok":true}))
            .unwrap();
    });
    wait.max_idle = Duration::from_secs(2);
    let result = supervisor::run(&mut store, &agent, &mut model, wait)
        .await
        .unwrap();
    thread.join().unwrap();
    assert_eq!(result.reason, "review_required");
    assert_eq!(model.seen.len(), 1);
    assert!(model.seen[0]
        .iter()
        .any(
            |message| message["content"]
                .as_str()
                .is_some_and(|content| content.contains("fixture.ready")
                    && content.contains("untrusted data"))
        ));
}

#[tokio::test]
async fn interrupted_model_call_does_not_consume_an_event() {
    let (root, mut store, agent) = setup(3);
    store.wait_event(&agent, "fixture.ready").unwrap();
    store
        .signal(&agent, "fixture.ready", json!({"sequence":17}))
        .unwrap();
    let mut failed = Script::new(vec![]);
    let result = supervisor::run(&mut store, &agent, &mut failed, options())
        .await
        .unwrap();
    assert_eq!(result.reason, "model_outcome_unknown");
    let call = store.model_calls(&agent).unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut client = ApprovalClient::open(&root.path().join("db")).unwrap();
    client.set_dispatch_paused(&agent, true).unwrap();
    assert!(client
        .reconcile_model_call(&agent, "wrong", "checked")
        .is_err());
    assert!(client.reconcile_model_call(&agent, &call, " ").is_err());
    client
        .reconcile_model_call(&agent, &call, "mock provider failed; usage unknown")
        .unwrap();
    assert!(client.reconcile_model_call(&agent, &call, "again").is_err());
    assert_eq!(store.inspect(&agent).unwrap().state, "ready");
    assert!(store.inspect(&agent).unwrap().dispatch_paused);
    let mut retry = Script::new(vec![final_reply()]);
    assert_eq!(
        supervisor::run(&mut store, &agent, &mut retry, options())
            .await
            .unwrap()
            .reason,
        "dispatch_paused"
    );
    assert!(retry.seen.is_empty());
    client.set_dispatch_paused(&agent, false).unwrap();
    let result = supervisor::run(&mut store, &agent, &mut retry, options())
        .await
        .unwrap();
    assert_eq!(result.reason, "review_required");
    assert!(retry.seen[0].iter().any(|m| m["content"]
        .as_str()
        .is_some_and(|s| s.contains("fixture.ready") && s.contains("17"))));
}

#[tokio::test]
async fn limits_and_uncertainty_stop_without_guessing() {
    let (_root, mut store, agent) = setup(1);
    let mut model = Script::new(vec![tool(
        "workspace_read",
        json!({"path":"products.txt"}),
        "r",
    )]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    approve(&mut store, &agent, first.action_id.as_deref().unwrap());
    let result = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(result.reason, "model_budget_exhausted");
    assert_eq!(store.model_calls(&agent).unwrap().len(), 1);
    let (_root, mut store, agent) = setup(2);
    let mut failing = Script::new(vec![]);
    let result = supervisor::run(&mut store, &agent, &mut failing, options())
        .await
        .unwrap();
    assert_eq!(result.reason, "model_outcome_unknown");
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
}

#[test]
fn supervisor_crash_fixture() {
    let Ok(db) = std::env::var("OLLO_SUPERVISOR_CRASH_DB") else {
        return;
    };
    let agent = std::env::var("OLLO_SUPERVISOR_CRASH_AGENT").unwrap();
    let mut store = Store::open(std::path::Path::new(&db)).unwrap();
    let mut model = Script::new(vec![tool(
        "workspace_read",
        json!({"path":"products.txt"}),
        "read-fixture",
    )]);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let result = runtime
        .block_on(supervisor::run(&mut store, &agent, &mut model, options()))
        .unwrap();
    assert_eq!(result.reason, "approval_required");
    std::fs::write(
        std::env::var("OLLO_SUPERVISOR_CRASH_READY").unwrap(),
        result.action_id.unwrap(),
    )
    .unwrap();
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn killed_supervisor_resumes_from_durable_approval_and_produces_report() {
    use std::{
        process::{Command, Stdio},
        time::Instant,
    };
    let (root, store, agent) = setup(5);
    let db = root.path().join("db");
    let ready = root.path().join("ready");
    drop(store);
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "supervisor_crash_fixture", "--nocapture"])
        .env("OLLO_SUPERVISOR_CRASH_DB", &db)
        .env("OLLO_SUPERVISOR_CRASH_AGENT", &agent)
        .env("OLLO_SUPERVISOR_CRASH_READY", &ready)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.exists() {
        if child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = child.kill();
            let out = child.wait_with_output().unwrap();
            panic!("fixture failed: {}", String::from_utf8_lossy(&out.stderr));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let first = std::fs::read_to_string(&ready).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    let mut store = Store::open(&db).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "awaiting_approval");
    approve(&mut store, &agent, &first);
    let mut model = Script::new(vec![
        tool(
            "workspace_write_new",
            json!({"path":"report.txt","content":"Alpha: developers, low. Beta: operators, medium. Gamma: enterprises, high."}),
            "write-fixture",
        ),
        final_reply(),
    ]);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let second = runtime
        .block_on(supervisor::run(&mut store, &agent, &mut model, options()))
        .unwrap();
    assert_eq!(second.reason, "approval_required");
    assert!(model.seen[0].last().unwrap()["content"]
        .as_str()
        .unwrap()
        .contains("Gamma"));
    approve(&mut store, &agent, second.action_id.as_deref().unwrap());
    let done = runtime
        .block_on(supervisor::run(&mut store, &agent, &mut model, options()))
        .unwrap();
    assert_eq!(done.reason, "review_required");
    assert_eq!(
        std::fs::read_to_string(root.path().join("ws/report.txt")).unwrap(),
        "Alpha: developers, low. Beta: operators, medium. Gamma: enterprises, high."
    );
    assert_eq!(
        store
            .events(&agent)
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "action_finished")
            .count(),
        2
    );
    assert_eq!(store.model_calls(&agent).unwrap().len(), 3);
}

#[tokio::test]
async fn step_limit_stops_after_one_approved_action() {
    let (_root, mut store, agent) = setup(3);
    let mut model = Script::new(vec![
        tool("workspace_read", json!({"path":"products.txt"}), "r"),
        final_reply(),
    ]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    approve(&mut store, &agent, first.action_id.as_deref().unwrap());
    let mut bounded = options();
    bounded.max_steps = 1;
    let result = supervisor::run(&mut store, &agent, &mut model, bounded)
        .await
        .unwrap();
    assert_eq!(result.reason, "step_limit");
    assert_eq!(result.state, "ready");
    assert_eq!(model.seen.len(), 1);
    let result = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(result.reason, "review_required");
    assert_eq!(model.seen.len(), 2);
}

#[tokio::test]
async fn a_due_timer_wakes_only_its_agent_and_reaches_context() {
    let (root, mut store, agent) = setup(2);
    let other_ws = root.path().join("other");
    std::fs::create_dir(&other_ws).unwrap();
    let other = store.create_agent("other", &other_ws).unwrap();
    let due = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        + 1;
    store.wait_until(&agent, due).unwrap();
    store.wait_until(&other, due).unwrap();
    let mut wait = options();
    wait.wait = true;
    wait.max_idle = Duration::from_secs(3);
    let mut model = Script::new(vec![final_reply()]);
    let result = supervisor::run(&mut store, &agent, &mut model, wait)
        .await
        .unwrap();
    assert_eq!(result.reason, "review_required");
    assert_eq!(store.inspect(&other).unwrap().state, "waiting_timer");
    assert!(model.seen[0].iter().any(|m| m["content"]
        .as_str()
        .is_some_and(|s| s.contains("timer_fired"))));
}

#[tokio::test]
async fn an_external_event_is_not_duplicated_after_a_completed_turn() {
    let (_root, mut store, agent) = setup(3);
    store.wait_event(&agent, "build.done").unwrap();
    store
        .signal(&agent, "build.done", json!({"fixture":42}))
        .unwrap();
    let mut model = Script::new(vec![
        tool("workspace_read", json!({"path":"products.txt"}), "r"),
        final_reply(),
    ]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    approve(&mut store, &agent, first.action_id.as_deref().unwrap());
    let final_result = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(final_result.reason, "review_required");
    assert_eq!(
        model.seen[1]
            .iter()
            .filter(|m| m["content"]
                .as_str()
                .is_some_and(|s| s.contains("build.done")))
            .count(),
        1
    );
}

#[tokio::test]
async fn unsupported_and_expired_actions_are_never_dispatched() {
    let (root, mut store, agent) = setup(2);
    store.grant(&agent, "unsupported.tool").unwrap();
    let action = store
        .propose(&agent, "unsupported.tool", json!({}))
        .unwrap();
    approve(&mut store, &agent, &action);
    let mut model = Script::new(vec![]);
    let result = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(result.reason, "unsupported_action");
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    assert!(model.seen.is_empty());
    drop(store);
    drop(root);
    let (root, mut store, agent) = setup(2);
    let mut model = Script::new(vec![tool(
        "workspace_read",
        json!({"path":"products.txt"}),
        "r",
    )]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    let action = first.action_id.unwrap();
    approve(&mut store, &agent, &action);
    let conn = rusqlite::Connection::open(root.path().join("db")).unwrap();
    conn.execute(
        "UPDATE approvals SET expires_at=1 WHERE action_id=?1",
        [&action],
    )
    .unwrap();
    drop(conn);
    let result = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(result.reason, "action_not_authorized");
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    assert_eq!(model.seen.len(), 1);
}

#[tokio::test]
async fn agent_can_schedule_and_resume_a_timer_when_granted() {
    let (_root, mut store, agent) = setup(3);
    store.grant(&agent, ollo::schedule::CAPABILITY).unwrap();
    let mut model = Script::new(vec![
        tool("schedule_timer", json!({"seconds":1}), "timer"),
        final_reply(),
    ]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(first.reason, "waiting_timer");
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "succeeded");
    let mut wait = options();
    wait.wait = true;
    wait.max_idle = Duration::from_secs(3);
    let done = supervisor::run(&mut store, &agent, &mut model, wait)
        .await
        .unwrap();
    assert_eq!(done.reason, "review_required");
    assert!(model.seen[1].iter().any(|m| m["content"]
        .as_str()
        .is_some_and(|s| s.contains("timer_fired"))));
    assert_eq!(
        store
            .events(&agent)
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "schedule_authorized")
            .count(),
        1
    );
}

#[tokio::test]
async fn agent_can_wait_for_a_named_event_with_scoped_grant() {
    let (root, mut store, agent) = setup(3);
    store.grant(&agent, ollo::schedule::CAPABILITY).unwrap();
    let mut model = Script::new(vec![
        tool("schedule_event", json!({"key":"build.ready"}), "wait"),
        final_reply(),
    ]);
    let first = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(first.reason, "waiting_event");
    drop(store);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "waiting_event");
    let db = root.path().join("db");
    let actor = agent.clone();
    let sender = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        ApprovalClient::open(&db)
            .unwrap()
            .signal(&actor, "build.ready", json!({"result":"ok"}))
            .unwrap();
    });
    let mut wait = options();
    wait.wait = true;
    let done = supervisor::run(&mut store, &agent, &mut model, wait)
        .await
        .unwrap();
    sender.join().unwrap();
    assert_eq!(done.reason, "review_required");
    assert!(model.seen[1].iter().any(|m| m["content"]
        .as_str()
        .is_some_and(|s| s.contains("build.ready") && s.contains("ok"))));
}

#[tokio::test]
async fn scheduler_rejects_ungranted_or_unbounded_requests() {
    for (granted, args) in [
        (false, json!({"seconds":1})),
        (true, json!({"seconds":0})),
        (true, json!({"seconds":604801})),
        (true, json!({"seconds":1,"extra":true})),
    ] {
        let (_root, mut store, agent) = setup(2);
        if granted {
            store.grant(&agent, ollo::schedule::CAPABILITY).unwrap();
        }
        let mut model = Script::new(vec![tool("schedule_timer", args, "timer")]);
        let result = supervisor::run(&mut store, &agent, &mut model, options())
            .await
            .unwrap();
        assert_eq!(result.reason, "review_required");
        assert!(store.actions(&agent).unwrap().is_empty());
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[tokio::test]
async fn worker_dispatch_requires_opt_in_and_exact_approval() {
    let (_root, mut store, agent) = setup(2);
    store.grant(&agent, "claux.worker").unwrap();
    let action = store.propose(&agent, "claux.worker", json!({})).unwrap();
    let mut model = Script::new(vec![]);
    let mut enabled = options();
    enabled.allow_workers = true;
    let pending = supervisor::run(&mut store, &agent, &mut model, enabled)
        .await
        .unwrap();
    assert_eq!(pending.reason, "approval_required");
    assert_eq!(pending.action_id.as_deref(), Some(action.as_str()));
    approve(&mut store, &agent, &action);
    let disabled = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(disabled.reason, "unsupported_action");
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    assert!(supervisor::run(&mut store, &agent, &mut model, enabled)
        .await
        .is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    assert!(model.seen.is_empty());
}

#[tokio::test]
async fn worker_request_snapshots_operator_template_and_survives_restart() {
    let (root, mut store, agent) = setup(3);
    store.grant(&agent, "claux.worker").unwrap();
    let template = json!({"claux_path":"/operator/claux", "claux_sha256":"pinned", "prompt":"operator placeholder", "max_model_calls":2});
    let mut model = Script::new(vec![tool(
        "request_worker",
        json!({"prompt":"Inspect the provider"}),
        "worker",
    )]);
    let opts = Options {
        worker_template: Some(&template),
        allow_workers: true,
        ..options()
    };
    let first = supervisor::run(&mut store, &agent, &mut model, opts)
        .await
        .unwrap();
    assert_eq!(first.reason, "approval_required");
    let action = first.action_id.unwrap();
    let saved = store.actions(&agent).unwrap().pop().unwrap();
    assert_eq!(saved["args"]["prompt"], "Inspect the provider");
    assert_eq!(saved["args"]["claux_path"], "/operator/claux");
    assert_eq!(saved["args"]["max_model_calls"], 2);
    assert_eq!(saved["tool"], "claux.worker");
    let model_calls = store.model_calls(&agent).unwrap();
    assert_eq!(
        model_calls[0]["response"]["tool_calls"][0]["arguments"],
        json!({"prompt":"Inspect the provider"})
    );
    drop(store);
    let mut store = Store::open(&root.path().join("db")).unwrap();
    assert_eq!(store.actions(&agent).unwrap()[0]["args"], saved["args"]);
    let pending = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(pending.reason, "approval_required");
    assert_eq!(pending.action_id.as_deref(), Some(action.as_str()));
    approve(&mut store, &agent, &action);
    let disabled = supervisor::run(&mut store, &agent, &mut model, options())
        .await
        .unwrap();
    assert_eq!(disabled.reason, "unsupported_action");
}

#[tokio::test]
async fn worker_request_rejects_forged_settings_missing_authority_and_bad_prompts() {
    for (grant, template_enabled, allow, args) in [
        (
            true,
            true,
            true,
            json!({"prompt":"do it", "claux_path":"/evil"}),
        ),
        (true, true, true, json!({"prompt":"   "})),
        (true, true, true, json!({"prompt":"x".repeat(8193)})),
        (false, true, true, json!({"prompt":"do it"})),
        (true, false, true, json!({"prompt":"do it"})),
        (true, true, false, json!({"prompt":"do it"})),
    ] {
        let (_root, mut store, agent) = setup(2);
        if grant {
            store.grant(&agent, "claux.worker").unwrap();
        }
        let template = json!({"claux_path":"/operator/claux", "prompt":"placeholder"});
        let mut model = Script::new(vec![tool("request_worker", args, "worker")]);
        let opts = Options {
            worker_template: if template_enabled {
                Some(&template)
            } else {
                None
            },
            allow_workers: allow,
            ..options()
        };
        let result = supervisor::run(&mut store, &agent, &mut model, opts)
            .await
            .unwrap();
        assert_eq!(result.reason, "review_required");
        assert!(store.actions(&agent).unwrap().is_empty());
    }
}
