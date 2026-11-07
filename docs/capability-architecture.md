# Capability routing and durable organizations

Status: design and local proof of concept; not a production service registry. LittleRack is a hypothetical case study. Ollo does not have permission to interact with it or its accounts.

## Assessment

Ollo today persists agents, objectives, workspaces, action proposals, exact-action approvals, capability grants, journal events, model-call intent/response/usage, timer waits, and named event waits in SQLite. Recovery marks started actions and model requests as unknown. A single process owns the database; `wake-due` is manually invoked. Its one OpenAI-compatible provider makes explicit tool-free turns. There is no autonomous loop, executable sandboxed tool, delegation, organization, durable commitment, health monitor, or provider registry. Workspace paths are separated but OS-level isolation is not implemented. A maximum model-call count exists; hard token, dollar, and operation budgets do not.

llm-mux is a configurable workflow/LLM multiplexer, not an autonomous organization runtime. Its backend executor abstracts HTTP and CLI providers; roles select configured backend lists with first, parallel or fallback modes. Its retry wrapper classifies errors, supports cancellation, and applies bounded backoff; a SQLite run ledger records per-backend outputs, model IDs, tokens, estimated costs and errors. Configuration and explicit workflow/role selection are useful patterns. Its workflow and inference retry implementations are not a safe substitute for external-effect reconciliation. Neither project currently offers a stable shared library boundary: no code sharing is justified for the local spike.

## Proposed boundaries

```mermaid
flowchart LR
  H[Human authority] --> P[Policy and approvals]
  A[Agent or operator] --> R[Local capability registry]
  R --> J[Durable action journal]
  P --> J
  J --> D[Deterministic provider]
  D --> E[Result and evidence]
  E --> J
  O[Future organization] -. owns .-> C[Future commitment]
  C -. schedules .-> J
```

A **contract** identifies a capability and version, input/output schemas, permission requirements and execution semantics. A **provider registration** identifies an implementation and declared availability. An **operation** is a request scoped to an owner and a stable idempotency key, its pinned provider, action state and evidence. The existing action journal is authoritative; the local operation index must not duplicate its mutable execution status. A future **commitment** is a persistent obligation owned by an organization, with scope, budget, service expectations, evidence, escalation and an assignable responsible provider. An agent or provider replacement does not silently transfer or complete it.

## The first slice

`text.report` version 1 takes a bounded string and produces deterministic word and Unicode scalar counts. Two in-process implementations share the same contract. Operator-supplied deterministic priority and availability select a provider; no claim is made about real health, costs or general JSON Schema support. A request key is scoped to an agent. Reusing a key with identical inputs returns the existing operation; using it with different inputs fails. Provider selection is frozen before the action approval, and its identity is included in the approved arguments. The action still requires an operator-owned grant and exact-action approval. A successful local result is journaled as structured evidence. If the process dies after dispatch, Ollo's existing recovery marks the action unknown and requires reconciliation; this prototype does not retry or fail over after dispatch.

No subprocess, filesystem access, network call, model, customer data, or external side effect is involved. The provider interface is only for trusted, linked-in code. It is not a security boundary for third-party code.

## LittleRack walkthrough, future only

An approved requirement could request `infrastructure.deploy`. Resolution would filter by contract, delegated authority, region, budget and provider identity. The operation would carry a provider-specific idempotency key; an independent verifier would record evidence before a human-owned organization establishes a maintenance commitment. A scheduler would trigger health checks and backup verification. Provider loss or ambiguous API results would trigger reconciliation and escalation, not automatic redeployment. None of this workflow is implemented or authorized by this design.

## Decisions

### ADR 1: local registry inside Ollo, separate from inference

Use a small in-process registry of typed providers. It avoids a second server, network authentication, distributed leases, and premature plugin APIs. llm-mux can remain an inference backend; its selection and accounting ideas are useful, but sharing Rust code would couple two immature boundaries. Alternative: adapt llm-mux as the capability router. Rejected for now because retries and semantics for model calls do not establish authority, outcome or ownership of effects.

### ADR 2: reuse action journal and exact approvals

The operation key maps to an existing Ollo action, so approval, grant, events and unknown-outcome recovery remain one authoritative path. Provider identity, contract version and inputs belong in the approved action. Alternative: create a parallel operation scheduler and approval system. Rejected because it would create conflicting states and duplicated authorization checks.

### ADR 3: no automatic fallback after dispatch

A candidate may be skipped before dispatch if known unavailable. Once started, timeout, cancellation or process loss cannot prove an effect did not happen. Preserve unknown outcomes and require evidence-backed reconciliation; only explicitly safe idempotent targets could eventually support retries with the same target-side key. A database lease or fencing token cannot fence an external provider unless that provider enforces it. Alternative: inference-style retry/fallback. Rejected for consequential work.

## Roadmap

1. **Immediate:** local deterministic report capability, duplicate-key rejection, exact approvals, audit records, recovery tests.
2. **Runtime integration:** stable schemas and validation, secure provider registration, budget accounting, atomic snapshots, scheduler/CLI concurrency, and sandboxed execution.
3. **Durable operations:** idempotency contracts, cancellation, checkpoints, bounded timeouts, evidence verification, reconciliation and tested side-effect handling. Leases and fencing require provider support.
4. **Organizations:** durable organization and human owners, scoped delegation, revocation, audit, commitments, reassignment and independent health evidence. Address external authority and partial revocation before live integrations.
5. **Service ecosystem:** discovery between installations, authentication, isolation and governance only after local requirements justify them. Recursive delegation needs cycle/depth limits and resource attribution.

Authority, provider authenticity and bounded spending remain unresolved; this spike must not be interpreted as a production authorization system. Heartbeats alone cannot prove a commitment is fulfilled. Backups, export, and operator availability require separate designs and tests.
