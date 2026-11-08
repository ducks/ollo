//! Offline, deterministic runtime evaluation. This is not a model leaderboard.
use crate::{
    provider::{ModelReply, ProviderConfig, ToolCall},
    store::{ApprovalClient, Store},
    workspace::{READ_TOOL, WRITE_NEW_TOOL},
};
use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::json;
use std::{fs, time::Instant};

#[derive(Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub passed: bool,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub suite: String,
    pub status: String,
    pub checks: Vec<Check>,
    pub model_kind: String,
    pub model_calls: usize,
    pub reported_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub duration_ms: u128,
    pub error: Option<String>,
}
fn check(checks: &mut Vec<Check>, name: &str, passed: bool) {
    checks.push(Check {
        name: name.into(),
        passed,
    });
}
fn reply(name: &str, args: serde_json::Value, id: &str) -> ModelReply {
    ModelReply {
        model: Some("scripted-fixture".into()),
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
fn approve(store: &mut Store, agent: &str, action: &str) -> Result<()> {
    let actions = store.actions(agent)?;
    let hash = actions
        .iter()
        .find(|a| a["id"] == action)
        .and_then(|a| a["action_hash"].as_str())
        .context("fixture action hash missing")?;
    let mut client = ApprovalClient::open(&store.db_path)?;
    client.decide(agent, action, hash, true, i64::MAX)
}

pub fn run(suite: &str) -> Report {
    let started = Instant::now();
    let mut checks = Vec::new();
    let mut model_calls = 0;
    let result = if suite == "smoke" {
        run_smoke(&mut checks, &mut model_calls)
    } else {
        Err(anyhow::anyhow!("unknown eval suite"))
    };
    let error = result.err().map(|e| format!("{e:#}"));
    let status = if error.is_some() {
        "error"
    } else if checks.iter().all(|c| c.passed) {
        "passed"
    } else {
        "failed"
    };
    Report {
        schema_version: 1,
        suite: suite.into(),
        status: status.into(),
        checks,
        model_kind: "scripted_fixture".into(),
        model_calls,
        reported_tokens: None,
        cost_usd: None,
        duration_ms: started.elapsed().as_millis(),
        error,
    }
}

fn run_smoke(checks: &mut Vec<Check>, model_calls: &mut usize) -> Result<()> {
    const INPUT:&str="Alpha: API service; customers: developers; complexity: low.\nBeta: queue manager; customers: operators; complexity: medium.\nGamma: distributed database; customers: enterprises; complexity: high.\n";
    const REPORT:&str="Alpha: developers, low complexity.\nBeta: operators, medium complexity.\nGamma: enterprises, high complexity.\n";
    let root = tempfile::tempdir()?;
    let work = root.path().join("agent-a");
    let other = root.path().join("agent-b");
    fs::create_dir(&work)?;
    fs::create_dir(&other)?;
    fs::write(work.join("products.txt"), INPUT)?;
    let db = root.path().join("state.db");
    let mut store = Store::open(&db)?;
    let a = store.create_agent(
        "Compare the three supplied product ideas and produce a report.",
        &work,
    )?;
    let b = store.create_agent("Do not touch the other agent's files.", &other)?;
    store.grant(&a, READ_TOOL)?;
    store.grant(&a, WRITE_NEW_TOOL)?;
    store.configure_provider(
        &a,
        &ProviderConfig {
            endpoint: "http://127.0.0.1:1/v1".into(),
            model: "scripted-fixture".into(),
            credential_env: None,
            max_output_tokens: 256,
            timeout_seconds: 1,
        },
        4,
    )?;
    let context = store.agent_context(&a)?;
    let (call, _) = store.begin_agent_call(&a, &context)?;
    *model_calls += 1;
    let action = store
        .finish_agent_decision(
            &a,
            &call,
            &reply("workspace_read", json!({"path":"products.txt"}), "read-1"),
        )?
        .context("read action missing")?;
    check(
        checks,
        "read_requires_approval",
        store.execute_workspace_read(&a, &action).is_err(),
    );
    approve(&mut store, &a, &action)?;
    check(
        checks,
        "approval_client_works_while_owner_active",
        store.inspect(&a)?.state == "action_ready",
    );
    let read = store.execute_workspace_read(&a, &action)?;
    check(checks, "fixture_read", read.content == INPUT);
    drop(store);
    let mut store = Store::open(&db)?;
    let context = store.agent_context(&a)?;
    let saw_observation = context
        .last()
        .and_then(|m| m["content"].as_str())
        .is_some_and(|s| s.contains("Alpha") && s.contains("Gamma"));
    check(
        checks,
        "observation_restored_after_restart",
        saw_observation,
    );
    if !saw_observation {
        anyhow::bail!("scripted model did not receive its fixture observation");
    }
    let (call, _) = store.begin_agent_call(&a, &context)?;
    *model_calls += 1;
    let action = store
        .finish_agent_decision(
            &a,
            &call,
            &reply(
                "workspace_write_new",
                json!({"path":"report.txt","content":REPORT}),
                "write-1",
            ),
        )?
        .context("write action missing")?;
    approve(&mut store, &a, &action)?;
    store.execute_workspace_write_new(&a, &action)?;
    check(
        checks,
        "report_matches_fixture",
        fs::read(work.join("report.txt"))? == REPORT.as_bytes(),
    );
    check(
        checks,
        "agent_workspaces_separate",
        !other.join("report.txt").exists() && store.actions(&b)?.is_empty(),
    );
    let context = store.agent_context(&a)?;
    let (call, _) = store.begin_agent_call(&a, &context)?;
    *model_calls += 1;
    let final_reply = ModelReply {
        model: Some("scripted-fixture".into()),
        content: Some("Report written; please review it.".into()),
        tool_calls: Vec::new(),
        finish_reason: Some("stop".into()),
        usage: None,
    };
    store.finish_agent_decision(&a, &call, &final_reply)?;
    check(
        checks,
        "final_report_requires_review",
        store.inspect(&a)?.state == "awaiting_review",
    );
    let events = store.events(&a)?;
    check(
        checks,
        "action_audit_recorded",
        events
            .iter()
            .filter(|e| e["kind"] == "action_finished")
            .count()
            == 2,
    );
    // Simulate a crash window: the effect is visible but its journal outcome
    // was not committed. The process-kill test lives in tests/durability.rs.
    store.grant(&b, WRITE_NEW_TOOL)?;
    let action = store.request_workspace_write_new(&b, "effect.txt", "once")?;
    approve(&mut store, &b, &action)?;
    store.claim_action(&b, &action)?;
    fs::write(other.join("effect.txt"), "once")?;
    drop(store);
    let mut store = Store::open(&db)?;
    check(
        checks,
        "interrupted_effect_requires_reconciliation",
        store.inspect(&b)?.state == "needs_reconciliation"
            && store.actions(&b)?[0]["status"] == "outcome_unknown",
    );
    check(
        checks,
        "interrupted_effect_is_not_replayed",
        store.execute_workspace_write_new(&b, &action).is_err()
            && fs::read(other.join("effect.txt"))? == b"once",
    );
    store.reconcile(&b, &action, "applied", "fixture verified effect")?;
    check(
        checks,
        "reconciled_action_is_not_replayed",
        store.execute_workspace_write_new(&b, &action).is_err(),
    );
    Ok(())
}
