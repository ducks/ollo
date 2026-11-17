//! One durable model turn. Tool actions remain approval-gated and operator-run.
use crate::{
    provider,
    store::Store,
    workspace::{LIST_TOOL, READ_TOOL, WRITE_NEW_TOOL},
};
use anyhow::Result;
use serde_json::{json, Value};

pub fn tool_schemas(grants: &[String]) -> Vec<Value> {
    tool_schemas_with_worker(grants, false)
}

pub fn tool_schemas_with_worker(grants: &[String], worker_available: bool) -> Vec<Value> {
    let mut tools = Vec::new();
    if grants.iter().any(|g| g == LIST_TOOL) {
        tools.push(json!({"type":"function","function":{"name":"workspace_list","description":"List up to 128 names and types in one workspace directory; use '.' for the root. Requires operator approval.","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}}}));
    }
    if grants.iter().any(|g| g == READ_TOOL) {
        tools.push(json!({"type":"function","function":{"name":"workspace_read","description":"Request a bounded UTF-8 file read in the workspace. Requires an operator approval.","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}}}));
    }
    if grants.iter().any(|g| g == WRITE_NEW_TOOL) {
        tools.push(json!({"type":"function","function":{"name":"workspace_write_new","description":"Request creation of a new UTF-8 workspace file. Existing files cannot be replaced. Requires an operator approval.","parameters":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"],"additionalProperties":false}}}));
    }
    if grants.iter().any(|g| g == crate::schedule::CAPABILITY) {
        tools.push(json!({"type":"function","function":{"name":"schedule_timer","description":"Sleep before continuing, from one second to seven days.","parameters":{"type":"object","properties":{"seconds":{"type":"integer","minimum":1,"maximum":604800}},"required":["seconds"],"additionalProperties":false}}}));
        tools.push(json!({"type":"function","function":{"name":"schedule_event","description":"Wait for an explicitly signaled named event.","parameters":{"type":"object","properties":{"key":{"type":"string"}},"required":["key"],"additionalProperties":false}}}));
    }
    if grants.iter().any(|g| g == crate::patch_check::TOOL) {
        tools.push(json!({"type":"function","function":{"name":"worker_patch_check","description":"Request a structural check of a previous worker patch. It checks only the structure of one new-file or existing-file edit patch and can compare an edit against a recorded approved read, but never writes files or runs code or tests. Requires operator approval.","parameters":{"type":"object","properties":{"action_id":{"type":"string"},"target":{"type":"string"},"kind":{"type":"string","enum":["new_file","edit","edit_against_read","edit_against_fresh_read"]},"base_action_id":{"type":"string","description":"Required for checks against a recorded read."},"fresh_read_action_id":{"type":"string","description":"Required for edit_against_fresh_read; a later approved read of the same target."}},"required":["action_id","target"],"additionalProperties":false}}}));
    }
    if worker_available && grants.iter().any(|g| g == "claux.worker") {
        tools.push(json!({"type":"function","function":{"name":"request_worker","description":"Request an isolated coding worker for a bounded task. The operator selects its configuration and must approve the exact request.","parameters":{"type":"object","properties":{"prompt":{"type":"string","minLength":1,"maxLength":8192}},"required":["prompt"],"additionalProperties":false}}}));
    }
    tools
}

pub async fn advance(store: &mut Store, agent: &str) -> Result<Value> {
    let messages = store.agent_context(agent)?;
    let tools = tool_schemas(&store.granted_tools(agent)?);
    let (call, config) = store.begin_agent_call(agent, &messages)?;
    match provider::complete(&config, &messages, &tools).await {
        Ok(reply) => {
            let action = store.finish_agent_decision(agent, &call, &reply)?;
            Ok(
                json!({"call_id":call,"action_id":action,"state":store.inspect(agent)?.state,"reply":reply}),
            )
        }
        Err(error) => {
            store.mark_model_call_uncertain_with_diagnostic(
                agent,
                &call,
                provider::failure_diagnostic(&error),
            )?;
            Err(error.context(format!(
                "model call {call} outcome is uncertain; reconcile before continuing"
            )))
        }
    }
}
