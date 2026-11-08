//! Narrow OpenAI-compatible chat adapter. Provider data is never policy.
use anyhow::{bail, ensure, Context, Result};
use reqwest::{redirect::Policy, Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_REQUEST_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Full endpoint, e.g. https://example.invalid/v1/chat/completions.
    pub endpoint: String,
    pub model: String,
    /// Name only; the credential itself is resolved at dispatch time.
    pub credential_env: Option<String>,
    pub max_output_tokens: u32,
    pub timeout_seconds: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ModelReply {
    pub model: Option<String>,
    pub content: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    pub usage: Option<Value>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

impl ProviderConfig {
    pub fn validate(&self) -> Result<()> {
        let url = Url::parse(&self.endpoint).context("invalid provider endpoint")?;
        ensure!(
            url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))),
            "provider endpoint must use HTTPS, except for loopback HTTP"
        );
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "credentials, query strings, and fragments are not allowed in provider endpoint"
        );
        ensure!(
            !self.model.trim().is_empty() && self.model.len() <= 256,
            "invalid model id"
        );
        ensure!(
            (1..=65536).contains(&self.max_output_tokens),
            "max_output_tokens must be 1..=65536"
        );
        ensure!(
            (1..=600).contains(&self.timeout_seconds),
            "timeout_seconds must be 1..=600"
        );
        if let Some(name) = &self.credential_env {
            ensure!(
                !name.is_empty()
                    && name.len() <= 128
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_'),
                "invalid credential environment variable name"
            );
        }
        Ok(())
    }
}

/// Resolves secrets only immediately before the request. Error messages contain
/// neither response bodies nor authorization headers.
pub async fn complete(
    config: &ProviderConfig,
    messages: &[Value],
    tools: &[Value],
) -> Result<ModelReply> {
    config.validate()?;
    ensure!(
        !messages.is_empty() && messages.len() <= 256 && tools.len() <= 64,
        "message or tool count exceeds limit"
    );
    let mut request = json!({"model":config.model,"messages":messages,"max_tokens":config.max_output_tokens,"stream":false});
    if !tools.is_empty() {
        request["tools"] = json!(tools);
        request["parallel_tool_calls"] = json!(false);
    }
    let body = serde_json::to_vec(&request)?;
    ensure!(
        body.len() <= MAX_REQUEST_BYTES,
        "model request exceeds size limit"
    );
    let client = Client::builder()
        .timeout(Duration::from_secs(config.timeout_seconds))
        .redirect(Policy::none())
        .build()?;
    let mut builder = client
        .post(&config.endpoint)
        .header("content-type", "application/json")
        .body(body);
    if let Some(name) = &config.credential_env {
        let key = std::env::var(name).with_context(|| {
            format!("provider credential environment variable {name} is not set")
        })?;
        ensure!(!key.is_empty(), "provider credential is empty");
        builder = builder.bearer_auth(key);
    }
    // reqwest errors may include URLs. The endpoint is validated to exclude secrets.
    let mut response = builder.send().await.context("provider request failed")?;
    if !response.status().is_success() {
        bail!("provider returned HTTP {}", response.status().as_u16());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("provider response interrupted")?
    {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= MAX_RESPONSE_BYTES,
            "provider response exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = serde_json::from_slice(&bytes).context("provider returned invalid JSON")?;
    parse_response(&value)
}

pub fn parse_response(value: &Value) -> Result<ModelReply> {
    let choice = value
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|x| x.first())
        .context("provider returned no choices")?;
    let message = choice
        .get("message")
        .and_then(Value::as_object)
        .context("provider returned no message")?;
    let content = message
        .get("content")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let calls = message
        .get("tool_calls")
        .map(|v| v.as_array().context("invalid tool_calls"))
        .transpose()?;
    let mut tool_calls = Vec::new();
    for call in calls.into_iter().flatten() {
        ensure!(
            call.get("type").and_then(Value::as_str) == Some("function"),
            "unsupported provider tool call"
        );
        let id = call
            .get("id")
            .and_then(Value::as_str)
            .context("tool call missing id")?;
        let function = call.get("function").context("tool call missing function")?;
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .context("tool call missing name")?;
        let raw = function
            .get("arguments")
            .and_then(Value::as_str)
            .context("tool call missing arguments")?;
        ensure!(
            !id.is_empty()
                && id.len() <= 256
                && !name.is_empty()
                && name.len() <= 128
                && raw.len() <= 65536,
            "invalid tool call size"
        );
        let arguments: Value = serde_json::from_str(raw).context("invalid tool call arguments")?;
        ensure!(
            arguments.is_object(),
            "tool call arguments must be an object"
        );
        ensure!(
            !tool_calls
                .iter()
                .any(|previous: &ToolCall| previous.id == id),
            "duplicate tool call id"
        );
        tool_calls.push(ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments,
        });
    }
    ensure!(
        content.is_some() || !tool_calls.is_empty(),
        "provider response has neither content nor tool calls"
    );
    Ok(ModelReply {
        model: value
            .get("model")
            .and_then(Value::as_str)
            .map(str::to_owned),
        content,
        tool_calls,
        finish_reason: choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(str::to_owned),
        usage: value.get("usage").filter(|v| !v.is_null()).cloned(),
    })
}
