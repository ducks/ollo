# Claux as an Ollo coding worker

Status: the deny-only gate and concurrent approval client are implemented; the Claux worker and approval bridge are proposed.

Ollo's purpose is durable objectives, action journals, scheduling, authorization and evaluation. Claux already provides coding-oriented model/tool orchestration, provider integrations, workspace operations, policy modes, output formats, transcripts and managed tasks. A Claux worker could avoid duplicating that coding harness while preserving Ollo as the supervisor.

## Existing interfaces

Claux supports headless `--print` with JSON output and a separate versioned `--transcript` file. The transcript includes ordered tool inputs and results, timing and usage, and is checkpointed during execution. It can contain sensitive content. Its managed-task commands can start, inspect, attach to, continue and recover tasks, but their current semantics and lifecycle are Claux-owned; they are not an Ollo transaction.

Claux's native filesystem workspace policy and Bash Landlock workspace-write policy are distinct. Bash workspace-write containment still permits host filesystem reads and temporary writes; it does not establish Ollo's no-network requirement. `auto` can fall back when Landlock is unavailable, so it is not an appropriate fail-closed configuration for this worker. As of Claux v20261108.0.0, `--persist-session` and `--resume` support one-shot JSON runs. Completed turns persist session history, but an interrupted turn can leave the session behind its partial transcript; it is not automatic recovery of unknown tool effects.

Claux's optional permission-check hooks ignore failed or invalid responses. The new `--permission-gate` is a distinct fail-closed one-shot interface: it sends the exact tool input, working directory and a unique request ID to a trusted executable, and rejects invalid, failed, timed-out or mismatched responses. It blocks nested agent/task/MCP management and refuses configured plugins and MCP servers. The gate is synchronous with a ten-second deadline, so it is not a durable approval queue; Ollo still needs a bridge that journals a bounded child action, handles human availability and binds an exact approval to the gate request. `--event-log` records metadata-only lifecycle events; the separate transcript may contain sensitive content. Neither is a transactional action journal.

## Proposed first worker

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

Build with `cargo build --bins` and pass the absolute path to `ollo-claux-gate` as Claux’s `--permission-gate`. It validates the versioned request and returns a request-bound denial for every tool call, including calls Claux would otherwise allow. Invalid or oversized input fails closed without printing request contents. It does not consult the Ollo database or approve actions; it exists to exercise the protocol and cannot yet perform useful tool work. The gate is not a sandbox or a substitute for network and filesystem isolation.

### Local protocol smoke test

Build Ollo with `cargo build --bins`, then run:

```sh
python3 tests/claux_gate_smoke.py /absolute/path/to/claux /absolute/path/to/ollo-claux-gate
```

The test starts an OpenAI-compatible mock on loopback and runs Claux in a temporary workspace. It requests a file write with Claux's own permission mode set to bypass, checks the Ollo gate's denial, checks that the file was not created, and verifies that the mock model receives the denial. It needs permission to bind a loopback socket and uses no paid model. This is a protocol test, not proof of sandbox isolation or durable approval integration.

### Binding a child request

The gate library can compute a domain-separated SHA-256 binding over the complete validated request, supervisor-owned agent and parent-action IDs, and policy revision. The request ID, tool, input, working directory, read-only flag, and Claux's proposed decision are all included. Input objects use the JSON serialization used by Ollo; this is an Ollo-specific format, not a portable signature protocol. A digest is not a secret or proof of approval, and may reveal low-entropy inputs through guessing. The supervisor must supply and verify the parent identity and current policy; neither comes from the gate request. This binding is not yet stored or used to authorize execution.

A future child-action journal must track requests separately from the parent action: record the binding and decision before responding, consume any exact approval atomically, and preserve uncertain outcomes if Claux or its supervisor exits after permission is granted. Claux's current ten-second gate deadline also means a human cannot be assumed to respond in time. Late approvals must not silently authorize a different request or a replay with a new request ID. Until these lifecycle and isolation boundaries are implemented, the gate always denies.
