//! Worker gate transport. The supervisor supplies parent identity;
//! no authority or agent identity is accepted from a worker message.
use crate::{claux_gate, store::Store};
use anyhow::{ensure, Result};
use serde::Deserialize;
use std::{
    io::{Read, Write},
    net::Shutdown,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const MAX_REQUEST: u64 = 1024 * 1024;
const MAX_RESPONSE: u64 = 4096;
const TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    request_id: String,
    decision: String,
}

/// Handle one connected worker request using supervisor-owned parent identity.
/// The caller must enforce connection and process limits and own the listener.
pub fn handle(store: &mut Store, agent: &str, parent: &str, stream: UnixStream) -> Result<()> {
    handle_with_workspace(store, agent, parent, None, stream)
}

fn handle_with_workspace(
    store: &mut Store,
    agent: &str,
    parent: &str,
    workspace: Option<&std::fs::File>,
    stream: UnixStream,
) -> Result<()> {
    let mut reader = stream.try_clone()?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    let deadline = Instant::now() + TIMEOUT;
    let mut input = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "request deadline exceeded");
        reader.set_read_timeout(Some(remaining))?;
        let mut chunk = [0u8; 8192];
        let count = reader.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        input.extend_from_slice(&chunk[..count]);
        ensure!(input.len() as u64 <= MAX_REQUEST, "request too large");
    }
    claux_gate::journal_decision(store, agent, parent, workspace, input.as_slice(), stream)
}

/// Supervisor-owned listener for a single fixed parent action. Connections,
/// including malformed ones, count against the lifetime quota.
pub struct ManagedListener {
    listener: UnixListener,
    _directory: tempfile::TempDir,
    path: PathBuf,
    agent: String,
    parent: String,
    remaining: usize,
    workspace: Option<std::fs::File>,
}

impl ManagedListener {
    pub fn bind(agent: &str, parent: &str, max_connections: usize) -> Result<Self> {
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
        let directory = tempfile::Builder::new().prefix("ollo-gate-").tempdir()?;
        let path = directory.path().join("gate.sock");
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            _directory: directory,
            path,
            agent: agent.into(),
            parent: parent.into(),
            remaining: max_connections,
            workspace: None,
        })
    }

    /// Bind the exact directory already pinned by the supervisor's sandbox.
    pub fn with_workspace(mut self, workspace: std::fs::File) -> Self {
        self.workspace = Some(workspace);
        self
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn remaining(&self) -> usize {
        self.remaining
    }

    /// Process at most one ready connection. Returns false when none is ready.
    pub fn serve_ready(&mut self, store: &mut Store) -> Result<bool> {
        ensure!(self.remaining > 0, "connection limit exhausted");
        let stream = match self.listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        self.remaining -= 1;
        handle_with_workspace(
            store,
            &self.agent,
            &self.parent,
            self.workspace.as_ref(),
            stream,
        )?;
        Ok(true)
    }
}

/// Forward one gate request; no reply is emitted unless the peer returns a
/// matching denial. Errors and timeouts cause Claux to reject the request.
pub fn forward<R: Read, W: Write>(path: &Path, reader: R, mut writer: W) -> Result<()> {
    ensure!(path.is_absolute(), "socket path must be absolute");
    let stream = UnixStream::connect(path)?;
    forward_connected(stream, reader, &mut writer)
}

/// The launcher alone opts into receiving scoped Read approvals.
pub fn forward_read<R: Read, W: Write>(path: &Path, reader: R, writer: W) -> Result<()> {
    ensure!(path.is_absolute(), "socket path must be absolute");
    forward_connected_policy(UnixStream::connect(path)?, reader, writer, true)
}

/// Forward through an established channel using the same validation rules.
pub fn forward_connected<R: Read, W: Write>(
    stream: UnixStream,
    reader: R,
    writer: W,
) -> Result<()> {
    forward_connected_policy(stream, reader, writer, false)
}

fn forward_connected_policy<R: Read, W: Write>(
    mut stream: UnixStream,
    reader: R,
    mut writer: W,
    allow_read: bool,
) -> Result<()> {
    let mut input = Vec::new();
    reader.take(MAX_REQUEST + 1).read_to_end(&mut input)?;
    let request = claux_gate::parse(&input)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(&input)?;
    stream.shutdown(Shutdown::Write)?;
    let mut bytes = Vec::new();
    stream.take(MAX_RESPONSE + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= MAX_RESPONSE, "response too large");
    let response: Response = serde_json::from_slice(&bytes)?;
    let allowed = allow_read
        && response.decision == "allow"
        && request.tool == "Read"
        && request.read_only
        && request.proposed_decision != "deny"
        && request.cwd == "/workspace";
    ensure!(
        response.request_id == request.request_id && (response.decision == "deny" || allowed),
        "invalid gate response"
    );
    writer.write_all(&bytes)?;
    writer.flush()?;
    Ok(())
}
