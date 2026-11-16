//! Bounded, operator-controlled autonomous turns over the existing journal.
use crate::{
    agent,
    provider::{self, ModelReply, ProviderConfig},
    store::{DispatchPaused, Store},
    workspace::{LIST_TOOL, READ_TOOL, WRITE_NEW_TOOL},
};
use anyhow::{ensure, Result};
use serde::Serialize;
use serde_json::Value;
use std::{
    future::Future,
    pin::Pin,
    time::{Duration, Instant},
};

pub trait ModelDriver {
    fn complete<'a>(
        &'a mut self,
        config: &'a ProviderConfig,
        messages: &'a [Value],
        tools: &'a [Value],
    ) -> Pin<Box<dyn Future<Output = Result<ModelReply>> + 'a>>;
}
pub struct LiveModel;
impl ModelDriver for LiveModel {
    fn complete<'a>(
        &'a mut self,
        config: &'a ProviderConfig,
        messages: &'a [Value],
        tools: &'a [Value],
    ) -> Pin<Box<dyn Future<Output = Result<ModelReply>> + 'a>> {
        Box::pin(provider::complete(config, messages, tools))
    }
}
#[derive(Clone, Copy)]
pub struct Options<'a> {
    pub max_steps: u32,
    pub wait: bool,
    /// Permit the explicitly approved experimental local worker to run.
    pub allow_workers: bool,
    /// Operator-owned worker specification, with its prompt replaced by the request.
    pub worker_template: Option<&'a Value>,
    pub max_idle: Duration,
}
#[derive(Debug, Serialize)]
pub struct RunReport {
    pub agent: String,
    pub state: String,
    pub reason: &'static str,
    pub steps: u32,
    pub action_id: Option<String>,
}
fn report(
    agent: &str,
    state: String,
    reason: &'static str,
    steps: u32,
    action_id: Option<String>,
) -> RunReport {
    RunReport {
        agent: agent.into(),
        state,
        reason,
        steps,
        action_id,
    }
}

/// Run until review, approval, waiting, uncertainty, budget, or step limits.
/// `wait` waits only for persisted approvals/timers/events, never by asking the
/// model to poll. Callers must retain supervisor ownership while this runs.
pub async fn run<M: ModelDriver>(
    store: &mut Store,
    agent_id: &str,
    model: &mut M,
    options: Options<'_>,
) -> Result<RunReport> {
    ensure!(
        (1..=10000).contains(&options.max_steps),
        "max_steps must be 1..=10000"
    );
    ensure!(
        options.max_idle > Duration::ZERO && options.max_idle <= Duration::from_secs(86400),
        "max_idle must be 1ms..=24h"
    );
    let mut steps = 0;
    let mut waiting: Option<(String, Instant)> = None;
    loop {
        let agent = store.inspect(agent_id)?;
        let state = agent.state;
        if agent.dispatch_paused {
            return Ok(report(agent_id, state, "dispatch_paused", steps, None));
        }
        match state.as_str() {
            "awaiting_approval" | "waiting_timer" | "waiting_event" => {
                let action = if state == "awaiting_approval" {
                    store
                        .actions(agent_id)?
                        .into_iter()
                        .find(|a| a["status"] == "approval_pending")
                        .and_then(|a| a["id"].as_str().map(str::to_owned))
                } else {
                    None
                };
                if state == "waiting_timer" && store.wake_due_agent(agent_id)? {
                    waiting = None;
                    continue;
                }
                if !options.wait {
                    return Ok(report(
                        agent_id,
                        state.clone(),
                        match state.as_str() {
                            "awaiting_approval" => "approval_required",
                            "waiting_timer" => "waiting_timer",
                            _ => "waiting_event",
                        },
                        steps,
                        action,
                    ));
                }
                if steps >= options.max_steps {
                    return Ok(report(agent_id, state, "step_limit", steps, action));
                }
                let since = match &waiting {
                    Some((old, since)) if old == &state => *since,
                    _ => {
                        let now = Instant::now();
                        waiting = Some((state.clone(), now));
                        now
                    }
                };
                if since.elapsed() >= options.max_idle {
                    return Ok(report(agent_id, state, "wait_timeout", steps, action));
                }
                tokio::time::sleep(
                    Duration::from_millis(200)
                        .min(options.max_idle.saturating_sub(since.elapsed())),
                )
                .await;
            }
            "awaiting_review" => {
                return Ok(report(agent_id, state, "review_required", steps, None))
            }
            "needs_reconciliation" => {
                return Ok(report(
                    agent_id,
                    state,
                    "reconciliation_required",
                    steps,
                    None,
                ))
            }
            "created" | "ready" => {
                waiting = None;
                if steps >= options.max_steps {
                    return Ok(report(agent_id, state, "step_limit", steps, None));
                }
                match store.remaining_model_calls(agent_id)? {
                    None => {
                        return Ok(report(
                            agent_id,
                            state,
                            "provider_unconfigured",
                            steps,
                            None,
                        ))
                    }
                    Some(0) => {
                        return Ok(report(
                            agent_id,
                            state,
                            "model_budget_exhausted",
                            steps,
                            None,
                        ))
                    }
                    Some(_) => {}
                }
                let messages = store.agent_context(agent_id)?;
                let tools = agent::tool_schemas_with_worker(
                    &store.granted_tools(agent_id)?,
                    options.allow_workers && options.worker_template.is_some(),
                );
                let (call, config) = match store.begin_agent_call(agent_id, &messages) {
                    Ok(call) => call,
                    Err(error) if error.downcast_ref::<DispatchPaused>().is_some() => {
                        return Ok(report(
                            agent_id,
                            store.inspect(agent_id)?.state,
                            "dispatch_paused",
                            steps,
                            None,
                        ));
                    }
                    Err(error) => return Err(error),
                };
                steps += 1;
                match model.complete(&config, &messages, &tools).await {
                    Ok(reply) => {
                        if let Err(error) = store.finish_agent_decision_with_worker(
                            agent_id,
                            &call,
                            &reply,
                            if options.allow_workers {
                                options.worker_template
                            } else {
                                None
                            },
                        ) {
                            store.mark_model_call_uncertain(agent_id, &call)?;
                            return Err(error);
                        }
                    }
                    Err(error) => {
                        store.mark_model_call_uncertain_with_diagnostic(
                            agent_id,
                            &call,
                            provider::failure_diagnostic(&error),
                        )?;
                        return Ok(report(
                            agent_id,
                            "needs_reconciliation".into(),
                            "model_outcome_unknown",
                            steps,
                            None,
                        ));
                    }
                }
            }
            "action_ready" => {
                waiting = None;
                let approved: Vec<_> = store
                    .actions(agent_id)?
                    .into_iter()
                    .filter(|a| a["status"] == "approved")
                    .collect();
                ensure!(
                    approved.len() == 1,
                    "agent must have exactly one approved action"
                );
                let action = approved[0]["id"]
                    .as_str()
                    .expect("journal action id")
                    .to_owned();
                if steps >= options.max_steps {
                    return Ok(report(agent_id, state, "step_limit", steps, Some(action)));
                }
                let tool = approved[0]["tool"].as_str().expect("journal action tool");
                let result = match tool {
                    crate::patch_check::TOOL => store
                        .execute_worker_patch_check(agent_id, &action)
                        .map(|_| ()),
                    LIST_TOOL => store.execute_workspace_list(agent_id, &action).map(|_| ()),
                    READ_TOOL => store.execute_workspace_read(agent_id, &action).map(|_| ()),
                    WRITE_NEW_TOOL => store
                        .execute_workspace_write_new(agent_id, &action)
                        .map(|_| ()),
                    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                    "claux.worker" if options.allow_workers => {
                        let spec: crate::managed_worker::LaunchSpec =
                            serde_json::from_value(approved[0]["args"].clone())?;
                        match crate::managed_worker::start(store, agent_id, &action, &spec) {
                            Ok(mut worker) => loop {
                                match worker.poll(store).await {
                                    Ok(Some(_)) => break Ok(()),
                                    Ok(None) => tokio::time::sleep(Duration::from_millis(10)).await,
                                    Err(error) => break Err(error),
                                }
                            },
                            Err(error) => {
                                return Err(error.context("failed to start approved worker"))
                            }
                        }
                    }
                    _ => {
                        return Ok(report(
                            agent_id,
                            state,
                            "unsupported_action",
                            steps,
                            Some(action),
                        ))
                    }
                };
                steps += 1;
                if let Err(error) = result {
                    let now = store.inspect(agent_id)?.state;
                    if error.downcast_ref::<DispatchPaused>().is_some() {
                        return Ok(report(
                            agent_id,
                            now,
                            "dispatch_paused",
                            steps,
                            Some(action),
                        ));
                    }
                    if now == "action_ready" {
                        return Ok(report(
                            agent_id,
                            now,
                            "action_not_authorized",
                            steps,
                            Some(action),
                        ));
                    }
                    if now == "needs_reconciliation" {
                        return Ok(report(
                            agent_id,
                            now,
                            "reconciliation_required",
                            steps,
                            Some(action),
                        ));
                    }
                    ensure!(now == "ready", "unexpected action failure state");
                }
            }
            _ => return Ok(report(agent_id, state, "stopped", steps, None)),
        }
    }
}
