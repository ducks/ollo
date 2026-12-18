//! Request validation for a future supervisor-owned provider bridge.
//! This module does not dispatch requests or grant a model-call budget.
use crate::provider::FailureDiagnostic;
use crate::{provider::ProviderConfig, store::Store};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

const MAX_BODY: usize = 512 * 1024;

/// The supervisor selects `worker_tool`; it must never come from a request.
pub fn reserve(
    store: &mut Store,
    agent: &str,
    parent: &str,
    worker_tool: &str,
    method: &str,
    path: &str,
    body: &[u8],
) -> Result<(String, ProviderConfig, Value)> {
    store.begin_worker_model_call(agent, parent, worker_tool, |config| {
        validate_request(config, method, path, body)
    })
}

pub fn finish(
    store: &mut Store,
    agent: &str,
    parent: &str,
    call: &str,
    success: bool,
    bytes: usize,
    usage: Option<Value>,
) -> Result<()> {
    store.finish_worker_model_call(agent, parent, call, success, bytes, usage, None)
}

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

const MAX_HEADERS: usize = 16 * 1024;
const MAX_RESPONSE: usize = 2 * 1024 * 1024;

/// Parse exactly one bounded, content-length-framed HTTP/1.1 request. The
/// listener must also enforce a deadline on the underlying transport.
fn read_http(mut reader: impl std::io::Read) -> Result<(String, String, Vec<u8>)> {
    let mut header = Vec::new();
    let mut byte = [0u8; 1];
    while !header.ends_with(b"\r\n\r\n") {
        ensure!(header.len() < MAX_HEADERS, "request headers too large");
        reader.read_exact(&mut byte)?;
        header.push(byte[0]);
    }
    let text = std::str::from_utf8(&header).context("invalid HTTP headers")?;
    ensure!(text.is_ascii(), "invalid HTTP headers");
    let mut lines = text.split("\r\n");
    let first = lines.next().context("missing request line")?;
    let mut first = first.split(' ');
    let method = first.next().context("missing method")?;
    let path = first.next().context("missing path")?;
    ensure!(
        first.next() == Some("HTTP/1.1") && first.next().is_none(),
        "invalid request line"
    );
    let mut length = None;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').context("invalid HTTP header")?;
        ensure!(
            !name.is_empty()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !value.bytes().any(|b| b < 32 && b != b'\t'),
            "invalid HTTP header"
        );
        if name.eq_ignore_ascii_case("transfer-encoding") || name.eq_ignore_ascii_case("expect") {
            anyhow::bail!("unsupported HTTP framing");
        }
        if name.eq_ignore_ascii_case("content-length") {
            ensure!(length.is_none(), "duplicate content length");
            let raw = value.trim();
            ensure!(
                !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()),
                "invalid content length"
            );
            length = Some(raw.parse::<usize>().context("invalid content length")?);
        }
    }
    let length = length.context("content length required")?;
    ensure!(length > 0 && length <= MAX_BODY, "invalid request length");
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok((method.to_owned(), path.to_owned(), body))
}

/// Serve one connection. The caller controls the listener, worker identity,
/// and read/write deadlines. No worker-supplied header reaches the provider.
/// The bounded SSE response is buffered until its journal completion commits;
/// the SSE stream is then replayed to the worker, rather than sent live.
pub async fn serve_one<R: std::io::Read, W: std::io::Write>(
    store: &mut Store,
    agent: &str,
    parent: &str,
    worker_tool: &str,
    reader: R,
    writer: W,
) -> Result<()> {
    serve_one_with_timeout(
        store,
        agent,
        parent,
        worker_tool,
        reader,
        writer,
        std::time::Duration::from_secs(600),
    )
    .await
}

async fn serve_one_with_timeout<R: std::io::Read, W: std::io::Write>(
    store: &mut Store,
    agent: &str,
    parent: &str,
    worker_tool: &str,
    reader: R,
    mut writer: W,
    deadline: std::time::Duration,
) -> Result<()> {
    let started = std::time::Instant::now();
    let (method, path, body) = read_http(reader)?;
    let (call, config, request) =
        reserve(store, agent, parent, worker_tool, &method, &path, &body)?;
    let result = match tokio::time::timeout(
        deadline.saturating_sub(started.elapsed()),
        fetch_stream(&config, &request),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err(FailureDiagnostic::Timeout.into()),
    };
    match result {
        Ok((payload, usage)) => {
            finish(store, agent, parent, &call, true, payload.len(), usage)?;
            writer.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )?;
            writer.write_all(&payload)?;
            writer.flush()?;
            Ok(())
        }
        Err(err) => {
            store
                .finish_worker_model_call(
                    agent,
                    parent,
                    &call,
                    false,
                    0,
                    None,
                    Some(crate::provider::failure_diagnostic(&err)),
                )
                .context("cannot journal uncertain provider call")?;
            Err(err)
        }
    }
}

async fn fetch_stream(
    config: &ProviderConfig,
    request: &Value,
) -> Result<(Vec<u8>, Option<Value>)> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(config.timeout_seconds))
        .build()?;
    let mut builder = client
        .post(&config.endpoint)
        .header("content-type", "application/json")
        .json(request);
    if let Some(name) = &config.credential_env {
        let key = std::env::var(name).context("provider credential unavailable")?;
        ensure!(!key.is_empty(), "provider credential unavailable");
        builder = builder.bearer_auth(key);
    }
    let mut response = builder.send().await.map_err(|e| {
        if e.is_timeout() {
            FailureDiagnostic::Timeout
        } else {
            FailureDiagnostic::Transport
        }
    })?;
    if !response.status().is_success() {
        return Err(FailureDiagnostic::Http {
            status: response.status().as_u16(),
        }
        .into());
    }
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    ensure!(
        mime.split(';')
            .next()
            .is_some_and(|x| x.trim().eq_ignore_ascii_case("text/event-stream")),
        "provider did not return an event stream"
    );
    let mut payload = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| {
        if e.is_timeout() {
            FailureDiagnostic::Timeout
        } else {
            FailureDiagnostic::ResponseInterrupted
        }
    })? {
        ensure!(
            payload.len().saturating_add(chunk.len()) <= MAX_RESPONSE,
            "provider response too large"
        );
        payload.extend_from_slice(&chunk);
    }
    let text = std::str::from_utf8(&payload).context("invalid provider event stream")?;
    let mut done = false;
    let mut usage = None;
    for line in text.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            let data = data.trim();
            if data == "[DONE]" {
                ensure!(!done, "duplicate stream completion");
                done = true;
                continue;
            }
            ensure!(!done, "data after stream completion");
            let event: Value = serde_json::from_str(data).context("invalid provider event")?;
            if let Some(raw) = event.get("usage").and_then(Value::as_object) {
                let mut counts = serde_json::Map::new();
                for name in ["prompt_tokens", "completion_tokens", "total_tokens"] {
                    if let Some(n) = raw.get(name).and_then(Value::as_u64) {
                        counts.insert(name.into(), json!(n));
                    }
                }
                if !counts.is_empty() {
                    usage = Some(Value::Object(counts));
                }
            }
        }
    }
    ensure!(done, FailureDiagnostic::ResponseInterrupted);
    Ok((payload, usage))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn http_framing_rejects_ambiguous_requests() {
        let valid=b"POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer ignored\r\nContent-Length: 2\r\n\r\n{}";
        let (method, path, body) = read_http(valid.as_slice()).unwrap();
        assert_eq!(
            (method.as_str(), path.as_str(), body.as_slice()),
            ("POST", "/v1/chat/completions", b"{}".as_slice())
        );
        for invalid in [
            b"POST / HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}".as_slice(),
            b"POST / HTTP/1.1\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n{}",
            b"POST / HTTP/1.1\r\nContent-Length: 9\r\n\r\n{}",
            b"POST / HTTP/1.1\r\nContent-Length: 0\r\n\r\n",
            b"POST / HTTP/1.1\r\n Content-Length: 2\r\n\r\n{}",
        ] {
            assert!(read_http(invalid).is_err());
        }
    }
}

#[cfg(unix)]
mod listener {
    use super::*;
    use std::{
        io::{self, Read},
        os::unix::net::{UnixListener, UnixStream},
        path::{Path, PathBuf},
        time::{Duration, Instant},
    };

    struct DeadlineReader {
        stream: UnixStream,
        deadline: Instant,
    }
    impl Read for DeadlineReader {
        fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "request deadline exceeded",
                ));
            }
            self.stream.set_read_timeout(Some(left))?;
            self.stream.read(bytes)
        }
    }

    /// Private, quota-limited listener owned by a single supervisor and parent.
    pub struct ManagedListener {
        listener: UnixListener,
        _directory: tempfile::TempDir,
        path: PathBuf,
        agent: String,
        parent: String,
        worker_tool: String,
        remaining: usize,
    }
    impl ManagedListener {
        pub fn bind(
            agent: &str,
            parent: &str,
            worker_tool: &str,
            max_connections: usize,
        ) -> Result<Self> {
            ensure!(
                (1..=10000).contains(&max_connections),
                "invalid connection limit"
            );
            for id in [agent, parent] {
                ensure!(
                    uuid::Uuid::parse_str(id)?.get_version_num() == 4,
                    "invalid parent identity"
                );
            }
            ensure!(
                !worker_tool.is_empty()
                    && worker_tool.len() <= 128
                    && worker_tool
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
                "invalid worker identity"
            );
            let directory = tempfile::Builder::new()
                .prefix("ollo-provider-")
                .tempdir()?;
            let path = directory.path().join("provider.sock");
            let listener = UnixListener::bind(&path)?;
            listener.set_nonblocking(true)?;
            Ok(Self {
                listener,
                _directory: directory,
                path,
                agent: agent.into(),
                parent: parent.into(),
                worker_tool: worker_tool.into(),
                remaining: max_connections,
            })
        }
        pub fn path(&self) -> &Path {
            &self.path
        }
        pub fn remaining(&self) -> usize {
            self.remaining
        }
        /// Process one ready connection; failures consume quota and fail closed.
        pub async fn serve_ready(&mut self, store: &mut Store) -> Result<bool> {
            self.serve_ready_with_timeout(store, Duration::from_secs(600))
                .await
        }

        pub async fn serve_ready_with_timeout(
            &mut self,
            store: &mut Store,
            timeout: Duration,
        ) -> Result<bool> {
            ensure!(!timeout.is_zero(), "worker deadline exceeded");
            ensure!(self.remaining > 0, "connection limit exhausted");
            let stream = match self.listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) => return Err(e.into()),
            };
            self.remaining -= 1;
            stream.set_write_timeout(Some(Duration::from_secs(5)))?;
            let reader = DeadlineReader {
                stream: stream.try_clone()?,
                deadline: Instant::now() + Duration::from_secs(5).min(timeout),
            };
            super::serve_one_with_timeout(
                store,
                &self.agent,
                &self.parent,
                &self.worker_tool,
                reader,
                stream,
                timeout,
            )
            .await?;
            Ok(true)
        }
    }
}
#[cfg(unix)]
pub use listener::ManagedListener;
