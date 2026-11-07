# Architecture

## Scope

A single local supervisor manages independently configured agents. The model proposes typed actions; deterministic code validates and journals each one before a separate sandbox executes it. SQLite stores authoritative execution state. No model controls its own authorization, scheduler, resource limits, or recovery policy. Research objectives use user-provided local material in milestone one: sandbox networking is disabled, and the runtime cannot pretend to have searched the web.

Pion is an inspiration for sustained operation, not a specification for its private implementation. Claux already has model adapters, SQLite sessions, tool policies and managed tasks, but its current managed task recovery and coding-oriented execution do not themselves implement the durable, multi-agent runtime specified here. If this is a separate project, reuse proven ideas and evaluate extraction or integration of those components; do not assume current Claux internals are a stable library.

## Boundaries

One Rust package with modules for CLI, supervisor, store, context, policy, provider, and sandbox. Split crates only when a real reuse boundary emerges. The supervisor is the only execution owner (process lock plus per-agent database claims); CLI mutations use SQLite transactions and may run while it is active. The supervisor owns provider credentials, and the model is not shown them. The tool sandbox receives only a per-agent workspace and explicitly permitted inputs, not the database, environment, container socket, or host home directory.

A model adapter accepts bounded messages and declared tool schemas; returns assistant text, proposed tool calls, usage, and provider metadata; and preserves provider-specific errors. Start with one configurable OpenAI-compatible HTTP endpoint and a deterministic in-process test provider. Streaming is optional for the first adapter and must not cause partial output to be committed as a complete decision.

Persistent objects: agents (identity, objective, pinned policy/config revision, workspace, state), agent events (monotonic sequence), model requests/responses/usage, action journal (canonical input, policy and execution status, outcome), approvals (exact action hash, revision, expiry, decision), wakeups, and resource reservations/usage. Use transactions for each state transition and associated event. Store untrusted model and tool text as data, label its provenance when constructing context, and protect operator access to the database and logs.

Context initially comprises the immutable objective and constraints, bounded recent events and explicit working notes, together with pending action/results. Keep the authoritative journal independent of summaries; defer retrieval and model-written summaries until needed. Output and input limits must be enforced before database storage and context assembly.

Scheduling: a persisted wake time, external event inbox and approval wakeups; the supervisor sleeps until an event or next deadline. CLI event injection is enough for the initial external-event path. No periodic model calls merely to remain alive.

## Budget semantics

Before a model call, reserve a configured worst-case token/output and cost budget. Enforce token and call limits locally, using provider-reported usage to settle; where price or usage is unavailable, a hard dollar cap cannot be guaranteed. Do not start a call if a configured hard budget cannot be bounded. Meter tool wall time/output and sandbox CPU/memory/PIDs/disk to the extent the chosen backend enforces them; fail closed when a required restriction is unavailable.

## Export

Use the SQLite backup API or a quiesced consistent backup, plus a versioned manifest and workspace artifacts. Exclude secrets by default, reject path traversal and links on import, and do not automatically resume imported agents. Agent-owned background processes must be stopped before taking a consistent workspace snapshot; otherwise export must fail or clearly represent a non-atomic snapshot. Portable execution across architectures and sandbox backends is not promised.

## Reference approaches

- Pion provides a real-world example of long-running autonomous operation: https://andonlabs.com/blog/why-we-built-pion
- Temporal's activity guidance explains why an external operation can execute more than once when its acknowledgement is lost: https://docs.temporal.io/develop/python/integrations/mcp
- Restate illustrates journaling and recovering completed work, but running its service would add infrastructure beyond the initial single-process scope: https://restate.dev/
- SQLite WAL has a single-host constraint and requires consistent backup handling: https://sqlite.org/wal.html
