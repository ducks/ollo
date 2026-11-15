//! Explicitly enrolled agents, driven fairly through the existing supervisor.
use crate::{
    store::Store,
    supervisor::{self, ModelDriver},
};
use anyhow::{ensure, Result};
use serde::Serialize;
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

#[derive(Debug, Serialize)]
pub struct ServiceReport {
    pub reason: &'static str,
    pub steps: u32,
    pub agents: Vec<supervisor::RunReport>,
}

/// Agents are selected by the operator, not by model output or database state.
/// Opening the Store performs recovery before this loop may dispatch work.
pub async fn run<M: ModelDriver>(
    store: &mut Store,
    agents: &[String],
    model: &mut M,
    max_steps: u32,
    max_idle: Duration,
) -> Result<ServiceReport> {
    ensure!(!agents.is_empty(), "at least one agent is required");
    ensure!(
        (1..=10000).contains(&max_steps),
        "max_steps must be 1..=10000"
    );
    ensure!(
        max_idle > Duration::ZERO && max_idle <= Duration::from_secs(86400),
        "idle timeout must be 1ms..=24h"
    );
    let mut seen = HashSet::new();
    for id in agents {
        ensure!(seen.insert(id), "duplicate agent: {id}");
        store.inspect(id)?;
    }
    let mut steps = 0;
    let mut last_progress = Instant::now();
    loop {
        let mut reports = Vec::with_capacity(agents.len());
        for id in agents {
            let result = supervisor::run(
                store,
                id,
                model,
                supervisor::Options {
                    max_steps: 1,
                    wait: false,
                    allow_workers: false,
                    worker_template: None,
                    max_idle,
                },
            )
            .await?;
            steps += result.steps;
            if result.steps > 0 {
                last_progress = Instant::now();
            }
            reports.push(result);
            if steps >= max_steps {
                return Ok(ServiceReport {
                    reason: "step_limit",
                    steps,
                    agents: reports,
                });
            }
        }
        if last_progress.elapsed() >= max_idle {
            return Ok(ServiceReport {
                reason: "idle_timeout",
                steps,
                agents: reports,
            });
        }
        tokio::time::sleep(
            Duration::from_millis(200).min(max_idle.saturating_sub(last_progress.elapsed())),
        )
        .await;
    }
}
