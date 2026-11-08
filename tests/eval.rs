use std::process::Command;
#[test]
fn smoke_suite_checks_real_runtime_artifacts_in_a_fresh_workspace() {
    let report = ollo::eval::run("smoke");
    assert_eq!(report.status, "passed", "{:?}", report.error);
    assert!(report.checks.iter().all(|c| c.passed));
    assert_eq!(report.model_kind, "scripted_fixture");
    assert_eq!(report.model_calls, 3);
    assert!(report.reported_tokens.is_none());
    assert!(report.cost_usd.is_none());
}
#[test]
fn unknown_suites_fail_without_touching_operator_database() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("state.db");
    let output = Command::new(env!("CARGO_BIN_EXE_ollo"))
        .arg("--db")
        .arg(&db)
        .args(["eval", "run", "--suite", "missing"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "error");
    assert!(!db.exists());
}
