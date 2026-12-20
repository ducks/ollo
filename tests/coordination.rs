#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use ollo::{
    coordination::{run, Spec},
    provider::{ModelReply, ProviderConfig, ToolCall},
    store::Store,
    supervisor::ModelDriver,
};
use serde_json::{json, Value};
use std::{future::Future, pin::Pin};

struct Decision(&'static str, Value, usize);
impl ModelDriver for Decision {
    fn complete<'a>(
        &'a mut self,
        _: &'a ProviderConfig,
        _: &'a [Value],
        tools: &'a [Value],
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<ModelReply>> + 'a>> {
        self.2 += 1;
        assert!(!tools.is_empty());
        Box::pin(async move {
            Ok(ModelReply {
                model: Some("fixture".into()),
                content: None,
                finish_reason: Some("tool_calls".into()),
                usage: Some(json!({"total_tokens":5,"cost":0.25})),
                tool_calls: vec![ToolCall {
                    id: "decision".into(),
                    name: self.0.into(),
                    arguments: self.1.clone(),
                }],
            })
        })
    }
}

fn config() -> ProviderConfig {
    ProviderConfig {
        endpoint: "http://127.0.0.1:8080/v1/chat/completions".into(),
        model: "fixture".into(),
        credential_env: None,
        max_output_tokens: 128,
        timeout_seconds: 1,
    }
}
fn fixture() -> (tempfile::TempDir, Store, String, Spec) {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let mut store = Store::open(&root.path().join("state.db")).unwrap();
    let id = store.create_agent("task", &work).unwrap();
    for tool in [
        "workspace.read",
        "claux.worker",
        "worker.patch_apply",
        "worker.patch_verify",
        "worker.patch_promote",
    ] {
        store.grant(&id, tool).unwrap();
    }
    store.configure_provider(&id, &config(), 5).unwrap();
    let spec=serde_json::from_value(json!({
        "target":"src/lib.rs","repo":root.path(),"base":"base","branch":"feature/review","subject":"Test",
        "checkouts":[root.path().join("copy")],
        "verification":{"files":{"src/lib.rs":"base"},"test":"contract","registry":"/registry","toolchain":"/toolchain","cgroup_parent":"/cg"},
        "worker":{"claux_path":"/claux","claux_sha256":"hash","gate_path":"/gate","gate_sha256":"hash","cgroup_parent":"/cg","prompt":"placeholder","timeout_seconds":10,"memory_bytes":10000,"max_processes":10,"cpu_quota_us":1000,"max_model_calls":1,"max_gate_calls":1}
    })).unwrap();
    (root, store, id, spec)
}

#[tokio::test]
async fn seeded_read_requires_approval_and_pins_the_candidate_without_model_calls() {
    let (root, mut store, id, mut spec) = fixture();
    spec.initial_candidate = Some(ollo::coordination::Candidate {
        prompt: "Return the supplied edit".into(),
        result_sha256: "a".repeat(64),
    });
    let mut model = Decision("request_repair", json!({}), 0);
    assert!(run(&mut store, &id, &spec, &mut model).await.is_err());
    spec.checkouts.push(root.path().join("second"));
    let first = run(&mut store, &id, &spec, &mut model).await.unwrap();
    assert_eq!(first["reason"], "approval_required");
    assert_eq!(first["pending"]["tool"], "workspace.read");
    assert_eq!(first["metrics"]["initial_proposals"], 1);
    assert_eq!(
        run(&mut store, &id, &spec, &mut model).await.unwrap(),
        first
    );
    spec.initial_candidate.as_mut().unwrap().result_sha256 = "b".repeat(64);
    assert!(run(&mut store, &id, &spec, &mut model).await.is_err());
    assert_eq!(model.2, 0);
}

#[tokio::test]
async fn restart_preserves_approval_and_denial_is_terminal() {
    let (root, mut store, id, mut spec) = fixture();
    let mut model = Decision("read_target", json!({}), 0);
    let first = run(&mut store, &id, &spec, &mut model).await.unwrap();
    assert_eq!(first["reason"], "approval_required");
    assert_eq!(first["metrics"]["reported_tokens"], 5);
    assert_eq!(first["metrics"]["cost_usd"], 0.25);
    drop(store);
    let mut store = Store::open(&root.path().join("state.db")).unwrap();
    assert_eq!(
        run(&mut store, &id, &spec, &mut model).await.unwrap(),
        first
    );
    spec.branch = "feature/changed".into();
    assert!(run(&mut store, &id, &spec, &mut model).await.is_err());
    spec.branch = "feature/review".into();
    let a = &first["pending"];
    store
        .decide(
            &id,
            a["id"].as_str().unwrap(),
            a["action_hash"].as_str().unwrap(),
            false,
            0,
        )
        .unwrap();
    let denied = run(&mut store, &id, &spec, &mut model).await.unwrap();
    assert_eq!(denied["reason"], "denied");
    assert_eq!(denied["metrics"]["denials"], 1);
    assert_eq!(denied["metrics"]["interventions"], 0);
    assert_eq!(model.2, 1);
    store.configure_provider(&id, &config(), 6).unwrap();
    assert!(run(&mut store, &id, &spec, &mut model).await.is_err());
}
#[tokio::test]
async fn model_cannot_select_paths_change_limits_or_skip_evidence() {
    for (name, args) in [
        ("read_target", json!({"path":"other"})),
        (
            "request_worker",
            json!({"prompt":"do this","max_model_calls":90}),
        ),
        ("promote_edit", json!({})),
        ("verify_edit", json!({})),
        ("apply_edit", json!({})),
    ] {
        let (_root, mut store, id, spec) = fixture();
        let mut model = Decision(name, args, 0);
        let report = run(&mut store, &id, &spec, &mut model).await.unwrap();
        assert_eq!(report["reason"], "review_required");
        assert_eq!(report["metrics"]["rejected_decisions"], 1);
        assert!(store.actions(&id).unwrap().is_empty());
    }
}

#[tokio::test]
async fn only_worker_prompt_can_vary() {
    let (_root, mut store, id, spec) = fixture();
    let mut model = Decision("request_worker", json!({"prompt":"check task"}), 0);
    let report = run(&mut store, &id, &spec, &mut model).await.unwrap();
    let mut expected = serde_json::to_value(&spec.worker).unwrap();
    expected["prompt"] = json!("check task");
    assert_eq!(report["pending"]["args"], expected);
    assert_eq!(report["metrics"]["approvals"], 0);
    assert_eq!(report["objective_completed"], false);
}

#[tokio::test]
async fn deterministic_patch_steps_are_opt_in_and_do_not_choose_a_worker_or_read() {
    let (_root, mut store, id, mut spec) = fixture();
    assert!(!spec.deterministic_patch_steps);
    assert!(serde_json::to_value(&spec)
        .unwrap()
        .get("deterministic_patch_steps")
        .is_none());
    spec.deterministic_patch_steps = true;
    let mut model = Decision("read_target", json!({}), 0);
    let first = run(&mut store, &id, &spec, &mut model).await.unwrap();
    assert_eq!(model.2, 1);
    assert_eq!(first["metrics"]["patch_proposals"], 0);
    assert_eq!(first["pending"]["tool"], "workspace.read");
    assert_eq!(first["reason"], "approval_required");
    spec.deterministic_patch_steps = false;
    assert!(run(&mut store, &id, &spec, &mut model).await.is_err());
}
