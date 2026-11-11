//! Bounded scheduling requests authorized by an explicit capability grant.
use crate::store::event;
use anyhow::{ensure, Result};
use rusqlite::{params, Transaction};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const CAPABILITY: &str = "agent.schedule";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TimerInput {
    seconds: u64,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventInput {
    key: String,
}
pub(crate) enum Request {
    Timer(u64),
    Event(String),
}
pub(crate) fn parse(name: &str, args: &Value) -> Result<Request> {
    match name {
        "schedule_timer" => {
            let v: TimerInput = serde_json::from_value(args.clone())?;
            ensure!(
                (1..=604800).contains(&v.seconds),
                "timer must be between one second and seven days"
            );
            Ok(Request::Timer(v.seconds))
        }
        "schedule_event" => {
            let v: EventInput = serde_json::from_value(args.clone())?;
            ensure!(
                !v.key.is_empty()
                    && v.key.len() <= 128
                    && v.key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
                "invalid event key"
            );
            Ok(Request::Event(v.key))
        }
        _ => anyhow::bail!("unsupported scheduling tool"),
    }
}
/// Called within the model-decision transaction after checking the grant.
pub(crate) fn schedule(
    tx: &Transaction<'_>,
    agent: &str,
    name: &str,
    args: &Value,
    request: Request,
) -> Result<String> {
    let (workspace, revision, state): (String, i64, String) = tx.query_row(
        "SELECT workspace,policy_revision,state FROM agents WHERE id=?1",
        [agent],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    ensure!(state == "ready", "agent is not ready to schedule");
    let id = Uuid::new_v4().to_string();
    let binding = serde_json::to_vec(
        &json!({"agent":agent,"action":id,"tool":name,"args":args,"workspace":workspace,"policy_revision":revision}),
    )?;
    let hash = format!("{:x}", Sha256::digest(binding));
    let outcome = match request {
        Request::Timer(seconds) => {
            let now: i64 = tx.query_row("SELECT unixepoch()", [], |r| r.get(0))?;
            let due = now + seconds as i64;
            tx.execute(
                "INSERT INTO wakeups(agent_id,kind,due_at) VALUES(?1,'timer',?2)",
                params![agent, due],
            )?;
            tx.execute(
                "UPDATE agents SET state='waiting_timer' WHERE id=?1",
                [agent],
            )?;
            event(
                tx,
                agent,
                "timer_scheduled",
                json!({"due_at":due,"action_id":id}),
            )?;
            json!({"status":"scheduled","due_at":due})
        }
        Request::Event(key) => {
            tx.execute(
                "INSERT INTO wakeups(agent_id,kind,event_key) VALUES(?1,'event',?2)",
                params![agent, key],
            )?;
            tx.execute(
                "UPDATE agents SET state='waiting_event' WHERE id=?1",
                [agent],
            )?;
            event(
                tx,
                agent,
                "event_wait_started",
                json!({"key":key,"action_id":id}),
            )?;
            json!({"status":"waiting","key":key})
        }
    };
    tx.execute("INSERT INTO actions(id,agent_id,tool,args,action_hash,policy_revision,status,outcome) VALUES(?1,?2,?3,?4,?5,?6,'succeeded',?7)",params![id,agent,name,serde_json::to_string(args)?,hash,revision,outcome.to_string()])?;
    event(
        tx,
        agent,
        "schedule_authorized",
        json!({"action_id":id,"capability":CAPABILITY,"tool":name}),
    )?;
    Ok(id)
}
