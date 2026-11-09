//! Request validation for a future supervisor-owned provider bridge.
//! This module does not dispatch requests or grant a model-call budget.
use crate::provider::ProviderConfig;
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

const MAX_BODY: usize = 512 * 1024;

/// Validate a single chat request before any budget reservation or dispatch.
/// Only a deliberately narrow OpenAI-compatible streaming subset is accepted.
/// Worker headers, including authorization, are never returned to the caller.
pub fn validate_request(
    config: &ProviderConfig,
    method: &str,
    path: &str,
    body: &[u8],
) -> Result<Value> {
    config.validate()?;
    ensure!(
        method == "POST" && path == "/v1/chat/completions",
        "unsupported provider route"
    );
    ensure!(body.len() <= MAX_BODY, "provider request too large");
    let value: Value = serde_json::from_slice(body).context("invalid provider request JSON")?;
    let object = value
        .as_object()
        .context("provider request must be an object")?;
    for key in object.keys() {
        ensure!(
            matches!(
                key.as_str(),
                "model"
                    | "messages"
                    | "max_tokens"
                    | "stream"
                    | "stream_options"
                    | "tools"
                    | "parallel_tool_calls"
            ),
            "unsupported provider request field"
        );
    }
    ensure!(
        object.get("model").and_then(Value::as_str) == Some(config.model.as_str()),
        "provider model does not match configured model"
    );
    ensure!(
        object.get("stream").and_then(Value::as_bool) == Some(true),
        "streaming is required"
    );
    let max_tokens = object
        .get("max_tokens")
        .and_then(Value::as_u64)
        .context("max_tokens is required")?;
    ensure!(
        max_tokens > 0 && max_tokens <= config.max_output_tokens as u64,
        "output token limit exceeded"
    );
    let messages = object
        .get("messages")
        .and_then(Value::as_array)
        .context("messages are required")?;
    ensure!(
        !messages.is_empty() && messages.len() <= 256,
        "message count exceeds limit"
    );
    for message in messages {
        let message = message.as_object().context("invalid message")?;
        ensure!(
            matches!(
                message.get("role").and_then(Value::as_str),
                Some("system" | "user" | "assistant" | "tool")
            ),
            "unsupported message role"
        );
        let assistant_tool_calls = message.get("role").and_then(Value::as_str) == Some("assistant")
            && message.get("tool_calls").is_some_and(Value::is_array);
        ensure!(
            message
                .get("content")
                .map_or(assistant_tool_calls, |v| v.is_string() || v.is_null()),
            "only text messages are supported"
        );
        for key in message.keys() {
            ensure!(
                matches!(
                    key.as_str(),
                    "role" | "content" | "tool_calls" | "tool_call_id" | "name"
                ),
                "unsupported message field"
            );
        }
        if let Some(calls) = message.get("tool_calls") {
            ensure!(
                assistant_tool_calls,
                "tool calls require an assistant message"
            );
            let calls = calls.as_array().context("invalid tool calls")?;
            ensure!(
                !calls.is_empty() && calls.len() <= 64,
                "invalid tool call count"
            );
            for call in calls {
                let call = call.as_object().context("invalid tool call")?;
                ensure!(
                    call.keys()
                        .all(|k| matches!(k.as_str(), "id" | "type" | "function")),
                    "unsupported tool call field"
                );
                ensure!(
                    call.get("type").and_then(Value::as_str) == Some("function"),
                    "unsupported tool call type"
                );
                ensure!(
                    call.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty() && s.len() <= 256),
                    "invalid tool call ID"
                );
                let function = call
                    .get("function")
                    .and_then(Value::as_object)
                    .context("invalid tool call function")?;
                ensure!(
                    function
                        .keys()
                        .all(|k| matches!(k.as_str(), "name" | "arguments")),
                    "unsupported function call field"
                );
                ensure!(
                    function
                        .get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty() && s.len() <= 128),
                    "invalid function name"
                );
                ensure!(
                    function
                        .get("arguments")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.len() <= 65536),
                    "invalid function arguments"
                );
            }
        }
    }
    if let Some(tools) = object.get("tools") {
        let tools = tools.as_array().context("invalid tools")?;
        ensure!(tools.len() <= 64, "tool count exceeds limit");
        for tool in tools {
            ensure!(
                tool.get("type").and_then(Value::as_str) == Some("function")
                    && tool.get("function").is_some_and(Value::is_object),
                "unsupported tool type"
            );
        }
    }
    if let Some(parallel) = object.get("parallel_tool_calls") {
        ensure!(
            parallel == &json!(false),
            "parallel tool calls are not allowed"
        );
    }
    if let Some(options) = object.get("stream_options") {
        ensure!(
            options == &json!({"include_usage": true}),
            "unsupported stream options"
        );
    }
    Ok(value)
}
