# Implementation plan and acceptance

These phases describe the target milestone. The SQLite agent/action journal,
manual approvals, a configurable provider for explicit single turns, persisted
manual timer/event wakeups, the local report capability and Unix workspace
reads and create-only workspace writes are partially implemented. A bounded, operator-started supervisor now drives agent turns and approved workspace actions. Agent-scheduled timers and events require an explicit capability, and wait mode resumes them while the supervisor is running. An explicitly configured multi-agent service can be restarted by an external process manager; durable service configuration and automatic installation are not implemented. Sandboxed commands,
overwriting workspace files, enforced spending caps, portable export/import and the
end-to-end acceptance demonstration remain unimplemented.

1. Set up the chosen repository, dependency policy, CLI skeleton and documentation. Decide whether the project should integrate with or extract reusable pieces from Claux.
2. Implement versioned SQLite migrations, transactionally appended events, process ownership, agent creation/inspection and deterministic transitions. Test migrations, two agents, claims, concurrent CLI operations, and recovery.
3. Add typed tool proposals, deny-by-default capability policy, exact-action approvals, journal transitions, and explicit uncertain outcomes. Write process-kill tests at each dispatch boundary, with a mock idempotent target and a non-idempotent target.
4. Implement a fail-closed rootless sandbox backend and minimal workspace read/write plus bounded command tool. Test filesystem, network, resource limits and crash cleanup on the supported host; skip with an explicit reason where the backend is unavailable. Provide no unsafe host-shell fallback.
5. Add a configurable OpenAI-compatible adapter and deterministic fake, bounded context and usage accounting, timeout/cancellation and conservative budget reservations. Add persistent timers, approval wakeups and CLI event injection.
6. Add safe export/import and a reproducible local demo, then exercise the acceptance test with two agents and real process restarts. The product-research demo must use a supplied fixture corpus or explicitly authorized search capability; the offline fake may not claim to have performed web research. Report what it actually checked.

Acceptance includes preserving the objective and prior observations, restoring from durable state without replaying committed actions, approval invalidation after argument or policy changes, pausing on an uncertain external effect, independent workspaces and histories for two agents, and an artifact verified from disk. All primary tests use local deterministic providers and fixtures; no paid calls.

Expensive decisions: choosing shared-core vs standalone Claux integration; the public event/schema compatibility contract; canonical action identity; sandbox threat model and supported OS; recovery semantics; state export format; and how provider cost limits work when pricing is unknown. Pin these down before treating the runtime as production-ready. Deferred: browser automation, general internet access, elaborate retrieval or summarization, multi-host scheduling, a UI, collaboration, and model-driven supervision.

## First self-hosting milestone

In a disposable checkout of Ollo, assign a narrowly scoped change, let an Ollo-supervised Claux worker inspect and edit the checkout under explicit permissions, run targeted tests inside an isolated environment, and present the patch, test evidence, usage, and unresolved risks for human review. Verify the checkout and test results independently; a worker exit or model narrative is not proof. Start with one small change and a human-controlled approval boundary. Preserve the current worker and supervisor paths while closing the missing editing, test execution, integration, and recovery gaps. A model-guided report or creation of a new file alone is not this milestone.
