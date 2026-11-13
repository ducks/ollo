# Ollo evaluations

## Current scope

`ollo eval run --suite smoke` runs a deterministic runtime evaluation in a fresh temporary directory and prints a versioned JSON report. It never opens the operator's agent database or contacts a model provider. A scripted fixture supplies three model decisions; Ollo's actual action journal, approval checks, workspace read/write implementations, and restart recovery are exercised. Independent checks read the resulting file and inspect agent state and events. The temporary workspace is deleted after the run.

The checks cover approval enforcement, a separate approval client while the supervisor owns the database, fixture read, observation restoration after reopening the database, report content, separate agent workspaces, final human review state, audit events, and a simulated interrupted effect followed by reconciliation and replay rejection. The interrupted-effect check closes and reopens the database; it is not a process-kill test. `tests/durability.rs` separately kills a worker after a simulated external effect, and `tests/approval_client.rs` kills a worker after concurrent approval, to exercise actual process interruption.

`model_kind` is `scripted_fixture`, and token and cost fields are null: the suite does not measure a model's quality, provider reliability, latency, or actual spending. Duration measures the local suite only. A failed check produces `status: failed`; an infrastructure or fixture error produces `status: error`; either exits nonzero. Checks already performed remain visible if a later step errors. The suite's auto-approval is a test fixture, not a runtime authorization bypass.

## Adding an evaluation

Add a deterministic, isolated suite with a bounded fixture and independent verifiers. Version changes that alter the task, tools, policies or verifier, and report the exact suite/model/harness identity. Each run needs a fresh workspace, durable state and logs that do not leak across runs. Distinguish unavailable/error/failed/passed, and do not claim a test succeeded unless it actually ran. Tests of provider HTTP behavior can use the separate loopback-only scripts under `tests/`; no paid calls are required.

## Future comparisons

The present suite has one built-in scripted provider and does not implement a general benchmark runner, repeated trials, statistical summaries, live model selection, cost budgets, or Replaybook integration. A future model comparison should hold instructions, workspace fixture, tool permissions, approvals, provider configuration and verifier constant, run multiple fresh trials, and report task completion, verifier evidence, regressions, tool calls, token usage, elapsed time, and provider-reported cost where available. Simulated and actual process crashes must be labeled separately. Full traces can contain private content; publication must explicitly select and review artifacts. Replaybook integration should consume stable exported records rather than become a runtime dependency.

A future self-hosting suite can use Claux as a coding worker, subject to the isolation and durable recovery constraints in [claux-integration.md](claux-integration.md). No Claux worker is implemented yet.


## Bounded supervisor evaluation

`tests/supervisor.rs` uses a deterministic in-process model to exercise the supervisor's approval stops, approved action execution, model budget and step limits, waiting without extra model calls, agent-scheduled timers and events under an explicit capability, event delivery, timer isolation, and uncertain outcomes. One test kills a separate supervisor process while an approval is pending, reopens the database, resumes with the required approvals, and independently checks the report file and action count. Existing `tests/durability.rs` separately tests interruption after a simulated effect.

For a real CLI and HTTP-adapter check, build `ollo` and run `OLLO_BIN=/absolute/path/to/ollo python3 tests/mock_supervisor.py`. This opt-in test binds a loopback mock provider, kills and restarts the CLI supervisor, grants the two exact approvals, and checks the resulting file. It uses scripted responses, not a paid model or a measure of model quality.

Set `OLLO_TEST_SERVE=1` to exercise the multi-agent service command through the same process-kill scenario. The in-process suite also checks explicit agent selection, validates the entire selection before dispatch, and reopens the database before resuming an approved action.

`OLLO_BIN=/absolute/path/to/ollo python3 tests/mock_model_reconcile.py` kills the actual service while a loopback mock provider holds its response, then verifies that restart marks the call uncertain. While the restarted service owns the database, the test pauses dispatch, reconciles the call, verifies no new request is made while paused, and resumes explicitly. The call still counts against the configured budget. This uses no paid provider.

`OLLO_BIN=/absolute/path/to/ollo python3 tests/mock_provider_failure.py` checks that HTTP errors and malformed responses produce structured diagnostics without persisting provider response bodies. These diagnostics do not establish whether a remote request had an effect; the call remains uncertain.

On Linux x86-64, `OLLO_BIN=/absolute/path/to/ollo python3 tests/workspace_write_crash.py` uses child-process tracing to kill the actual service at two boundaries: just before the workspace writer links the staged file, and immediately after it links the destination but before the outcome is journaled. It checks that restart requires reconciliation, inspection distinguishes the staged-only file from two matching links, the operator can reconcile while the service owns the database and dispatch is paused, and neither reconciled action is dispatched again. This opt-in test requires permission to trace its child; it uses disposable local workspaces and no model provider.

## Self-patch proposal smoke test

`tests/self_patch_smoke.py` runs an agent against disposable copies of Ollo's manifest and README. With explicit, fixture-scoped approvals, the agent lists the workspace, reads `Cargo.toml`, and writes a patch proposal. An independent verifier requires the patch to target only the manifest, pass `git apply --check`, and produce exactly one specified comment without changing parsed TOML semantics or the original source. If the first patch fails, the operator feedback path gives the agent one revision. The model-produced patch is applied only to a second disposable directory; no model-generated code is executed. This tests patch proposal and review, not an autonomous coding worker, a build, or test execution by the agent.

Run with `OLLO_BIN`, `OLLO_EVAL_ENDPOINT`, and `OLLO_EVAL_MODEL` set; if the endpoint needs a credential, set `OLLO_EVAL_CREDENTIAL_ENV` to the name of an environment variable containing it. The run permits up to ten model calls. For a local scripted-provider check without paid calls, run `OLLO_BIN=/absolute/path/to/ollo python3 tests/mock_self_patch.py`; it covers both immediate success and a rejected first patch followed by revision. `python3 -m unittest discover -s tests -p test_self_patch_verifier.py` checks that the verifier rejects malformed, wrong-target, and wrong-effect patches. The mock-provider test uses loopback networking.
