# Ollo

Ollo is an early-stage, self-hosted runtime for persistent autonomous agents. The intended design is model-independent, with explicitly authorized capabilities and durable recovery. See [architecture](docs/architecture.md), [state machine](docs/state-machine.md), [security](docs/security.md), and [roadmap](docs/roadmap.md).

## Current status

This is an incomplete foundation with a bounded, operator-started supervisor loop. It provides a SQLite agent store, append-only events, action proposals, per-agent capability grants, exact-action approval records, and conservative unknown-outcome recovery. It can make explicitly requested model turns through a configurable OpenAI-compatible endpoint and persist their responses and reported usage. The `advance` command exposes granted workspace tools to the model and records a proposed action for separate approval and execution. Timer and named-event waits persist across restarts; the supervisor can wake its own due timer and wait for an approval or explicitly signaled event. Mediated workspace reads and create-only writes are available on Unix after a grant and exact approval. Ollo does **not** yet execute arbitrary commands or meet the research demonstration acceptance test. One supervisor owns the database at a time; the separate `approval` client can inspect and decide pending actions while it runs.

## Development

Requires Rust and Cargo. Run the deterministic tests with:

```sh
cargo test --offline
cargo clippy --offline --all-targets -- -D warnings
cargo build --offline
cargo run --offline -- eval run --suite smoke
python tests/mock_agent.py     # binds a local loopback port
python tests/mock_provider.py  # binds a local loopback port
```

A local state-management example (no model calls or tool execution):

```sh
mkdir -p /tmp/ollo-example/workspace
cargo run -- --db /tmp/ollo-example/state.db create \
  --workspace /tmp/ollo-example/workspace --objective 'Prepare a report'
cargo run -- --db /tmp/ollo-example/state.db list
```

All CLI output is JSON. Use `ollo --help` for commands. `configure` stores a provider endpoint, model, credential environment-variable name, response limit, timeout and maximum call count. `ask` makes one tool-free model request, using the agent objective and previous manual conversation. `advance` makes one model turn and can request a granted workspace read or create-only write; the operator must approve and execute it before the next turn. `supervise` runs a bounded sequence of model turns and already-approved workspace actions; it stops for review, approval, waits, limits, or uncertainty. Credentials are read from the named environment variable at request time and are not stored in configuration. Agent records, model messages and action arguments may contain sensitive information; protect the database and backups. The call-count limit is not a dollar or token spending cap.

SQLite uses WAL mode and needs space for the database and its adjacent WAL and shared-memory files. If Ollo reports a WAL shared-memory sizing error, check free space, filesystem quotas, and the reported OS error before retrying. Ollo does not automatically retry a failed database operation or switch journal modes; do not delete WAL files as a recovery shortcut.

An experimental Linux x86-64 `worker-request` / `worker-execute` path can run an approved Claux worker inside a bounded sandbox. The workspace is read-only; bounded file reads require an explicit worker-spec opt-in and a separate `workspace.read` grant, and other worker tools are denied. It is not yet an autonomous coding worker. See [the integration design](docs/claux-integration.md) for setup and limitations.

The `ollo-claux-gate` binary is deny-only by default. A managed worker can opt into the supervised bounded-read policy; the parent action approval does not authorize writes or arbitrary commands. See [the integration design](docs/claux-integration.md) for the remaining work and isolation requirements.

To run the bounded loop, use `ollo --db state.db supervise AGENT_ID --max-steps 32`. By default it returns when approval or a wait is needed. Add `--wait --idle-timeout-seconds 300` to keep the process alive for an approval, due timer, or named event; waiting does not call the model. The `approval signal AGENT_ID --key KEY --payload JSON` command can deliver a matching event while the supervisor owns the database. Event payloads enter the next model context as untrusted data. If the operator grants `agent.schedule`, the model may schedule a timer from one second to seven days or await a named event. These scheduling decisions are journaled and do not grant filesystem or network authority. A stopped or restarted supervisor must still be started again explicitly.

`ollo --db state.db serve --agent AGENT_ID --agent OTHER_ID --max-steps 256 --idle-timeout-seconds 300` serves only the explicitly listed agents, advancing one step per agent per pass. A process manager can restart the same command after a crash; opening the database first performs conservative recovery, and uncertain work remains stopped for reconciliation. Approval and event commands work while it runs. The service exits at its total per-process step limit or idle timeout and emits a JSON report. The step counter resets when restarted; each agent's model-call budget remains durable. Configure any process manager with those limits in mind. Service configuration and automatic startup are not installed or managed by Ollo, and slow model calls can delay other agents because execution is sequential.

While a supervisor owns the database, `ollo --db state.db observe list` and `observe inspect|actions|logs|calls AGENT_ID` provide read-only views without triggering recovery. `observe workspace-write AGENT_ID ACTION_ID` inspects the files associated with an uncertain workspace write while the service remains active. Calls and logs can contain sensitive prompts, responses, and tool data; the output is not redacted. Each command is a separate snapshot, so results can change between commands.

Use `ollo --db state.db approval pause AGENT_ID` to prevent new top-level model calls and action dispatches, and `approval resume AGENT_ID` to allow them again. The durable `dispatch_paused` flag is visible in agent inspection and survives a restart. A pause does not cancel work already dispatched, including work inside an active worker; it takes effect at the next dispatch boundary. Approvals and event signals can still arrive while paused, but they do not clear the pause. The underlying wait, review, or reconciliation state is preserved. A single-agent `supervise` command returns when paused; `serve` continues polling until its idle limit.

For a model call in `outcome_unknown`, inspect the call and reconcile it with `approval reconcile-call AGENT_ID CALL_ID --evidence 'what was checked'`, including while the service runs. The uncertain call still counts against its model-call budget. Reconciliation can make the agent ready for another call, so pause dispatch first if it should remain stopped. Uncertain actions have separate recovery and cleanup requirements.

For an uncertain workspace write, pause dispatch, inspect it with `observe workspace-write`, then record a human decision with `approval reconcile-workspace-write AGENT_ID ACTION_ID --resolution applied|not_applied --evidence 'what was checked'`. This command requires the agent to remain paused and applies only to workspace writes; it does not verify or remove files. Inspect and clean up any leftover staging link in a quiescent workspace before resuming. Other action types use the existing owner-controlled reconciliation path, including worker cleanup.

When an agent reaches `awaiting_review` after a nonempty, normally finished model response, inspect the result and its artifacts. An operator can then use `ollo --db state.db approval complete AGENT_ID --call CALL_ID --evidence 'what was checked'` to accept that exact latest response and mark the agent `completed`, even while the service is running. The evidence is an operator statement, not an automated verifier. Rejected, truncated, empty, or tool-requesting responses cannot be accepted this way. To request another turn instead, use `approval revise AGENT_ID --call CALL_ID --feedback 'what to change'`. Feedback is recorded and does not grant capabilities or approve actions; model-call limits still apply.

For concurrent operator approval, use `ollo --db state.db approval actions AGENT_ID`, followed by `approval allow AGENT_ID ACTION_ID --action-hash HASH --expires-at UNIX_TIME` or `approval deny AGENT_ID ACTION_ID --action-hash HASH`. This client cannot claim actions or run recovery; it does not create or migrate a database. Access is controlled by local operating-system permissions. Do not use the SQLite WAL database on a network filesystem.

Implementation tasks live on the ARF branch in `.arf/specs/`. Run `arf spec list` and `arf spec show roadmap` to inspect them. Specifications describe intended behavior; they do not imply a feature is implemented.

## Workspace reads

The `workspace.read` tool reads at most 8 KiB of UTF-8 from a regular file in the agent's workspace. Grant `workspace.read`, request a relative path with `workspace-read-request`, approve the exact action using its hash, and run `workspace-read-execute`. The result is stored in the action journal and may contain sensitive data. Reads use a directory-relative capability, reject path traversal, final symlinks and multiply linked files, and verify the workspace directory identity. Existing agents created before workspace identity tracking must be explicitly rebound with `pin-workspace` before using this tool. Rebinding changes the policy revision.

The `workspace.write_new` tool creates a new file of at most 8 KiB and never replaces an existing path. Grant `workspace.write_new`, use `workspace-write-new-request`, approve its exact action, then use `workspace-write-new-execute`. Content is included in the action journal and can appear in shell history or process arguments if passed on the command line. A successful result records the file's byte count and SHA-256. An error after dispatch is treated as an unknown outcome: inspect the destination and the workspace's `.ollo-write-ACTION_ID` staging file before reconciling. A crash can leave that staging file behind. Hard linking and directory synchronization must be supported by the workspace filesystem; unsupported or cross-filesystem destinations fail conservatively.

The separate `workspace.list` grant lets an agent request a nonrecursive listing of a directory (`.` means the workspace root), subject to exact approval. Listings contain names and types, at most 128 entries and 32 KiB of serialized entry data; `truncated` indicates incomplete results. Names are sorted after the bounded scan, so a truncated listing is not a stable page. Non-UTF-8 names cause the listing to fail.

These are mediated filesystem operations, not process or network isolation. They assume no hostile concurrent process can mutate the workspace; Ollo does not yet enforce this with an OS sandbox. Filesystem operations can block on an unhealthy filesystem; there is no enforced I/O timeout. Arbitrary commands and overwriting existing files remain unavailable.

## Local capability experiment

Ollo includes an in-process `text.report` capability with two deterministic providers. This is a local experiment, not a general plugin system or an autonomous organization. Each request still requires an operator-owned `text.report` grant and an exact-action approval. After approval, `capability-execute` runs the pinned provider and journals its result; use `actions` and `logs` to inspect the evidence. A request key is scoped to the agent and cannot be reused with different text. Unknown outcomes require reconciliation; the experiment does not fail over after dispatch.

```sh
ollo --db state.db capability-list
ollo --db state.db grant AGENT_ID --tool text.report
ollo --db state.db capability-request AGENT_ID --request-key sample --text 'hello world'
ollo --db state.db actions AGENT_ID  # obtain action ID and exact action_hash
ollo --db state.db approve AGENT_ID ACTION_ID --action-hash HASH --expires-at FUTURE_UNIX_TIME
ollo --db state.db capability-execute AGENT_ID ACTION_ID
ollo --db state.db logs AGENT_ID
```

Providers are trusted code compiled into Ollo; no sandbox is involved. Their availability is currently a local selection input, not a health check. Costs, timeout enforcement, dynamic registration, external operations, and organizations remain unimplemented. See [capability design](docs/capability-architecture.md).

## Runtime evaluations

Run `ollo eval run --suite smoke` for an isolated, deterministic runtime check. It uses scripted model decisions rather than contacting a model; see [evaluation.md](docs/evaluation.md) for the checks, result format, and limits.

## Disposable checkout edits

On Linux, an operator can request and approve a single worker-proposed edit in a separate disposable checkout with `worker-patch-apply-request` and `worker-patch-apply-execute`. The worker stays read-only. See docs/evaluation.md for setup, limits and recovery.

On Linux x86-64, `worker-patch-verify-request` and `worker-patch-verify-execute` run one separately approved offline Cargo integration test against a hash-checked snapshot of the applied edit. See docs/evaluation.md for the spec and sandbox requirements.

An operator can promote a passed runtime verification to a new local feature branch using `worker-patch-promote-request` and `worker-patch-promote-execute`. Ollo reconstructs the tested edit from Git and the journal, leaving the active checkout in place. See docs/evaluation.md for approval, Git requirements and recovery.

## Supervised development coordination

On Linux x86-64, `coordinate AGENT --spec FILE` asks a model to choose a bounded development action, then stops for exact approval. The experiment supports one repair and local review branch creation. See docs/coordination.md for the ten-scenario suite, live Claux and OpenRouter trials, and measurement limits.

## Weight repair experiments

See docs/repair-lab.md for the reproducible benchmark and matched pilot. Earlier experiments and their limitations are recorded in docs/coordination-results.md.
