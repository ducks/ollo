# Durable execution and recovery

## Agent states

`created -> ready -> running -> {ready, waiting_timer, waiting_event, awaiting_approval, needs_reconciliation, paused, completed, failed}`. A pause requested during work becomes effective only at a safe boundary; an interrupted uncertain effect takes precedence over a request to resume. Timers and events transition waiting agents to ready. Denied approval is recorded and presented as a tool denial; it never executes the action. Explicit operator reconciliation can mark an uncertain action applied, not applied, or unknown; only a confirmed not-applied action may be reconsidered for execution, subject to current policy.

The current implementation also uses `action_ready` after an approval so that timers, model calls and new proposals cannot interleave with an approved but undispatched action. Several states above are design targets rather than implemented CLI behaviors.

## Action journal

`proposed -> denied | approval_pending | authorized -> started -> succeeded | failed_known | outcome_unknown`. In one transaction, persist canonical arguments and action hash, capability and policy revision, and the authorization decision. Before dispatch, durably commit `started` and a unique action ID/idempotency key. Commit bounded results, usage and the next agent state together after execution.

On restart: a committed success is never dispatched again. An unstarted authorization is revalidated against the current policy and any exact-action approval. A started action with no durable outcome becomes `outcome_unknown` unless the tool has a proven safe recovery procedure. If an idempotent target supports action IDs, query or retry using the same key; otherwise park for operator reconciliation. Never infer that a timed-out command or interrupted external effect failed merely because no response was recorded. A sandbox process may still be running after the supervisor dies: identify and stop or inspect it before considering recovery. Local workspace changes made by a killed command can also be partial and uncertain.

For an uncertain `workspace.write_new`, an operator can run `workspace-write-inspect AGENT ACTION` to observe whether the destination and `.ollo-write-ACTION` staging path exist, whether each matches the requested content, their link counts, and whether they refer to the same file. This is a read-only point-in-time observation, not an automatic resolution or proof of causality; concurrent workspace changes can invalidate it. A crash after linking may leave both names referring to the same file, causing the regular workspace reader to reject it as hard-linked. With the workspace quiescent, an operator can investigate and remove a confirmed leftover staging link before separately recording a reconciliation decision. Ollo does not automatically delete it.

Approvals bind agent ID, action ID, tool, canonical arguments, target/workspace identity, policy revision, and expiry. Consume approval atomically at dispatch; stale, changed, revoked or already-consumed approval fails closed. A new action or changed arguments require a new decision. Permissions are rechecked immediately before execution.

For model requests, record intent before dispatch and response before processing tool calls. A request interrupted after dispatch can incur unknown usage and may return a different response on retry; it does not imply any tool action ran. Reserve budget conservatively until reconciled. Never reconstruct a tool outcome from the model's narrative.

## Fault tests

Kill the actual supervisor process at each journal boundary: before dispatch, after dispatch before outcome, after outcome commit and before next step. Verify no repeat of committed actions; uncertain effects block without a safe reconciliation path. Also exercise cancellation, crash during database writes, concurrent approvals/claims, policy changes, stale timers, disk-full failures, and database migration/backup restoration. A mock target that durably records an idempotency key before crashing the caller demonstrates both duplicate suppression and the unknown-outcome path.


## Bounded supervisor loop

The operator-started `supervise` loop advances a ready agent with the configured provider and executes supported workspace actions only after their existing exact approval and capability checks pass. It stops for review, approval, an unresolved outcome, an unsupported action, a model-call budget, or the configured step limit. Optional wait mode sleeps while waiting for approval, a due timer, or a named event without issuing model calls. The concurrent approval client can deliver an event or approval while the supervisor holds the database lock.

Timer and named-event data enter the next agent context as explicitly labeled untrusted user data. Events remain eligible for delivery if a model call is interrupted; they are not appended again after a completed agent turn. Process restart does not automatically start the loop: an operator must invoke it again. With an explicit `agent.schedule` capability grant, the model may schedule a timer from one second to seven days or wait for a named event. The model decision, scheduling action, wakeup, and authorization event commit in one transaction; scheduling does not require an individual approval because the capability grants this bounded class of local waits. Approval of workspace actions remains distinct from a capability grant.

The `serve` command applies the same state machine to an explicit list of agents, with at most one model call or action attempt per agent per pass. An external process manager may restart it using the same arguments. Database recovery happens before dispatch; actions with uncertain outcomes remain blocked. Its step counter is per invocation, whereas model-call limits persist in the database. The service holds the existing single-owner lock and polls persisted waits without model calls; it stops on its configured step or idle limit.

An operator may accept an agent's latest nonempty, normally finished response from `awaiting_review` using its exact model-call ID and recorded evidence. The decision and transition to `completed` commit atomically, including when the supervisor owns the database. Truncated responses, rejected decisions and tool requests are not completion responses. This acceptance records a human decision; it does not independently verify the artifacts. Review feedback and resumption are future work.
