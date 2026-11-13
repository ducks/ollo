#![cfg(unix)]
use ollo::{store::Store, workspace::READ_TOOL};
use std::{
    fs,
    os::unix::fs::{symlink, PermissionsExt},
};

fn setup() -> (tempfile::TempDir, Store, String) {
    let root = tempfile::tempdir().unwrap();
    let work = root.path().join("work");
    fs::create_dir(&work).unwrap();
    let mut store = Store::open(&root.path().join("state.db")).unwrap();
    let agent = store.create_agent("read", &work).unwrap();
    (root, store, agent)
}
fn approve(store: &mut Store, agent: &str, action: &str) {
    let h = store
        .actions(agent)
        .unwrap()
        .into_iter()
        .find(|a| a["id"] == action)
        .unwrap()["action_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    store.decide(agent, action, &h, true, i64::MAX).unwrap();
}
#[test]
fn reads_only_with_grant_and_exact_approval_and_records_result() {
    let (root, mut store, agent) = setup();
    fs::write(root.path().join("work/file.txt"), "hello 🦆").unwrap();
    store.grant(&agent, READ_TOOL).unwrap();
    let action = store.request_workspace_read(&agent, "file.txt").unwrap();
    assert!(store.execute_workspace_read(&agent, &action).is_err());
    approve(&mut store, &agent, &action);
    let value = store.execute_workspace_read(&agent, &action).unwrap();
    assert_eq!(value.content, "hello 🦆");
    assert_eq!(value.bytes, 10);
    let records = store.actions(&agent).unwrap();
    assert_eq!(records[0]["status"], "succeeded");
    assert!(records[0]["outcome"].as_str().unwrap().contains("hello"));
    assert!(store.execute_workspace_read(&agent, &action).is_err());
}

#[test]
fn directory_listing_is_bounded_approved_and_does_not_follow_symlinks() {
    use ollo::workspace::{LIST_TOOL, MAX_LIST_ENTRIES};
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    fs::create_dir(work.join("src")).unwrap();
    fs::write(work.join("README.md"), "hi").unwrap();
    symlink(root.path(), work.join("outside")).unwrap();
    assert!(store.request_workspace_list(&agent, "../outside").is_err());
    let denied = store.request_workspace_list(&agent, ".").unwrap();
    approve(&mut store, &agent, &denied);
    assert!(store.execute_workspace_list(&agent, &denied).is_err());
    store.abandon(&agent, &denied).unwrap();
    store.grant(&agent, LIST_TOOL).unwrap();
    let action = store.request_workspace_list(&agent, ".").unwrap();
    assert!(store.execute_workspace_list(&agent, &action).is_err());
    approve(&mut store, &agent, &action);
    let result = store.execute_workspace_list(&agent, &action).unwrap();
    assert!(!result.truncated);
    assert_eq!(
        result
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.kind))
            .collect::<Vec<_>>(),
        vec![
            ("README.md", "file"),
            ("outside", "symlink"),
            ("src", "directory")
        ]
    );
    let escape = store.request_workspace_list(&agent, "outside").unwrap();
    approve(&mut store, &agent, &escape);
    assert!(store.execute_workspace_list(&agent, &escape).is_err());
    assert_eq!(
        store.actions(&agent).unwrap().last().unwrap()["status"],
        "failed_known"
    );
    for i in 0..(MAX_LIST_ENTRIES + 1) {
        fs::write(work.join("src").join(format!("entry-{i:03}")), "").unwrap();
    }
    let many = store.request_workspace_list(&agent, "src").unwrap();
    approve(&mut store, &agent, &many);
    let result = store.execute_workspace_list(&agent, &many).unwrap();
    assert_eq!(result.entries.len(), MAX_LIST_ENTRIES);
    assert!(result.truncated);
}
#[test]
fn approval_does_not_grant_read_capability() {
    let (root, mut store, agent) = setup();
    fs::write(root.path().join("work/file"), "x").unwrap();
    let a = store.request_workspace_read(&agent, "file").unwrap();
    approve(&mut store, &agent, &a);
    assert!(store.execute_workspace_read(&agent, &a).is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
}
#[test]
fn rejects_traversal_symlinks_hardlinks_and_large_files() {
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    fs::write(root.path().join("outside"), "secret").unwrap();
    symlink(root.path().join("outside"), work.join("link")).unwrap();
    fs::create_dir(work.join("inside")).unwrap();
    symlink(root.path(), work.join("inside/escape")).unwrap();
    fs::hard_link(root.path().join("outside"), work.join("hardlink")).unwrap();
    let fifo = work.join("fifo");
    assert!(std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    fs::write(work.join("huge"), vec![b'x'; 8193]).unwrap();
    for path in ["../outside", "/etc/passwd", "."] {
        assert!(
            store.request_workspace_read(&agent, path).is_err(),
            "{path}"
        );
    }
    store.grant(&agent, READ_TOOL).unwrap();
    for path in ["link", "inside/escape/outside", "hardlink", "fifo", "huge"] {
        let action = store.request_workspace_read(&agent, path).unwrap();
        approve(&mut store, &agent, &action);
        assert!(
            store.execute_workspace_read(&agent, &action).is_err(),
            "{path}"
        );
        assert_eq!(
            store.actions(&agent).unwrap().last().unwrap()["status"],
            "failed_known"
        );
    }
}
#[test]
fn detects_workspace_replacement_and_protects_database() {
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    fs::write(work.join("file"), "original").unwrap();
    store.grant(&agent, READ_TOOL).unwrap();
    let action = store.request_workspace_read(&agent, "file").unwrap();
    approve(&mut store, &agent, &action);
    fs::rename(&work, root.path().join("old")).unwrap();
    fs::create_dir(&work).unwrap();
    fs::write(work.join("file"), "replacement").unwrap();
    assert!(store.execute_workspace_read(&agent, &action).is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "failed_known");
    store.pin_workspace(&agent).unwrap();
    let action = store.request_workspace_read(&agent, "file").unwrap();
    approve(&mut store, &agent, &action);
    assert_eq!(
        store
            .execute_workspace_read(&agent, &action)
            .unwrap()
            .content,
        "replacement"
    );
    let other = tempfile::tempdir().unwrap();
    let mut inside = Store::open(&other.path().join("inside.db")).unwrap();
    assert!(inside.create_agent("oops", other.path()).is_err());
    let mode = fs::metadata(root.path().join("state.db"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0);
}

#[test]
fn database_aliases_cannot_bypass_process_lock() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("state.db");
    let alias = root.path().join("alias.db");
    let store = Store::open(&db).unwrap();
    symlink(&db, &alias).unwrap();
    assert!(Store::open(&alias).is_err());
    drop(store);
    let store = Store::open(&alias).unwrap();
    assert!(Store::open(&db).is_err());
    drop(store);
    let hard = root.path().join("hard.db");
    fs::hard_link(&db, &hard).unwrap();
    assert!(Store::open(&db).is_err());
    assert!(Store::open(&hard).is_err());
}

#[test]
fn legacy_agent_requires_explicit_workspace_binding_after_migration() {
    let (root, mut store, agent) = setup();
    fs::write(root.path().join("work/file"), "legacy").unwrap();
    store.grant(&agent, READ_TOOL).unwrap();
    drop(store);
    let db = root.path().join("state.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("DROP TABLE agent_pauses; DROP TABLE claux_child_requests; ALTER TABLE model_calls DROP COLUMN action_id; ALTER TABLE model_calls DROP COLUMN kind; ALTER TABLE agents DROP COLUMN workspace_device; ALTER TABLE agents DROP COLUMN workspace_inode; PRAGMA user_version=5;").unwrap();
    drop(conn);
    let mut store = Store::open(&db).unwrap();
    let action = store.request_workspace_read(&agent, "file").unwrap();
    approve(&mut store, &agent, &action);
    assert!(store.execute_workspace_read(&agent, &action).is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "approved");
    store.abandon(&agent, &action).unwrap();
    store.pin_workspace(&agent).unwrap();
    let action = store.request_workspace_read(&agent, "file").unwrap();
    approve(&mut store, &agent, &action);
    assert_eq!(
        store
            .execute_workspace_read(&agent, &action)
            .unwrap()
            .content,
        "legacy"
    );
}

#[test]
fn write_new_requires_grant_and_approval_and_records_checksum() {
    use ollo::workspace::WRITE_NEW_TOOL;
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    store.grant(&agent, WRITE_NEW_TOOL).unwrap();
    let action = store
        .request_workspace_write_new(&agent, "report.txt", "hello 🦆")
        .unwrap();
    assert!(store.execute_workspace_write_new(&agent, &action).is_err());
    approve(&mut store, &agent, &action);
    let result = store.execute_workspace_write_new(&agent, &action).unwrap();
    assert_eq!(result.bytes, 10);
    assert_eq!(result.sha256.len(), 64);
    assert_eq!(
        fs::read_to_string(work.join("report.txt")).unwrap(),
        "hello 🦆"
    );
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "succeeded");
    assert!(store.execute_workspace_write_new(&agent, &action).is_err());
    assert!(!work.join(format!(".ollo-write-{action}")).exists());
}

#[test]
fn write_new_rejects_unauthorized_unsafe_and_existing_paths() {
    use ollo::workspace::WRITE_NEW_TOOL;
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    fs::write(work.join("existing"), "original").unwrap();
    assert!(store
        .request_workspace_write_new(&agent, "../outside", "oops")
        .is_err());
    assert!(store
        .request_workspace_write_new(&agent, "too-big", &"x".repeat(8193))
        .is_err());
    let ungranted = store
        .request_workspace_write_new(&agent, "file", "hello")
        .unwrap();
    approve(&mut store, &agent, &ungranted);
    assert!(store
        .execute_workspace_write_new(&agent, &ungranted)
        .is_err());
    assert!(!work.join("file").exists());
    store.abandon(&agent, &ungranted).unwrap();
    store.grant(&agent, WRITE_NEW_TOOL).unwrap();
    let action = store
        .request_workspace_write_new(&agent, "existing", "replacement")
        .unwrap();
    approve(&mut store, &agent, &action);
    assert!(store.execute_workspace_write_new(&agent, &action).is_err());
    assert_eq!(
        fs::read_to_string(work.join("existing")).unwrap(),
        "original"
    );
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store.actions(&agent).unwrap().last().unwrap()["status"],
        "outcome_unknown"
    );
    assert!(store.execute_workspace_write_new(&agent, &action).is_err());
}

#[test]
fn write_new_does_not_escape_through_intermediate_symlinks() {
    use ollo::workspace::WRITE_NEW_TOOL;
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    let outside = root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, work.join("escape")).unwrap();
    store.grant(&agent, WRITE_NEW_TOOL).unwrap();
    let action = store
        .request_workspace_write_new(&agent, "escape/created", "no")
        .unwrap();
    approve(&mut store, &agent, &action);
    assert!(store.execute_workspace_write_new(&agent, &action).is_err());
    assert!(!outside.join("created").exists());
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
}

#[test]
fn write_new_supports_existing_subdirectories_without_following_destination_symlinks() {
    use ollo::workspace::WRITE_NEW_TOOL;
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    fs::create_dir(work.join("sub")).unwrap();
    fs::write(root.path().join("outside"), "preserve").unwrap();
    symlink(root.path().join("outside"), work.join("sub/existing")).unwrap();
    store.grant(&agent, WRITE_NEW_TOOL).unwrap();
    let good = store
        .request_workspace_write_new(&agent, "sub/report", "content")
        .unwrap();
    approve(&mut store, &agent, &good);
    store.execute_workspace_write_new(&agent, &good).unwrap();
    assert_eq!(
        fs::read_to_string(work.join("sub/report")).unwrap(),
        "content"
    );
    let bad = store
        .request_workspace_write_new(&agent, "sub/existing", "bad")
        .unwrap();
    approve(&mut store, &agent, &bad);
    assert!(store.execute_workspace_write_new(&agent, &bad).is_err());
    assert_eq!(
        fs::read_to_string(root.path().join("outside")).unwrap(),
        "preserve"
    );
}

#[test]
fn interrupted_workspace_write_is_not_replayed_after_restart() {
    use ollo::workspace::WRITE_NEW_TOOL;
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    store.grant(&agent, WRITE_NEW_TOOL).unwrap();
    let action = store
        .request_workspace_write_new(&agent, "result.txt", "original")
        .unwrap();
    approve(&mut store, &agent, &action);
    // Simulate the crash window after dispatch and the file effect, before the journal commit.
    store.claim_action(&agent, &action).unwrap();
    fs::write(work.join("result.txt"), "original").unwrap();
    drop(store);
    let mut store = Store::open(&root.path().join("state.db")).unwrap();
    assert_eq!(
        store.actions(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
    assert!(store.execute_workspace_write_new(&agent, &action).is_err());
    assert_eq!(
        fs::read_to_string(work.join("result.txt")).unwrap(),
        "original"
    );
    store
        .reconcile(&agent, &action, "applied", "verified result file")
        .unwrap();
    assert!(store.execute_workspace_write_new(&agent, &action).is_err());
}

#[test]
fn inspection_reports_uncertain_write_without_resolving_it() {
    use ollo::workspace::WRITE_NEW_TOOL;
    let (root, mut store, agent) = setup();
    let work = root.path().join("work");
    store.grant(&agent, WRITE_NEW_TOOL).unwrap();
    let action = store
        .request_workspace_write_new(&agent, "result", "expected")
        .unwrap();
    assert!(store.inspect_workspace_write(&agent, &action).is_err());
    approve(&mut store, &agent, &action);
    store.claim_action(&agent, &action).unwrap();
    fs::write(work.join("result"), "expected").unwrap();
    fs::hard_link(
        work.join("result"),
        work.join(format!(".ollo-write-{action}")),
    )
    .unwrap();
    drop(store);
    let store = Store::open(&root.path().join("state.db")).unwrap();
    let observation = store.inspect_workspace_write(&agent, &action).unwrap();
    assert!(observation.same_file);
    assert_eq!(
        observation.destination.matches_requested_content,
        Some(true)
    );
    assert_eq!(observation.staging.links, Some(2));
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    fs::remove_file(work.join("result")).unwrap();
    fs::write(work.join("result"), "different").unwrap();
    let observation = store.inspect_workspace_write(&agent, &action).unwrap();
    assert!(!observation.same_file);
    assert_eq!(
        observation.destination.matches_requested_content,
        Some(false)
    );
    fs::remove_file(work.join("result")).unwrap();
    symlink(root.path().join("state.db"), work.join("result")).unwrap();
    assert!(store.inspect_workspace_write(&agent, &action).is_err());
}

#[test]
fn live_write_reconciliation_requires_pause_and_cannot_reconcile_other_tools() {
    use ollo::{store::ApprovalClient, workspace::WRITE_NEW_TOOL};
    let (root, mut store, agent) = setup();
    store.grant(&agent, WRITE_NEW_TOOL).unwrap();
    let action = store
        .request_workspace_write_new(&agent, "result", "data")
        .unwrap();
    approve(&mut store, &agent, &action);
    store.claim_action(&agent, &action).unwrap();
    drop(store);
    let store = Store::open(&root.path().join("state.db")).unwrap();
    let mut client = ApprovalClient::open(&root.path().join("state.db")).unwrap();
    assert!(client
        .reconcile_workspace_write(&agent, &action, "applied", "checked")
        .is_err());
    client.set_dispatch_paused(&agent, true).unwrap();
    assert!(client
        .reconcile_workspace_write(&agent, &action, "applied", " ")
        .is_err());
    assert!(client
        .reconcile_workspace_write(&agent, &action, "invalid", "checked")
        .is_err());
    assert!(client
        .reconcile_workspace_write(&agent, "wrong", "applied", "checked")
        .is_err());
    client
        .reconcile_workspace_write(&agent, &action, "not_applied", "destination absent")
        .unwrap();
    assert!(client
        .reconcile_workspace_write(&agent, &action, "not_applied", "again")
        .is_err());
    assert_eq!(store.actions(&agent).unwrap()[0]["status"], "not_applied");
    assert_eq!(store.inspect(&agent).unwrap().state, "ready");
    assert!(store.inspect(&agent).unwrap().dispatch_paused);

    let (other_root, mut other, other_agent) = setup();
    other.grant(&other_agent, "example.worker").unwrap();
    let other_action = other
        .propose(&other_agent, "example.worker", serde_json::json!({}))
        .unwrap();
    approve(&mut other, &other_agent, &other_action);
    other.claim_action(&other_agent, &other_action).unwrap();
    drop(other);
    let other = Store::open(&other_root.path().join("state.db")).unwrap();
    let mut client = ApprovalClient::open(&other_root.path().join("state.db")).unwrap();
    client.set_dispatch_paused(&other_agent, true).unwrap();
    assert!(client
        .reconcile_workspace_write(&other_agent, &other_action, "applied", "checked")
        .is_err());
    assert_eq!(
        other.actions(&other_agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
}
