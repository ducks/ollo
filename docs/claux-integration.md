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
