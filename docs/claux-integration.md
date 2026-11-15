# Claux as an Ollo coding worker

Status: an experimental, explicitly approved Linux x86-64 Claux worker, managed provider and gate listeners, and provider bridge are implemented. The worker workspace is read-only. Bounded file reads require both an explicit opt-in on the approved worker action and a separate `workspace.read` capability; all other tool requests are denied. This is not yet a production-ready or autonomous coding worker.

Ollo's purpose is durable objectives, action journals, scheduling, authorization and evaluation. Claux already provides coding-oriented model/tool orchestration, provider integrations, workspace operations, policy modes, output formats, transcripts and managed tasks. A Claux worker could avoid duplicating that coding harness while preserving Ollo as the supervisor.

## Existing interfaces

Claux supports headless `--print` with JSON output and a separate versioned `--transcript` file. The transcript includes ordered tool inputs and results, timing and usage, and is checkpointed during execution. It can contain sensitive content. Its managed-task commands can start, inspect, attach to, continue and recover tasks, but their current semantics and lifecycle are Claux-owned; they are not an Ollo transaction.

Claux's native filesystem workspace policy and Bash Landlock workspace-write policy are distinct. Bash workspace-write containment still permits host filesystem reads and temporary writes; it does not establish Ollo's no-network requirement. `auto` can fall back when Landlock is unavailable, so it is not an appropriate fail-closed configuration for this worker. As of Claux v20261108.0.0, `--persist-session` and `--resume` support one-shot JSON runs. Completed turns persist session history, but an interrupted turn can leave the session behind its partial transcript; it is not automatic recovery of unknown tool effects.

Claux's optional permission-check hooks ignore failed or invalid responses. The new `--permission-gate` is a distinct fail-closed one-shot interface: it sends the exact tool input, working directory and a unique request ID to a trusted executable, and rejects invalid, failed, timed-out or mismatched responses. It blocks nested agent/task/MCP management and refuses configured plugins and MCP servers. The gate is synchronous with a ten-second deadline, so it is not a durable approval queue; Ollo still needs a bridge that journals a bounded child action, handles human availability and binds an exact approval to the gate request. `--event-log` records metadata-only lifecycle events; the separate transcript may contain sensitive content. Neither is a transactional action journal.

## Worker design and remaining requirements

1. Ollo records a bounded coding task, binary digest, configuration revision, workspace identity, tool permissions and timeout as an approval-gated action before launch.
2. A verified OS-isolated environment contains the worker, workspace, secrets and network according to explicit policy. No Docker socket or unrelated host paths are mounted. If the required isolation cannot be enforced, launch fails closed. Any provider credential/network access must be a narrow, separately controlled channel, not unrestricted tool access.
3. Ollo dispatches one Claux process with a fixed executable and validated configuration. Human approval to launch a broad coding task is not equivalent to approval for arbitrary subsequent side effects. The first iteration must limit the worker to a narrowly authorized workspace-only task; other action-specific approval requires an enforceable bridge.
4. Ollo stores bounded output, versioned transcript metadata, actual exit status and usage. Private transcripts remain operator-controlled artifacts, not public evaluation data.
5. A completed result is evidence, not proof of correctness. Independent tests and file checks determine the task outcome. If the supervisor or worker dies before completion is committed, the action is `outcome_unknown`; inspect the workspace and partial transcript and reconcile before any retry. No blind relaunch.

This integration does not require sharing Rust code, inheriting Claux's session store, or adopting a second supervisor. A pinned local executable is the simplest reversible boundary. Later, an extracted shared library or explicit structured worker protocol could be worthwhile if demonstrated by maintenance needs.

## First self-hosting trial

Use a disposable copy of Ollo's repository with synthetic credentials absent. Give Claux a small, reviewable change and require an independently run test in a constrained sandbox. The test passes only if the actual repository diff and verifier meet declared checks; a model's claim is insufficient. Record workspace and binary hashes, model/provider settings, grants, human approvals, actual commands, runtime, reported token usage, and errors. Run the same task through Ollo's native worker and Claux only once both satisfy the same isolation and permission boundaries; otherwise describe differences rather than treating the comparison as controlled.

Ollo now has a narrow `approval` client that can inspect and decide existing pending actions while the supervisor owns the database. It does not start work or perform recovery. This removes one coordination obstacle, but a running Claux worker still needs nested-action state and a fail-closed bridge; granting its parent action must not authorize arbitrary child actions.

Open questions: sandbox availability and policy, safe provider credential transport, durable nested approvals within the gate deadline, exact scope of each worker capability, and attribution of model requests and tool effects. Long-lived autonomous self-modification, production access, and publishing changes are outside this initial experiment.

## Deny-only protocol adapter

Build with `cargo build --bins` and pass the absolute path to `ollo-claux-gate` as Claux’s `--permission-gate`. In this standalone invocation it validates the versioned request and returns a request-bound denial for every tool call, including calls Claux would otherwise allow. Invalid or oversized input fails closed without printing request contents. The standalone invocation does not consult the Ollo database; the managed launcher uses the separate supervised socket mode. The gate is not a sandbox or a substitute for network and filesystem isolation.

### Local protocol smoke test

Build Ollo with `cargo build --bins`, then run:

```sh
python3 tests/claux_gate_smoke.py /absolute/path/to/claux /absolute/path/to/ollo-claux-gate
```

The test starts an OpenAI-compatible mock on loopback and runs Claux in a temporary workspace. It requests a file write with Claux's own permission mode set to bypass, checks the Ollo gate's denial, checks that the file was not created, and verifies that the mock model receives the denial. It needs permission to bind a loopback socket and uses no paid model. This is a protocol test, not proof of sandbox isolation or durable approval integration.

### Binding a child request

The gate library can compute a domain-separated SHA-256 binding over the complete validated request, supervisor-owned agent and parent-action IDs, and policy revision. The request ID, tool, input, working directory, read-only flag, and Claux's proposed decision are all included. Input objects use the JSON serialization used by Ollo; this is an Ollo-specific format, not a portable signature protocol. A digest is not a secret or proof of approval, and may reveal low-entropy inputs through guessing. The supervisor must supply and verify the parent identity and current policy; neither comes from the gate request. The supervisor records this binding with each gate decision; it is not itself an authorization.

The child journal records allowed and denied decisions beneath an active `claux.worker` action without storing the tool input. The parent action must explicitly opt into workspace reads, and the agent must also hold `workspace.read`; neither grants write or shell authority. Allowed requests are one-shot and cannot be replayed; duplicate denials remain idempotent. Operators can inspect decisions while the supervisor owns the database with `ollo --db state.db approval claux-children AGENT_ID PARENT_ACTION_ID`. An allowed decision records authorization, not proof that Claux actually completed the read. Human approval of individual tool calls remains unimplemented.


### Unix-socket transport

On Unix, `ollo-claux-gate --socket /absolute/path` forwards one bounded request and accepts only a matching denial by default. The launcher opts into matching Read approvals only when the approved spec enables them. The supervisor calls `claux_ipc::handle` on an accepted stream with its own agent and parent identifiers; the journal commit precedes the response. Invalid, oversized, mismatched, unauthorized, unavailable, or timed-out responses fail closed. Claux clears the gate environment and invokes the configured executable without arguments, so the launcher provides a fixed gate entry point for the socket.

The transport does not authenticate peers. The managed listener uses a private temporary directory, binds the supervisor-selected parent and workspace, and counts invalid connections against its quota; it must not be exposed to untrusted host processes. The experimental launcher mounts the gate endpoint into the private network and mount namespaces, while the database is not mounted. There is no approval-to-allow path for writes or commands and no automatic retry.

The socket tests are ignored by default because some sandboxes forbid socket I/O. Run them on a host permitting local Unix sockets and loopback, with a built Claux binary:

```sh
OLLO_TEST_CLAUX=/absolute/path/to/claux cargo test --offline --test claux_ipc -- --ignored
```

The real-Claux test uses a loopback mock model, checks that the write does not occur, and verifies the supervisor's denial record.

The local host has Bubblewrap, but its presence alone does not establish the resource and syscall restrictions required by Ollo’s [security design](security.md). A delegated per-worker cgroup was verified in a disposable user systemd scope. No fallback launches Claux on the host. The experimental launcher has a real-process mock-provider test, but its `/usr` mount is the host filesystem rather than a pinned image and it is not production-ready.

### Worker resource boundary groundwork

On Linux, `worker_cgroup::WorkerCgroup` creates a new child beneath an operator-provided cgroup v2 delegation. It requires kernel-backed cgroup v2, configures and reads back `memory.max`, `memory.swap.max`, `pids.max`, and `cpu.max`, and requires `cgroup.kill`. Setup fails if any control is unavailable. Explicit shutdown kills descendants, waits for the kernel to report an empty group, and reports failure if removal cannot be confirmed. On drop it makes a best-effort cleanup attempt. On the next supervisor open, recovery attempts to clean cgroups whose identities were recorded for uncertain actions.

The resource component can prepare a trusted command to place its child in the group between fork and exec; a placement error aborts process creation. The launcher uses a fresh command and keeps the group alive. It is still experimental and does not yet satisfy every production isolation requirement. This hook does not itself provide a sandbox or authorize a command. Tests against an actual delegated cgroup require a writable test subtree:

```sh
OLLO_TEST_CGROUP=/path/to/delegated/cgroup cargo test --offline --test worker_cgroup -- --ignored
```

The test must use a dedicated disposable delegation, not a production workload group. It passed on this host using a temporary delegated user systemd scope: the test configured real kernel limits, launched a process into the group, killed it through the group, and verified removal.

On a Linux host with a user systemd manager that permits cgroup delegation, one way to create a disposable test scope is:

```sh
systemd-run --user --scope -p Delegate=yes --working-directory="$PWD" --quiet /bin/sh -ec '
  cg=/sys/fs/cgroup$(sed -n "s/^0:://p" /proc/self/cgroup)
  mkdir "$cg/harness"
  printf 0 > "$cg/harness/cgroup.procs"
  printf "+cpu +memory +pids" > "$cg/cgroup.subtree_control"
  OLLO_TEST_CGROUP="$cg" cargo test --offline --test worker_cgroup -- --ignored
'
```

Run this from the Ollo repository. The scope must have the CPU, memory, and PID controllers delegated; the command fails if they are unavailable.

### Offline seccomp filter groundwork

On Linux x86-64, `worker_seccomp::write_filter` emits a classic BPF filter for an offline worker. It checks the architecture and rejects the x32 ABI, blocks selected high-risk syscalls and new namespaces, permits Unix sockets for the gate, and rejects other socket families. It is a deny-list defense in depth, not a complete sandbox or a guarantee against kernel vulnerabilities. The launcher uses the IPv4 relay variant of this filter; unsupported architectures have no fallback. The filter must be combined with controlled mounts, a private network namespace, a cgroup, lifecycle management, and authorization.

An opt-in integration test installs the filter inside Bubblewrap and checks Unix sockets, network sockets, namespace creation, and x32 rejection. On a host where Bubblewrap and user scopes work, run:

```sh
systemd-run --user --scope --working-directory="$PWD" --quiet cargo test --offline --test worker_seccomp -- --ignored
```

This test passed on the development host. See the [kernel seccomp documentation](https://www.kernel.org/doc/html/latest/userspace-api/seccomp_filter.html) and [Bubblewrap's security notes](https://github.com/containers/bubblewrap#security) for the limits of these controls.

A separate opt-in test combines the cgroup, Bubblewrap, seccomp, and managed gate. It starts the real Claux binary with `--help` inside the sandbox, then uses a scripted process in the same sandbox to send a tool request through the gate and verifies the journaled denial. This validates component compatibility; it is not a Claux model run or a production launcher. Run it in a disposable delegated scope:

```sh
systemd-run --user --scope -p Delegate=yes --working-directory="$PWD" --quiet /bin/sh -ec '
  cg=/sys/fs/cgroup$(sed -n "s/^0:://p" /proc/self/cgroup)
  mkdir "$cg/harness"
  printf 0 > "$cg/harness/cgroup.procs"
  printf "+cpu +memory +pids" > "$cg/cgroup.subtree_control"
  OLLO_TEST_CGROUP="$cg" OLLO_TEST_CLAUX=/absolute/path/to/claux cargo test --offline --test worker_sandbox -- --ignored
'
```

### Isolated mock-provider model turn

`tests/worker_model_turn.rs` runs a real Claux one-shot turn inside Bubblewrap with the cgroup, seccomp filter, and managed gate. A test-only `socat` process forwards namespace-local IPv4 loopback traffic through a Unix socket to a mock provider. The provider requests a `Write`; the test verifies that Claux invokes Ollo's gate, the denial is journaled and returned to the model, and no workspace file is created. It makes no paid API calls. Run it in a disposable delegated scope as above, replacing the test command with:

```sh
OLLO_TEST_CGROUP="$cg" OLLO_TEST_CLAUX=/absolute/path/to/claux cargo test --offline --test worker_model_turn -- --ignored
```

The relay filter permits IPv4 generally, not just loopback; it is safe for this fixture only because Bubblewrap creates a private network namespace with no external interfaces. The namespace-local raw relay and mock provider are **test fixtures**. The host-side supervisor bridge validates and journals mock requests; the relay itself does not enforce policy. The experimental launcher now uses a managed provider listener with a private socket and request deadline. It must not rely on the seccomp filter alone to restrict destinations.

### Provider request policy groundwork

`provider_bridge::validate_request` checks a narrow streaming chat request against the supervisor's configured model and output-token cap. It accepts text messages and function tools, rejects other routes and unsupported request fields, and returns parsed JSON for a future bridge to serialize. The test fixture's actual Claux requests are checked against this policy. Worker HTTP headers must not be forwarded to a provider; credentials must be added by the supervisor.

The supervisor bridge now parses a bounded HTTP request, validates it against the configured model, atomically reserves a call beneath the active worker, and sends a fresh request to the fixed configured endpoint without forwarding worker headers. Credentials are resolved by the supervisor. It buffers a bounded SSE response, checks for completion, records available token usage, and only then replays it to the worker; it does not yet provide live streaming. Failed or interrupted calls consume the call budget and require reconciliation. The isolated Claux fixture now routes its mock calls through this bridge. The managed listener and launcher are experimental; dollar budgets and comprehensive usage accounting are not implemented.

Worker model-call records use a generic lifecycle and retain the actual parent tool identity (for example, `claux.worker`) in audit metadata. The supervisor, not a worker request, selects the expected worker type, and reservation checks it against the already approved and running parent. Claux-specific gate parsing and denial journaling live in the Claux adapter; the existing `claux_child_requests` table remains for schema compatibility. If both a parent and model call become uncertain, reconciling one does not clear the other's reconciliation requirement.

The bridge buffers the complete bounded SSE response before replaying it; this is not live streaming. The managed listener supplies a request deadline and the launcher stops the worker when dispatch fails or becomes uncertain. It is not yet a production-ready launcher.


## Running the experimental worker

The launcher requires Linux x86-64, Bubblewrap at `/usr/bin/bwrap`, socat at `/usr/bin/socat`, the host `/usr` and `/lib` layout used by the launcher, and a writable delegated cgroup v2 subtree with CPU, memory, and PID controllers. Build Ollo and use an absolute path to a Claux binary and to `target/debug/ollo-claux-gate`. Configure the agent's provider and call-count budget first. The supervisor reads provider credentials from its configured environment variable; the worker receives only a local placeholder.

Create a JSON spec containing the following fields, replacing the paths, hashes, and values for the host. `claux_sha256` and `gate_sha256` are the lowercase output of `sha256sum` for the respective binaries. Prompt contents and paths are stored in the action journal.

```json
{
  "claux_path": "/absolute/path/to/claux",
  "claux_sha256": "<sha256>",
  "gate_path": "/absolute/path/to/ollo-claux-gate",
  "gate_sha256": "<sha256>",
  "cgroup_parent": "/path/to/delegated/cgroup",
  "prompt": "Describe the supplied objective.",
  "timeout_seconds": 60,
  "memory_bytes": 536870912,
  "max_processes": 32,
  "cpu_quota_us": 100000,
  "max_model_calls": 2,
  "max_gate_calls": 4,
  "allow_workspace_read": true
}
```

Grant `claux.worker` and, if enabling reads, `workspace.read` before proposing the action. Then run `ollo --db state.db worker-request AGENT_ID --spec spec.json`, inspect the resulting action and approve its exact hash, then run `ollo --db state.db worker-execute AGENT_ID ACTION_ID --spec spec.json`. The same spec must be supplied for execution. The worker is bounded and its provider calls and denied gate requests are journaled. A zero exit marks the **process** successful and includes `verified: false`; it does not verify task completion.

The workspace is mounted read-only. By default every worker tool call is denied. When `allow_workspace_read` is explicitly approved and `workspace.read` is separately granted, Claux may read regular, single-link workspace files of at most 8 KiB. Traversal, symlinks, mount crossings, larger files, and all other tools are denied. The launcher asks Claux to enforce its own workspace-only native filesystem policy as an additional layer. Linux `openat2` support is required for this policy; unavailable or failed checks deny the request. A hostile concurrent host process changing workspace files between authorization and execution is not prevented by this check. It is not ready for production or self-modification: it mounts the host `/usr` rather than a pinned image, uses a seccomp deny-list, buffers SSE responses, has no dollar budget or live streaming, and a crash between cgroup creation and kernel-identity recording can require operator inspection. Normal cancellation kills the group and leaves the action requiring reconciliation. `worker-execute` is an operator-driven process, not a persistent scheduler.

### Supervisor crash evidence

Before spawning a worker, the launcher records a `worker_cgroup_allocated` event containing its action ID and the cgroup path, device, and inode. When Ollo reopens the database or runs recovery, it attempts cleanup for recorded cgroups belonging to uncertain actions. It checks the delegated parent, generated name, cgroup v2 filesystem, device, and inode before killing any remaining processes and removing the group. A mismatch or cleanup error is recorded as `worker_cgroup_cleanup_failed` and blocks action reconciliation; a successful cleanup is recorded as `worker_cgroup_cleaned`. Cleanup does not resolve the action outcome.

An opt-in test kills the actual supervisor after Claux starts, inserts a disposable surviving test process into the recorded cgroup, verifies that an identity mismatch leaves it untouched, and then verifies cleanup with the correct identity. It also confirms that the action remains uncertain until explicitly reconciled. Run it using the disposable delegated-scope setup above, substituting `cargo test --offline --test managed_worker_crash -- --ignored`. Before creating a cgroup, the launcher records a `worker_cgroup_planned` intent with its chosen path. If a crash occurs before kernel identity is recorded, recovery resolves the intent automatically when the path is absent. If the path exists without a recorded identity, Ollo leaves it untouched, marks the action uncertain, and requires operator inspection; it cannot safely prove that an unverified group belongs to that attempt. Once an operator has dealt with the path, reconciliation retries the intent check.

An operator may also run a previously approved worker as part of a bounded single-agent supervisor invocation with `ollo --db state.db supervise AGENT_ID --allow-workers`. The flag does not propose a worker or grant authority: the `claux.worker` capability, exact approval, pinned binaries, provider configuration, and all launcher checks still apply. Without the flag the supervisor stops at that action. The supervisor waits for the worker to finish, counts it as one action attempt, journals its unverified output through the existing launcher, and uses the same uncertain-outcome recovery on failure or interruption. The multi-agent `serve` loop does not enable worker dispatch; its fairness requires a separate design for long-running workers. An agent can request a worker only when the supervisor also receives an operator-selected JSON template via `--worker-template PATH` and the agent holds `claux.worker`. The template uses the same fields as `worker-request`; the model supplies only the prompt, which replaces the template prompt. Ollo snapshots the complete resulting specification as an approval-pending action. A restart does not change the pending action, and approval covers the exact prompt, executable identities, limits, and settings. The template is not a system prompt and its original prompt is not preserved. If a worker is approved, a later `--allow-workers` supervisor invocation can dispatch it without reloading the template. The worker remains read-only and does not independently verify its results.
