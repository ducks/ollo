use ollo::{
    capability::{Registry, CAPABILITY},
    store::Store,
};
use serde_json::Value;
use std::fs;

fn setup() -> (tempfile::TempDir, Store, String) {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    fs::create_dir(&work).unwrap();
    let mut store = Store::open(&root.path().join("state.db")).unwrap();
    let agent = store.create_agent("analyze", &work).unwrap();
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
#[test]
fn selects_available_provider_and_journals_evidence() {
    let (_root, mut store, agent) = setup();
    let mut registry = Registry::default();
    registry.set_available("local.split.v1", false).unwrap();
    store.grant(&agent, CAPABILITY).unwrap();
    let operation = store
        .request_report(&agent, "request-1", "hello  世界\nagain", &registry)
        .unwrap();
    assert_eq!(operation.provider, "local.scan.v1");
    approve(&mut store, &agent, &operation.action_id);
    let result = store
        .execute_report(&agent, &operation.action_id, &registry)
        .unwrap();
    assert_eq!(result.words, 3);
    assert_eq!(result.unicode_scalars, 15);
    let record = &store.actions(&agent).unwrap()[0];
    assert_eq!(record["status"], "succeeded");
    let evidence: Value = serde_json::from_str(record["outcome"].as_str().unwrap()).unwrap();
    assert_eq!(evidence["evidence"]["provider"], "local.scan.v1");
    let kinds: Vec<String> = store
        .events(&agent)
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap().to_owned())
        .collect();
    assert!(kinds.contains(&"capability_requested".into()));
    assert!(kinds.contains(&"action_started".into()));
    assert!(kinds.contains(&"action_finished".into()));
}
#[test]
fn duplicate_requests_are_idempotent_and_inputs_are_bound() {
    let (_root, mut store, agent) = setup();
    let registry = Registry::default();
    let first = store
        .request_report(&agent, "same-key", "hello", &registry)
        .unwrap();
    let second = store
        .request_report(&agent, "same-key", "hello", &registry)
        .unwrap();
    assert!(second.reused);
    assert_eq!(first.action_id, second.action_id);
    assert!(store
        .request_report(&agent, "same-key", "different", &registry)
        .is_err());
    assert_eq!(store.actions(&agent).unwrap().len(), 1);
}
#[test]
fn requires_capability_and_approval() {
    let (_root, mut store, agent) = setup();
    let registry = Registry::default();
    let op = store
        .request_report(&agent, "key", "hello", &registry)
        .unwrap();
    assert!(store
        .execute_report(&agent, &op.action_id, &registry)
        .is_err());
    approve(&mut store, &agent, &op.action_id);
    assert!(store
        .execute_report(&agent, &op.action_id, &registry)
        .is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
}
#[test]
fn unavailability_never_causes_post_approval_rerouting() {
    let (_root, mut store, agent) = setup();
    let mut registry = Registry::default();
    store.grant(&agent, CAPABILITY).unwrap();
    let op = store
        .request_report(&agent, "key", "hello", &registry)
        .unwrap();
    approve(&mut store, &agent, &op.action_id);
    registry.set_available("local.split.v1", false).unwrap();
    assert!(store
        .execute_report(&agent, &op.action_id, &registry)
        .is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    assert_eq!(
        store
            .request_report(&agent, "key", "hello", &registry)
            .unwrap()
            .provider,
        "local.split.v1"
    );
    registry.set_available("local.scan.v1", false).unwrap();
    let other = store.request_report(&agent, "new", "hello", &registry);
    assert!(other.is_err());
}
#[test]
fn interrupted_dispatch_requires_reconciliation_without_retry() {
    let (root, mut store, agent) = setup();
    let registry = Registry::default();
    store.grant(&agent, CAPABILITY).unwrap();
    let op = store
        .request_report(&agent, "key", "hello", &registry)
        .unwrap();
    approve(&mut store, &agent, &op.action_id);
    store.claim_action(&agent, &op.action_id).unwrap();
    drop(store);
    let mut store = Store::open(&root.path().join("state.db")).unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert!(store
        .execute_report(&agent, &op.action_id, &registry)
        .is_err());
    assert_eq!(
        store
            .request_report(&agent, "key", "hello", &registry)
            .unwrap()
            .action_id,
        op.action_id
    );
    store
        .reconcile(&agent, &op.action_id, "not_applied", "confirmed no result")
        .unwrap();
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "not_applied");
    assert!(store
        .execute_report(&agent, &op.action_id, &registry)
        .is_err());
}
#[test]
fn two_providers_have_equivalent_unicode_semantics() {
    let (_a, mut first, agent_a) = setup();
    let (_b, mut second, agent_b) = setup();
    let a = Registry::default();
    let mut b = Registry::default();
    b.set_available("local.split.v1", false).unwrap();
    for (store, agent, registry) in [(&mut first, &agent_a, &a), (&mut second, &agent_b, &b)] {
        store.grant(agent, CAPABILITY).unwrap();
        let op = store
            .request_report(agent, "k", "  🦆\tnaïve\u{2003}文字 ", registry)
            .unwrap();
        approve(store, agent, &op.action_id);
        let report = store
            .execute_report(agent, &op.action_id, registry)
            .unwrap();
        assert_eq!(report.words, 3);
        assert_eq!(report.unicode_scalars, 13);
    }
}

struct FailingProvider;
impl ollo::capability::ReportProvider for FailingProvider {
    fn id(&self) -> &'static str {
        "fixture.failure.v1"
    }
    fn report(&self, _text: &str) -> anyhow::Result<ollo::capability::TextReport> {
        anyhow::bail!("synthetic failure")
    }
}
#[test]
fn provider_failure_marks_only_its_operation_uncertain() {
    let (root, mut store, first) = setup();
    let second_work = root.path().join("second");
    fs::create_dir(&second_work).unwrap();
    let second = store.create_agent("other", &second_work).unwrap();
    let failing = Registry::from_providers(vec![Box::new(FailingProvider)]).unwrap();
    let ordinary = Registry::default();
    store.grant(&first, CAPABILITY).unwrap();
    store.grant(&second, CAPABILITY).unwrap();
    let failed = store.request_report(&first, "a", "x", &failing).unwrap();
    let ongoing = store.request_report(&second, "b", "y", &ordinary).unwrap();
    approve(&mut store, &first, &failed.action_id);
    approve(&mut store, &second, &ongoing.action_id);
    store.claim_action(&second, &ongoing.action_id).unwrap();
    assert!(store
        .execute_report(&first, &failed.action_id, &failing)
        .is_err());
    assert_eq!(store.inspect(&first).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store.actions(&first).unwrap()[0]["status"],
        "outcome_unknown"
    );
    assert_eq!(store.inspect(&second).unwrap().state, "running");
    assert_eq!(store.actions(&second).unwrap()[0]["status"], "started");
}
