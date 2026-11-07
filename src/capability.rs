//! Local, deterministic capability spike. Providers are trusted linked-in code.
use crate::store::{event, propose_action, Store};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

pub const CAPABILITY: &str = "text.report";
pub const VERSION: u32 = 1;
const MAX_INPUT: usize = 32 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextReport {
    pub words: usize,
    pub unicode_scalars: usize,
}

/// Implementations must obey the same semantic contract. This interface does
/// not sandbox untrusted code and is not a general plugin interface.
pub trait ReportProvider: Send + Sync {
    fn id(&self) -> &'static str;
    fn report(&self, text: &str) -> Result<TextReport>;
}

struct SplitProvider;
impl ReportProvider for SplitProvider {
    fn id(&self) -> &'static str {
        "local.split.v1"
    }
    fn report(&self, text: &str) -> Result<TextReport> {
        Ok(TextReport {
            words: text.split_whitespace().count(),
            unicode_scalars: text.chars().count(),
        })
    }
}
struct ScanProvider;
impl ReportProvider for ScanProvider {
    fn id(&self) -> &'static str {
        "local.scan.v1"
    }
    fn report(&self, text: &str) -> Result<TextReport> {
        let mut inside = false;
        let mut words = 0;
        let mut count = 0;
        for ch in text.chars() {
            count += 1;
            if ch.is_whitespace() {
                inside = false;
            } else if !inside {
                words += 1;
                inside = true;
            }
        }
        Ok(TextReport {
            words,
            unicode_scalars: count,
        })
    }
}

pub struct Registry {
    providers: Vec<Box<dyn ReportProvider>>,
    unavailable: HashSet<String>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            providers: vec![Box::new(SplitProvider), Box::new(ScanProvider)],
            unavailable: HashSet::new(),
        }
    }
}
impl Registry {
    /// Construct a registry from trusted, statically linked providers in priority order.
    pub fn from_providers(providers: Vec<Box<dyn ReportProvider>>) -> Result<Self> {
        let mut ids = HashSet::new();
        for provider in &providers {
            let id = provider.id();
            ensure!(
                !id.is_empty()
                    && id.len() <= 128
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                "invalid provider identity"
            );
            ensure!(ids.insert(id), "duplicate provider identity");
        }
        Ok(Self {
            providers,
            unavailable: HashSet::new(),
        })
    }
    pub fn set_available(&mut self, id: &str, available: bool) -> Result<()> {
        ensure!(
            self.providers.iter().any(|p| p.id() == id),
            "unknown provider"
        );
        if available {
            self.unavailable.remove(id);
        } else {
            self.unavailable.insert(id.to_owned());
        }
        Ok(())
    }
    pub fn list(&self) -> Vec<Value> {
        self.providers.iter().map(|p|json!({
            "capability":CAPABILITY,"version":VERSION,"provider":p.id(),
            "available":!self.unavailable.contains(p.id()),"required_permission":CAPABILITY,
            "input_schema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false},
            "output_schema":{"type":"object","properties":{"words":{"type":"integer","minimum":0},"unicode_scalars":{"type":"integer","minimum":0}},"required":["words","unicode_scalars"],"additionalProperties":false},
            "max_input_bytes":MAX_INPUT,"side_effects":"none","retry":"manual_reconciliation",
            "timeout":"not_enforced","cost_estimate":null,
            "evidence":"journaled deterministic result and provider identity"
        })).collect()
    }
    fn resolve(&self) -> Result<&dyn ReportProvider> {
        self.providers
            .iter()
            .find(|p| !self.unavailable.contains(p.id()))
            .map(|p| p.as_ref())
            .context("no available report provider")
    }
    fn by_id(&self, id: &str) -> Result<&dyn ReportProvider> {
        ensure!(
            !self.unavailable.contains(id),
            "pinned provider is unavailable"
        );
        self.providers
            .iter()
            .find(|p| p.id() == id)
            .map(|p| p.as_ref())
            .context("pinned provider is unavailable")
    }
}

#[derive(Debug, Serialize)]
pub struct Operation {
    pub action_id: String,
    pub provider: String,
    pub reused: bool,
}

impl Store {
    /// Deduplicate the request and create its approval-gated action atomically.
    pub fn request_report(
        &mut self,
        agent: &str,
        key: &str,
        text: &str,
        registry: &Registry,
    ) -> Result<Operation> {
        ensure!(
            !key.is_empty()
                && key.len() <= 128
                && key
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
            "invalid request key"
        );
        ensure!(text.len() <= MAX_INPUT, "input exceeds 32 KiB");
        let request = json!({"capability":CAPABILITY,"version":VERSION,"input":{"text":text}});
        let request_json = serde_json::to_string(&request)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing:Option<(String,String,String)>=tx.query_row("SELECT c.request_json,c.action_id,a.args FROM capability_requests c JOIN actions a ON a.id=c.action_id WHERE c.agent_id=?1 AND c.request_key=?2",params![agent,key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((previous, action_id, args)) = existing {
            ensure!(
                previous == request_json,
                "request key was already used for different input"
            );
            let args: Value = serde_json::from_str(&args)?;
            let provider = args["provider"]
                .as_str()
                .context("saved provider missing")?
                .to_owned();
            tx.commit()?;
            return Ok(Operation {
                action_id,
                provider,
                reused: true,
            });
        }
        let provider = registry.resolve()?.id();
        let args = json!({"capability":CAPABILITY,"version":VERSION,"provider":provider,"input":{"text":text}});
        let (id, hash) = propose_action(&tx, agent, CAPABILITY, args)?;
        tx.execute("INSERT INTO capability_requests(agent_id,request_key,request_json,action_id) VALUES(?1,?2,?3,?4)",params![agent,key,request_json,id])?;
        event(
            &tx,
            agent,
            "capability_requested",
            json!({"action_id":id,"request_key":key,"capability":CAPABILITY,"version":VERSION,"provider":provider,"action_hash":hash}),
        )?;
        tx.commit()?;
        Ok(Operation {
            action_id: id,
            provider: provider.to_owned(),
            reused: false,
        })
    }

    /// Execute only a pinned, approved and independently granted local action.
    pub fn execute_report(
        &mut self,
        agent: &str,
        action: &str,
        registry: &Registry,
    ) -> Result<TextReport> {
        let raw:String=self.conn.query_row("SELECT a.args FROM actions a JOIN capability_requests c ON c.action_id=a.id WHERE a.agent_id=?1 AND a.id=?2",params![agent,action],|r|r.get(0)).context("capability operation not found")?;
        let args: Value = serde_json::from_str(&raw)?;
        ensure!(
            args["capability"] == CAPABILITY && args["version"] == VERSION,
            "unsupported capability contract"
        );
        let id = args["provider"].as_str().context("provider missing")?;
        let text = args["input"]["text"]
            .as_str()
            .context("invalid report input")?;
        ensure!(text.len() <= MAX_INPUT, "input exceeds 32 KiB");
        let provider = registry.by_id(id)?; // unavailable before dispatch: no state change
        self.claim_action(agent, action)?;
        let result = match provider.report(text) {
            Ok(result) => result,
            Err(error) => {
                self.mark_action_uncertain(agent, action)?;
                bail!("provider failed after dispatch; outcome requires reconciliation: {error}")
            }
        };
        self.finish_action(agent,action,true,&serde_json::to_string(&json!({"result":result,"evidence":{"kind":"local_deterministic_report","provider":id}}))?)?;
        Ok(result)
    }
}
