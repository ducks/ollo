use serde_json::{json, Value};
use std::{fs, process::Command};

fn cli(db: &std::path::Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_ollo"))
        .arg("--db")
        .arg(db)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
#[test]
fn operator_can_grant_approve_and_run_local_capability() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    fs::create_dir(&workspace).unwrap();
    let db = root.path().join("state.db");
    let agent = cli(
        &db,
        &[
            "create",
            "--objective",
            "analyze",
            "--workspace",
            workspace.to_str().unwrap(),
        ],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    cli(&db, &["grant", &agent, "--tool", "text.report"]);
    let op = cli(
        &db,
        &[
            "capability-request",
            &agent,
            "--request-key",
            "demo",
            "--text",
            "hello world",
        ],
    );
    let action = op["action_id"].as_str().unwrap();
    let actions = cli(&db, &["actions", &agent]);
    let hash = actions[0]["action_hash"].as_str().unwrap();
    cli(
        &db,
        &[
            "approve",
            &agent,
            action,
            "--action-hash",
            hash,
            "--expires-at",
            "4102444800",
        ],
    );
    let result = cli(&db, &["capability-execute", &agent, action]);
    assert_eq!(result, json!({"words":2,"unicode_scalars":11}));
    let repeated = cli(
        &db,
        &[
            "capability-request",
            &agent,
            "--request-key",
            "demo",
            "--text",
            "hello world",
        ],
    );
    assert_eq!(repeated["action_id"], action);
    assert_eq!(repeated["reused"], true);
}

#[cfg(unix)]
#[test]
fn operator_can_approve_and_read_a_workspace_file() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    fs::create_dir(&workspace).unwrap();
    fs::write(workspace.join("notes.txt"), "local fixture").unwrap();
    let db = root.path().join("state.db");
    let agent = cli(
        &db,
        &[
            "create",
            "--objective",
            "read",
            "--workspace",
            workspace.to_str().unwrap(),
        ],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    cli(&db, &["grant", &agent, "--tool", "workspace.read"]);
    let requested = cli(
        &db,
        &["workspace-read-request", &agent, "--path", "notes.txt"],
    );
    let action = requested["action_id"].as_str().unwrap();
    let actions = cli(&db, &["actions", &agent]);
    let hash = actions[0]["action_hash"].as_str().unwrap();
    cli(
        &db,
        &[
            "approve",
            &agent,
            action,
            "--action-hash",
            hash,
            "--expires-at",
            "4102444800",
        ],
    );
    assert_eq!(
        cli(&db, &["workspace-read-execute", &agent, action])["content"],
        "local fixture"
    );
}

#[cfg(unix)]
#[test]
fn operator_can_create_but_not_overwrite_a_workspace_file() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    fs::create_dir(&workspace).unwrap();
    let db = root.path().join("state.db");
    let agent = cli(
        &db,
        &[
            "create",
            "--objective",
            "write",
            "--workspace",
            workspace.to_str().unwrap(),
        ],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    cli(&db, &["grant", &agent, "--tool", "workspace.write_new"]);
    let requested = cli(
        &db,
        &[
            "workspace-write-new-request",
            &agent,
            "--path",
            "report.txt",
            "--content",
            "Hello!",
        ],
    );
    let action = requested["action_id"].as_str().unwrap();
    let actions = cli(&db, &["actions", &agent]);
    let hash = actions[0]["action_hash"].as_str().unwrap();
    cli(
        &db,
        &[
            "approve",
            &agent,
            action,
            "--action-hash",
            hash,
            "--expires-at",
            "4102444800",
        ],
    );
    let written = cli(&db, &["workspace-write-new-execute", &agent, action]);
    assert_eq!(written["bytes"], 6);
    assert_eq!(
        fs::read_to_string(workspace.join("report.txt")).unwrap(),
        "Hello!"
    );
}
