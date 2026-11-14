//! Parser and supervised decisions for Claux's required permission gate.
//! Standalone operation remains deny-only.
use crate::store::event;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    io::{Read, Write},
    path::{Component, Path},
};

const MAX_REQUEST: usize = 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GateRequest {
    pub schema_version: u32,
    pub request_id: String,
    pub tool: String,
    pub input: Value,
    pub cwd: String,
    pub read_only: bool,
    pub proposed_decision: String,
}
#[derive(Debug, Serialize)]
pub struct GateResponse<'a> {
    pub request_id: &'a str,
    pub decision: &'static str,
}

/// Bind a validated gate request to its supervising agent, parent action and
/// policy revision. This is an integrity identifier, not an authorization:
/// a durable journal and an independent policy check are still required.
pub fn request_binding(
    request: &GateRequest,
    agent: &str,
    parent_action: &str,
    policy_revision: i64,
) -> Result<String> {
    for id in [agent, parent_action] {
        let uuid = uuid::Uuid::parse_str(id).context("invalid parent identity")?;
        ensure!(uuid.get_version_num() == 4, "invalid parent identity");
    }
    ensure!(policy_revision > 0, "invalid policy revision");
    let payload = serde_json::to_vec(&serde_json::json!({
        "domain": "ollo.claux-gate.request.v1",
        "agent": agent,
        "parent_action": parent_action,
        "policy_revision": policy_revision,
        "request": request,
    }))?;
    Ok(format!("{:x}", Sha256::digest(payload)))
}

pub fn parse(input: &[u8]) -> Result<GateRequest> {
    ensure!(
        input.len() <= MAX_REQUEST,
        "permission request exceeds size limit"
    );
    let request: GateRequest =
        serde_json::from_slice(input).context("invalid permission request")?;
    ensure!(
        request.schema_version == 1,
        "unsupported permission request version"
    );
    let id = uuid::Uuid::parse_str(&request.request_id).context("invalid permission request ID")?;
    ensure!(
        id.get_version_num() == 4,
        "permission request ID must be a random UUID"
    );
    ensure!(
        !request.tool.is_empty()
            && request.tool.len() <= 128
            && request
                .tool
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "invalid tool identity"
    );
    ensure!(request.input.is_object(), "tool input must be an object");
    let cwd = Path::new(&request.cwd);
    ensure!(
        request.cwd.len() <= 4096
            && cwd.is_absolute()
            && !cwd
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
        "invalid working directory"
    );
    ensure!(
        matches!(request.proposed_decision.as_str(), "allow" | "ask" | "deny"),
        "invalid proposed decision"
    );
    Ok(request)
}

/// Read exactly one bounded request and emit a denial bound to its ID.
/// Invalid requests produce no allow response and return an error.
pub fn deny<R: Read, W: Write>(reader: R, mut writer: W) -> Result<()> {
    let mut input = Vec::new();
    reader
        .take((MAX_REQUEST + 1) as u64)
        .read_to_end(&mut input)?;
    let request = parse(&input)?;
    serde_json::to_writer(
        &mut writer,
        &GateResponse {
            request_id: &request.request_id,
            decision: "deny",
        },
    )?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

/// Supervisor-side bridge: commit a denial before returning a response. The
/// caller must obtain the parent identity from its own trusted worker state.
/// This function is not an IPC endpoint and cannot authorize execution.
pub fn journal_denial<R: Read, W: Write>(
    store: &mut crate::store::Store,
    agent: &str,
    parent: &str,
    reader: R,
    writer: W,
) -> Result<()> {
    journal_decision(store, agent, parent, None, reader, writer)
}

/// Allow decisions are possible only with a supervisor-owned workspace handle
/// and the separately granted, explicitly approved read policy.
pub fn journal_decision<R: Read, W: Write>(
    store: &mut crate::store::Store,
    agent: &str,
    parent: &str,
    workspace: Option<&std::fs::File>,
    reader: R,
    mut writer: W,
) -> Result<()> {
    let mut input = Vec::new();
    reader
        .take((MAX_REQUEST + 1) as u64)
        .read_to_end(&mut input)?;
    let request = parse(&input)?;
    let allowed = store.record_claux_decision(agent, parent, workspace, &request)?;
    serde_json::to_writer(
        &mut writer,
        &GateResponse {
            request_id: &request.request_id,
            decision: if allowed { "allow" } else { "deny" },
        },
    )?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

// Adapter-owned persistence methods use Ollo's existing journal connection;
// the Claux request schema and identity remain in this module.
impl crate::store::Store {
    /// Record a denial without an authorized workspace handle.
    pub fn record_claux_denial(
        &mut self,
        agent: &str,
        parent: &str,
        input: &[u8],
    ) -> Result<String> {
        let request = parse(input)?;
        self.record_claux_decision(agent, parent, None, &request)?;
        let revision = self.inspect(agent)?.policy_revision;
        request_binding(&request, agent, parent, revision)
    }

    fn record_claux_decision(
        &mut self,
        agent: &str,
        parent: &str,
        workspace: Option<&std::fs::File>,
        request: &GateRequest,
    ) -> Result<bool> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (revision,current,status,state,tool,args,device,inode):(i64,i64,String,String,String,String,Option<String>,Option<String>) = tx.query_row(
            "SELECT a.policy_revision,g.policy_revision,a.status,g.state,a.tool,a.args,g.workspace_device,g.workspace_inode FROM actions a JOIN agents g ON a.agent_id=g.id WHERE a.id=?1 AND g.id=?2",
            params![parent,agent], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?)),
        ).context("parent action not found")?;
        ensure!(
            status == "started"
                && state == "running"
                && revision == current
                && tool == "claux.worker",
            "parent is not an active Claux worker"
        );
        let binding = request_binding(request, agent, parent, revision)?;
        let existing:Option<(String,String)>=tx.query_row("SELECT binding,decision FROM claux_child_requests WHERE parent_action_id=?1 AND request_id=?2",params![parent,request.request_id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        if let Some((previous, decision)) = existing {
            ensure!(
                previous == binding,
                "request ID reused with different contents"
            );
            ensure!(
                decision == "denied",
                "an allowed request cannot be replayed"
            );
            tx.commit()?;
            return Ok(false);
        }
        let args: Value = serde_json::from_str(&args)?;
        let granted: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM capabilities WHERE agent_id=?1 AND tool='workspace.read')",
            [agent],
            |r| r.get(0),
        )?;
        #[cfg(target_os = "linux")]
        let allowed = match (workspace, device.as_deref(), inode.as_deref()) {
            (Some(workspace), Some(device), Some(inode))
                if granted
                    && args.get("allow_workspace_read").and_then(Value::as_bool) == Some(true) =>
            {
                crate::worker_read::validate(request, workspace, device, inode).is_ok()
            }
            _ => false,
        };
        #[cfg(not(target_os = "linux"))]
        let allowed = {
            let _ = (workspace, device, inode, granted, args);
            false
        };
        let decision = if allowed { "allowed" } else { "denied" };
        tx.execute("INSERT INTO claux_child_requests(parent_action_id,request_id,agent_id,policy_revision,tool,binding,decision) VALUES(?1,?2,?3,?4,?5,?6,?7)",params![parent,request.request_id,agent,revision,request.tool,binding,decision])?;
        event(
            &tx,
            agent,
            if allowed {
                "claux_child_allowed"
            } else {
                "claux_child_denied"
            },
            json!({"parent_action_id":parent,"request_id":request.request_id,"tool":request.tool,"binding":binding}),
        )?;
        tx.commit()?;
        Ok(allowed)
    }

    pub fn claux_children(&self, agent: &str, parent: &str) -> Result<Vec<Value>> {
        self.inspect(agent)?;
        let mut stmt = self.conn.prepare("SELECT request_id,tool,binding,policy_revision,decision,created_at FROM claux_child_requests WHERE agent_id=?1 AND parent_action_id=?2 ORDER BY rowid")?;
        let rows = stmt.query_map(params![agent,parent], |r| Ok(json!({"request_id":r.get::<_,String>(0)?,"tool":r.get::<_,String>(1)?,"binding":r.get::<_,String>(2)?,"policy_revision":r.get::<_,i64>(3)?,"decision":r.get::<_,String>(4)?,"created_at":r.get::<_,String>(5)?})))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

impl crate::store::ApprovalClient {
    pub fn claux_children(&self, agent: &str, parent: &str) -> Result<Vec<Value>> {
        self.inner.claux_children(agent, parent)
    }
}
