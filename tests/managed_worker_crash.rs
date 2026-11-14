#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use ollo::{
    managed_worker::{self, LaunchSpec},
    provider::ProviderConfig,
    store::Store,
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[test]
fn managed_worker_crash_fixture() {
    let Ok(db) = std::env::var("OLLO_WORKER_CRASH_DB") else {
        return;
    };
    let agent = std::env::var("OLLO_WORKER_CRASH_AGENT").unwrap();
    let action = std::env::var("OLLO_WORKER_CRASH_ACTION").unwrap();
    let spec: LaunchSpec = serde_json::from_slice(
        &std::fs::read(std::env::var("OLLO_WORKER_CRASH_SPEC").unwrap()).unwrap(),
    )
    .unwrap();
    let mut store = Store::open(std::path::Path::new(&db)).unwrap();
    let worker = managed_worker::start(&mut store, &agent, &action, &spec).unwrap();
    let ready = std::env::var("OLLO_WORKER_CRASH_READY").unwrap();
    std::fs::write(
        ready,
        json!({"pid":worker.process_id(),"cgroup":worker.cgroup_path().unwrap()}).to_string(),
    )
    .unwrap();
    // Keep the real worker and database owner alive until the test kills us.
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
#[ignore = "requires Bubblewrap, socat, Claux, and a disposable delegated cgroup"]
fn supervisor_kill_stops_worker_and_requires_reconciliation() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("work");
    std::fs::create_dir(&workspace).unwrap();
    let db = root.path().join("db");
    let ready = root.path().join("ready");
    let spec_path = root.path().join("spec.json");
    let scratch = root.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let claux = PathBuf::from(std::env::var("OLLO_TEST_CLAUX").unwrap());
    let gate = PathBuf::from(env!("CARGO_BIN_EXE_ollo-claux-gate"));
    let spec = LaunchSpec {
        claux_sha256: managed_worker::file_sha256(&claux).unwrap(),
        claux_path: claux,
        gate_sha256: managed_worker::file_sha256(&gate).unwrap(),
        gate_path: gate,
        cgroup_parent: std::env::var("OLLO_TEST_CGROUP").unwrap().into(),
        prompt: "Fixture".into(),
        timeout_seconds: 30,
        memory_bytes: 512 * 1024 * 1024,
        max_processes: 32,
        cpu_quota_us: 100_000,
        max_model_calls: 1,
        max_gate_calls: 1,
        allow_workspace_read: false,
    };
    std::fs::write(&spec_path, serde_json::to_vec(&spec).unwrap()).unwrap();
    let mut store = Store::open(&db).unwrap();
    let agent = store.create_agent("fixture", &workspace).unwrap();
    store
        .configure_provider(
            &agent,
            &ProviderConfig {
                endpoint: "http://127.0.0.1:1/v1/chat/completions".into(),
                model: "fixture".into(),
                credential_env: None,
                max_output_tokens: 128,
                timeout_seconds: 10,
            },
            1,
        )
        .unwrap();
    store.grant(&agent, "claux.worker").unwrap();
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
    drop(store);
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "managed_worker_crash_fixture", "--nocapture"])
        .env("OLLO_WORKER_CRASH_DB", &db)
        .env("OLLO_WORKER_CRASH_AGENT", &agent)
        .env("OLLO_WORKER_CRASH_ACTION", &action)
        .env("OLLO_WORKER_CRASH_SPEC", &spec_path)
        .env("OLLO_WORKER_CRASH_READY", &ready)
        .env("TMPDIR", &scratch)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(90);
    while !ready.exists() {
        if owner.try_wait().unwrap().is_some() || Instant::now() >= deadline {
            let _ = owner.kill();
            let output = owner.wait_with_output().unwrap();
            panic!(
                "owner did not start: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let state: Value = serde_json::from_slice(&std::fs::read(&ready).unwrap()).unwrap();
    let cg = PathBuf::from(state["cgroup"].as_str().unwrap());
    let cg_metadata = std::fs::metadata(&cg).unwrap();
    let start = Instant::now();
    loop {
        let members = std::fs::read_to_string(cg.join("cgroup.procs")).unwrap_or_default();
        let claux_alive = members.lines().any(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|s| s.trim() == "claux")
        });
        if claux_alive {
            break;
        }
        if start.elapsed() > Duration::from_secs(8) {
            let _ = owner.kill();
            let out = owner.wait_with_output().unwrap();
            panic!(
                "Claux did not start: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    owner.kill().unwrap();
    owner.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let events = std::fs::read_to_string(cg.join("cgroup.events")).unwrap();
        if events.lines().any(|line| line == "populated 0") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "worker processes survived supervisor death"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Simulate a surviving descendant in the recorded group after the owner
    // exits. Recovery must stop it before removing that exact cgroup.
    let mut orphan = Command::new("/usr/bin/sleep").arg("30").spawn().unwrap();
    std::fs::write(cg.join("cgroup.procs"), orphan.id().to_string()).unwrap();
    // A mismatched recorded inode must not kill the process or unblock the
    // action. Restore the real record afterwards to exercise valid recovery.
    let conn = rusqlite::Connection::open(&db).unwrap();
    let original: String = conn
        .query_row(
            "SELECT data FROM events WHERE agent_id=?1 AND kind='worker_cgroup_allocated'",
            [&agent],
            |r| r.get(0),
        )
        .unwrap();
    let mut changed: Value = serde_json::from_str(&original).unwrap();
    use std::os::unix::fs::MetadataExt;
    changed["inode"] = json!((cg_metadata.ino() + 1).to_string());
    conn.execute(
        "UPDATE events SET data=?2 WHERE agent_id=?1 AND kind='worker_cgroup_allocated'",
        rusqlite::params![agent, changed.to_string()],
    )
    .unwrap();
    drop(conn);
    let mut blocked = Store::open(&db).unwrap();
    assert!(orphan.try_wait().unwrap().is_none());
    assert!(blocked
        .reconcile(&agent, &action, "not_applied", "inspected")
        .is_err());
    assert_eq!(
        blocked.inspect(&agent).unwrap().state,
        "needs_reconciliation"
    );
    drop(blocked);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE events SET data=?2 WHERE agent_id=?1 AND kind='worker_cgroup_allocated'",
        rusqlite::params![agent, original],
    )
    .unwrap();
    drop(conn);
    let mut store = Store::open(&db).unwrap();
    assert!(!orphan.wait().unwrap().success());
    assert!(!cg.exists(), "recorded cgroup should be removed");
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    assert_eq!(
        store.actions(&agent).unwrap()[0]["status"],
        "outcome_unknown"
    );
    let event = store
        .events(&agent)
        .unwrap()
        .into_iter()
        .find(|entry| entry["kind"] == "worker_cgroup_allocated")
        .unwrap();
    assert_eq!(event["data"]["action_id"], action);
    assert_eq!(event["data"]["path"], cg.to_str().unwrap());
    assert_eq!(event["data"]["device"], cg_metadata.dev().to_string());
    assert_eq!(event["data"]["inode"], cg_metadata.ino().to_string());
    let plan_seq = event["data"]["plan_seq"].as_i64().unwrap();
    assert!(store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|entry| entry["kind"] == "worker_cgroup_planned" && entry["seq"] == plan_seq));
    assert!(store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|entry| entry["kind"] == "worker_cgroup_plan_resolved"
            && entry["data"]["plan_seq"] == plan_seq));
    assert!(managed_worker::start(&mut store, &agent, &action, &spec).is_err());
    assert!(store
        .events(&agent)
        .unwrap()
        .iter()
        .any(|entry| entry["kind"] == "worker_cgroup_cleaned"));
    drop(store);
    let mut store = Store::open(&db).unwrap();
    assert_eq!(
        store
            .events(&agent)
            .unwrap()
            .iter()
            .filter(|entry| entry["kind"] == "worker_cgroup_cleaned")
            .count(),
        1
    );
    assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
    store
        .reconcile(&agent, &action, "not_applied", "workspace inspected")
        .unwrap();
    assert_eq!(store.inspect(&agent).unwrap().state, "ready");
}
