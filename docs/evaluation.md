# Ollo evaluations

## Current scope

`ollo eval run --suite smoke` runs a deterministic runtime evaluation in a fresh temporary directory and prints a versioned JSON report. It never opens the operator's agent database or contacts a model provider. A scripted fixture supplies three model decisions; Ollo's actual action journal, approval checks, workspace read/write implementations, and restart recovery are exercised. Independent checks read the resulting file and inspect agent state and events. The temporary workspace is deleted after the run.

The checks cover approval enforcement, a separate approval client while the supervisor owns the database, fixture read, observation restoration after reopening the database, report content, separate agent workspaces, final human review state, audit events, and a simulated interrupted effect followed by reconciliation and replay rejection. The interrupted-effect check closes and reopens the database; it is not a process-kill test. `tests/durability.rs` separately kills a worker after a simulated external effect, and `tests/approval_client.rs` kills a worker after concurrent approval, to exercise actual process interruption.

`model_kind` is `scripted_fixture`, and token and cost fields are null: the suite does not measure a model's quality, provider reliability, latency, or actual spending. Duration measures the local suite only. A failed check produces `status: failed`; an infrastructure or fixture error produces `status: error`; either exits nonzero. Checks already performed remain visible if a later step errors. The suite's auto-approval is a test fixture, not a runtime authorization bypass.

## Adding an evaluation

Add a deterministic, isolated suite with a bounded fixture and independent verifiers. Version changes that alter the task, tools, policies or verifier, and report the exact suite/model/harness identity. Each run needs a fresh workspace, durable state and logs that do not leak across runs. Distinguish unavailable/error/failed/passed, and do not claim a test succeeded unless it actually ran. Tests of provider HTTP behavior can use the separate loopback-only scripts under `tests/`; no paid calls are required.

## Future comparisons

The present suite has one built-in scripted provider and does not implement a general benchmark runner, repeated trials, statistical summaries, live model selection, cost budgets, or Replaybook integration. A future model comparison should hold instructions, workspace fixture, tool permissions, approvals, provider configuration and verifier constant, run multiple fresh trials, and report task completion, verifier evidence, regressions, tool calls, token usage, elapsed time, and provider-reported cost where available. Simulated and actual process crashes must be labeled separately. Full traces can contain private content; publication must explicitly select and review artifacts. Replaybook integration should consume stable exported records rather than become a runtime dependency.

The self-hosting fixtures below exercise the implemented Claux worker under the isolation and recovery constraints in [claux-integration.md](claux-integration.md). They do not yet implement the complete self-hosting milestone.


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

The ignored `managed_claux_worker_runs_through_supervisor_and_journals_results` test exercises a separate path: an actual isolated Claux worker reads a copy of Ollo's `Cargo.toml`, receives a denied write, and returns a patch through its output. A scripted mock provider supplies the patch; an independent `git apply --check` and exact-content comparison verify it in a second disposable directory. The test confirms the worker workspace stays unchanged and that Ollo labels the worker result `verified: false`. It requires a delegated cgroup, Bubblewrap, socat, and a compatible Claux binary; see [Claux integration](claux-integration.md). It does not test model reasoning, an actual coding edit by the worker, or execution of generated code.

`tests/live_claux_self_patch.py` exercises the same read-only worker path with a configured provider. Set `OLLO_TEST_CGROUP`, `OLLO_TEST_CLAUX`, `OLLO_EVAL_ENDPOINT`, and `OLLO_EVAL_MODEL`; optionally set `OLLO_BIN`, `OLLO_GATE_BIN`, and `OLLO_EVAL_CREDENTIAL_ENV` (the name of a credential environment variable). Run it inside the disposable delegated scope described in [Claux integration](claux-integration.md). It permits up to six model calls across at most two separately approved worker actions, executed by the bounded single-agent supervisor. A failed first patch can be sent back to a new worker with the verifier's error; the verifier accepts only the exact specified manifest change in a disposable copy. The harness's fixture approvals are automated, and the process result remains `verified: false`; the separate verifier supplies the evidence. Model-reported cost is not available from this path and is reported as null.

In the same scope, `python3 tests/mock_claux_self_patch.py` uses a loopback scripted provider to check the rejected-first-patch and separately approved retry path without paid calls. Neither test edits the source checkout or executes generated code.

`tests/isolated_self_verify.py` is a separate opt-in verification fixture. It archives the committed Ollo checkout, constructs and independently verifies the same exact comment-only manifest patch, and runs `cargo test --offline --locked --test provider` inside a network-isolated Bubblewrap environment with read-only toolchain and Cargo registry mounts. It requires an already-populated offline registry and does not execute model output. On Linux with a user systemd manager, one way to supply temporary resource limits is:

```sh
systemd-run --user --scope -p Delegate=yes -p MemoryMax=3G -p CPUQuota=200% -p TasksMax=128 --working-directory="$PWD" --quiet python3 tests/isolated_self_verify.py
```

The script fails if the sandbox or tests fail, and reports the number of passing tests. `--patch PATH` accepts a candidate instead of constructing the fixture, but the exact same independent check applies before the test runs. Set `OLLO_EVAL_VERIFY_ISOLATED=1` when running `live_claux_self_patch.py` or `mock_claux_self_patch.py` to pass the worker's accepted patch through this check and run the isolated test. This is a fixed verification fixture, not a generic tool-execution capability or proof that Bubblewrap alone is a complete security boundary. Resource limits in this example come from the surrounding systemd scope, not the script itself.

The optional `--scenario rust-test` selects a second fixture: add one exact Rust integration test asserting that a provider response without choices is rejected, then run `cargo test --offline --locked --test ollo_self_host` in the isolated checkout. The verifier requires the test file to match independently defined bytes before compiling it. It then applies a fixed mutation to the disposable provider implementation and runs the test again; the evaluation requires that specific test to fail, distinguishing a working test from one that merely compiles. Set `OLLO_EVAL_SCENARIO=rust-test` with the Claux scripts to use the same scenario. The task supplies the expected test content, so it exercises patch transport and isolated execution, not the model's ability to design the test. This executes the exact approved fixture code and a fixed mutation; it does not authorize arbitrary model-generated code.

These Python fixtures use the operating system's temporary directory for their SQLite databases and checkout copies. A fresh Rust build can consume substantial temporary storage. To place those files on a local filesystem with sufficient capacity, create a private directory and set `TMPDIR` before starting the fixture, for example `TMPDIR=/path/to/private/local-directory python3 tests/isolated_self_verify.py`. This avoids reliance on `/tmp` when it is a capacity-limited tmpfs; it does not eliminate disk, quota, or other I/O failures.

For `self_patch_smoke.py` and `live_claux_self_patch.py`, `OLLO_EVAL_DB_DIR=/path/to/private/local-directory` places the SQLite database and its WAL files in a separate temporary directory under that existing parent. This lets the evaluation put its state on a filesystem separate from build scratch space. It is an explicit operator choice; Ollo does not automatically move databases or change journal modes.

On Linux, `OLLO_BIN=/absolute/path/to/ollo python3 tests/sqlite_disk_pressure.py` reproduces SQLite WAL shared-memory allocation failure inside a private 1 MiB tmpfs. It verifies the diagnostic, confirms the failed agent creation did not leave a record, demonstrates that a database on a separate filesystem can operate while the first is full, frees space, retries explicitly, and runs SQLite's integrity check. The host filesystem is not filled. This demonstrates one possible cause of `SQLITE_IOERR_SHMSIZE`, not the cause of any particular earlier incident.

The experimental `OLLO_EVAL_SCENARIO=designed-test` asks the worker to design the test rather than providing its contents. It requires `OLLO_EVAL_VERIFY_ISOLATED=1`, accepts only a bounded single-file new-test patch, and compiles the generated code in a disposable Bubblewrap sandbox. The checkout, toolchain, and offline registry are mounted read-only; only a disposable build directory and temporary filesystem are writable. The original and mutated runs use separate build directories, and the failing test must be one that passed against the original code. The sandbox has no network namespace access, clears its environment, caps captured output, and times out; the enclosing scope must supply CPU, memory, and process limits. Bubblewrap is not a complete security boundary. A passing run requires at least one test to pass against the original implementation and fail against a fixed missing-choices mutation. This checks one behavior and does not establish general test quality or safe execution against hostile code.

Set `OLLO_EVAL_ARTIFACT_DIR` to a path that does not exist to preserve a successful candidate patch and its JSON report in a new private directory. The report identifies the agent, each separately approved and journaled worker action and its action hash, the action that produced the verified patch, the pinned worker and gate hashes, source-input hashes, the requested model, committed base revision, and SHA-256 of the normalized patch; it does not claim the requested model was necessarily the provider selected by a router. The path must be new, and the output can include untrusted model-generated code. The report is evaluation evidence, not a signed attestation or a persistent runtime verification record; the fixture database is deleted. Failed runs do not produce a successful artifact.

## Operator-submitted worker evidence

`ollo --db state.db worker-evidence AGENT ACTION --report report.json` records a digest of an external report against a successful `claux.worker` action. The JSON report must contain `action_id`, `status` (`passed`, `failed`, or `inconclusive`), `verifier` (a bounded identifier), `proposal_sha256` (the SHA-256 of the exact UTF-8 worker proposal as returned), and `patch_sha256` (the report's claimed candidate digest). Reports are limited to 1 MiB. The runtime checks the action belongs to the agent and that the proposal digest matches its journaled unverified worker output. It persists an `operator_submitted` event containing the action and report digests, status, verifier identifier, and claimed patch digest; it does not store the report contents. Repeating the same report is idempotent. Retain the report separately to interpret its digest.

This is an operator assertion, not proof that a verifier ran, that the report describes the supplied patch, or that the patch is correct. The CLI does not run a verifier or authenticate the external report. The worker outcome remains `verified: false` regardless of the asserted status. Only an operator can call this CLI; it is not an agent tool. The opt-in self-patch evaluation submits its actual verifier report using this command and checks the event before deleting its fixture database. Set `OLLO_EVAL_ARTIFACT_DIR` to retain that report alongside the patch and run summary.

## Runtime patch structure check

`ollo --db state.db worker-patch-check AGENT ACTION --target tests/example.rs` inspects the journaled output of a successful Claux worker and records a `worker_patch_checked` event. The built-in `single_new_file_patch.v1` check accepts a bounded unified diff for exactly one new file at the operator-selected relative path, with one valid new-file hunk and matching line count. For an existing-file edit, pass `--kind edit` to use `single_file_edit_patch.v1`, which checks matching file headers and bounded hunk line counts. Neither check reads the target file, so neither establishes that an edit can be applied. An optional `diff` Markdown fence is removed for inspection. It records the action and proposal hashes, check version, target, pass/fail status, and a fixed failure category; repeated checks of the same action, target, and check kind are idempotent. The command exits nonzero if the check fails.

This check reads only the journaled proposal. It does not apply the patch, inspect the destination filesystem, compile or execute code, run tests, or establish that the content is correct or safe. Its `passed` status applies only to patch structure, and the worker outcome remains `verified: false`. The self-patch evaluation uses it for new-file scenarios before the separate isolated verifier; that verifier's report remains an explicitly operator-submitted assertion in the journal.

An agent with the separate `worker.patch_check` capability can request the same check through `worker_patch_check`, supplying a prior worker action ID, target, and optional kind (`new_file` by default, or `edit`). The supervisor requires approval of the exact check action before running it. The action succeeds only when the structural check passes; a failed check is recorded as `failed_known`, with its result returned to the agent. Tool results include the prior action ID so the agent can refer to it. Checks do not grant workspace access or execute code. The check event and action outcome commit in the same transaction; if the process dies after claiming the action but before that transaction commits, restart marks the action uncertain and requires reconciliation. A process-kill test and an injected SQLite transaction failure exercise those boundaries.

## Edit against a recorded read

An agent holding `worker.patch_check` can request `kind: "edit_against_read"` with `base_action_id` set to a successful, separately approved `workspace.read` of the same target. The check action itself also requires exact approval. The operator CLI equivalent is `worker-patch-check AGENT WORKER_ACTION --target file.rs --kind edit_against_read --base-action-id READ_ACTION`. Ollo checks the patch against the recorded UTF-8 read in memory using exact hunk positions and context; it records the base action ID, base-content digest, and resulting-content digest. The read and worker action must belong to the same agent. No files are written and no code runs.

This checks applicability to the **recorded read**, not to the current workspace or a complete repository snapshot. The file may have changed since that read. It supports bounded LF-terminated text and rejects unsupported line endings or a missing final newline; it does not use Git's fuzzy matching. A passing check says nothing about compilation, tests, or correctness. The saved content digests may expose guessable low-entropy data.

For drift detection, `kind: "edit_against_fresh_read"` additionally requires `fresh_read_action_id`: a second successful approved read of the same target by the same agent, recorded after both the base read and worker action. The check fails with `snapshot_changed` if the bytes differ; otherwise it checks the patch against the base read in memory and records both read IDs and digests. The check action itself still needs approval. The CLI form adds `--kind edit_against_fresh_read --base-action-id BASE --fresh-read-action-id LATER`.

“Fresh” means later in Ollo's action journal. The check does not re-read the filesystem itself, prevent changes after that read, or detect a file changing and changing back. It therefore does not make a subsequent write safe by itself, and it does not execute or test the proposed code.

## Worker review package

`ollo --db state.db observe worker-review AGENT ACTION` returns a bounded JSON review package from a single database snapshot, including the exact untrusted worker proposal, its digest, and up to 32 historical structural-check and operator-submitted evidence records for that worker action. `checks_truncated` is true when additional records exist. It is read-only and can be used while the supervisor owns the database. The proposal may contain private information; save or share the output deliberately.

The package does not apply the patch or re-check the current workspace, and it does not promote any result to verified. Operator-submitted reports remain assertions; their full contents must be retained separately. A successful structural or snapshot check says only what that check examined. The optional self-patch evaluation artifact directory includes this package as `review.json`.

## Apply a reviewed edit in a disposable checkout (Linux)

Prepare a separate private copy of the source tree outside the agent workspace and
away from the Ollo database. The operator supplies this directory and is responsible
for ensuring it is disposable. Ollo does not clone it or establish Git history.
Keep both trees quiescent, with no bind aliases, concurrent writers, build watchers
or automatic execution. Use a successful worker proposal and a separately approved
workspace read of the original target from the same agent.

```sh
ollo --db state.db grant "$AGENT" --tool worker.patch_apply
ollo --db state.db observe worker-review "$AGENT" "$WORKER"
ollo --db state.db worker-patch-apply-request "$AGENT" "$WORKER" \
  --target src/example.rs --base-action-id "$READ" --checkout "$COPY"
ollo --db state.db actions "$AGENT"
# Inspect the new APPLY action, checkout, proposal, read and digests before approving.
ollo --db state.db approve "$AGENT" "$APPLY" --action-hash "$HASH" --expires-at "$EXPIRY"
ollo --db state.db worker-patch-apply-execute "$AGENT" "$APPLY"
```

The request runs the recorded-read check. The separate apply approval covers
a live read of the source and copy and replacement of just that target in the
copy. The checkout root is pinned by canonical path, device and inode. Both
files must still match the approved base bytes. Linux openat2 rejects symlinks
and mount crossings beneath each root. The edit supports a single existing
regular, single-link LF text file, with an 8 KiB limit on input and output.
The destination must be non-executable and owner-readable and writable.
Replacement preserves ordinary permission bits. Ownership, ACLs and extended
attributes are not copied. No other files are compared. The final byte check
and rename are separate operations, so this requires a trusted, idle host.

Ollo syncs a new sibling staging file, renames it over the target, syncs the
parent directory and reads back the result. The action outcome records digests
and byte count. No code runs and the worker remains unverified. Only the
operator CLI dispatches this action. A failed preflight consumes approval.
After interruption or an uncertain write, inspect the target against the
approved hashes and check its directory for .ollo-edit-ACTION_ID. Resolve any
staging file manually before using the owner command
`reconcile AGENT APPLY --resolution applied|not_applied --evidence 'what was checked'`.
Recovery never replays the edit.

## Verify an applied edit in a fresh sandbox

On Linux x86-64, an operator can run one Cargo integration test target after
a successful runtime patch application. A reconciled action or an external
report cannot substitute for the successful apply transaction. The verifier
requires a new worker.patch_verify grant and an exact approval for each run.
The worker has no access to this command.

Use a trusted Rust toolchain, offline registry and a delegated cgroup v2
parent with CPU, memory and PID controllers. Keep the delegated scope alive
through execution. See docs/claux-integration.md for the systemd scope setup.
Use the copy from the apply step. For example, the following builds a spec for
Ollo's provider integration tests. Run it only on a private, reviewed tree.
Review all selected files and hashes before approving. Include the applied
target among the inputs and choose a test that exercises it.

```sh
export COPY OLLO_TEST_CGROUP
export OLLO_TEST_TOOLCHAIN="$(dirname "$(dirname "$(rustup which rustc)")")"
python3 - <<'PY' > verify.json
import hashlib, json, os
from pathlib import Path
root = Path(os.environ["COPY"]).resolve(strict=True)
paths = [root / "Cargo.toml", root / "Cargo.lock", root / "tests/provider.rs"]
paths.extend((root / "src").rglob("*.rs"))
registry = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry"
print(json.dumps(dict(
    test="provider", toolchain=os.environ["OLLO_TEST_TOOLCHAIN"],
    registry=str(registry.resolve()), cgroup_parent=os.environ["OLLO_TEST_CGROUP"],
    files={str(p.relative_to(root)): hashlib.sha256(p.read_bytes()).hexdigest()
           for p in paths})))
PY
ollo --db state.db grant "$AGENT" --tool worker.patch_verify
ollo --db state.db worker-patch-verify-request "$AGENT" "$APPLY" --spec verify.json
ollo --db state.db actions "$AGENT"
# VERIFY is the new verification action. Inspect its full arguments and hash.
ollo --db state.db approve "$AGENT" "$VERIFY" --action-hash "$HASH" --expires-at "$EXPIRY"
ollo --db state.db worker-patch-verify-execute "$AGENT" "$VERIFY"
ollo --db state.db observe worker-review "$AGENT" "$WORKER"
```

Approval authorizes reading the listed checkout files and executing code in
the sandbox. Ollo validates the checkout identity, stages only the named
files and checks SHA-256 over the actual staged inputs. The applied file's
hash must match the recorded result. The profile accepts Cargo.toml, Cargo.lock
and Rust files under src and tests. Limits are 256 files, 1 MiB per file,
8 MiB total and 64 KiB for serialized action arguments. Symlinks, hard links
and mount crossings beneath the checkout are rejected.

The cargo_integration.v1 profile runs cargo test --offline --locked --test
with the specified target and the standard pretty test harness. Bubblewrap
mounts the snapshot read-only, with a fresh in-memory build directory,
private namespaces, no host network and Ollo's seccomp filter. The run has
a five-minute timeout, one CPU of quota, 4 GiB of memory, 128 tasks and
1 MiB per output stream. There is no host execution fallback. The host /usr,
toolchain and registry cache, index and src directories are trusted read-only
inputs. Their paths are fixed for the run but their contents are not hashed.
Keep them stable and free of sensitive data. A supervisor crash can leave
a private temporary source copy on disk. Inspect uncertain actions and their
cgroup cleanup before reconciliation. Never infer a pass from reconciliation.

A pass requires exit zero and a nonempty successful test summary consistent
with the reported passing tests. A failing test or inconclusive run exits
nonzero. Completed reports in worker_patch_tested record the apply and
verification IDs, input and output digests, test target and exit status.
The journal omits raw output. Preflight and launch errors can leave only a
failed action. Test output is controlled by the compiled code. A passing run
does not establish coverage, correctness or authenticity of the test text.
The original worker remains unverified. Review still requires a human.

To exercise the positive and negative fixtures, set OLLO_TEST_TOOLCHAIN as
above and run the following inside the delegated scope.

```sh
OLLO_TEST_CGROUP="$cg" cargo test --offline --test worker_patch_check isolated_applied_edit -- --ignored
```

## Scripted self-hosting demonstration

Run tests/self_host_demo.py to exercise the full local path on Linux x86-64.
Use a trusted Ollo revision, a compatible Claux debug binary, Bubblewrap,
socat, a populated offline registry and the delegated systemd setup described
in docs/claux-integration.md. Build Ollo first. The example assumes a sibling
Claux checkout and creates a new private results directory.

```sh
cargo build --offline
export OLLO_TEST_CLAUX="$HOME/dev/claux/target/debug/claux"
export OLLO_TEST_TOOLCHAIN="$(dirname "$(dirname "$(rustup which rustc)")")"
export OLLO_EVAL_ARTIFACT_DIR="$(mktemp -d)/results"
systemd-run --user --scope -p Delegate=yes --working-directory="$PWD" --quiet /bin/sh -ec '
  cg=/sys/fs/cgroup$(sed -n "s/^0:://p" /proc/self/cgroup)
  mkdir "$cg/harness"
  printf 0 > "$cg/harness/cgroup.procs"
  printf "+cpu +memory +pids" > "$cg/cgroup.subtree_control"
  OLLO_TEST_CGROUP="$cg" python3 tests/self_host_demo.py
'
printf '%s\n' "$OLLO_EVAL_ARTIFACT_DIR"
```

The fixture takes Cargo.toml, Cargo.lock, Rust sources and tests/provider.rs
from one Git commit. It creates two temporary trees and a private database.
A loopback provider scripts one supervisor delegation and two Claux turns.
The real worker reads the existing provider tests and returns a predefined
diff adding a regression test for missing choices. The fixture checks the
exact candidate before authorizing the edit. It supplies separate exact
approvals for the read, worker, application and verification. This automation
is specific to the scripted fixture. Never substitute a live endpoint.

The verifier builds the edited snapshot offline, runs the provider integration
target and checks the passing test count against the original count plus one.
The demo also checks both trees and the runtime evidence after reopening the
database. It removes the database and disposable trees on exit. Set
OLLO_EVAL_ARTIFACT_DIR to a new directory to retain candidate.patch,
manifest.json, review.json and report.json on success. Review these together.
The report counts model calls, with token usage unavailable for the scripted
fixture. It does not assess model quality, accept the proposal or modify the
developer checkout.

## Interactive Claux and OpenRouter run

Use `python3 tests/self_host_demo.py --live NEW_RUN_DIR` inside the same
delegated scope as the scripted demo. Set OLLO_TEST_CGROUP to the delegated
parent and keep OLLO_TEST_TOOLCHAIN and OLLO_TEST_CLAUX as above. Configure
the provider explicitly. For example, with OPENROUTER_API_KEY already
available to the process, use the following settings.

```sh
export OLLO_EVAL_ENDPOINT=https://openrouter.ai/api/v1/chat/completions
export OLLO_EVAL_MODEL=particle-ai/particle-1
export OLLO_EVAL_CREDENTIAL_ENV=OPENROUTER_API_KEY
OLLO_TEST_CGROUP="$cg" python3 tests/self_host_demo.py --live "$PWD/target/interactive-run"
```

The CLI stores the credential variable name. Keep the key out of command
arguments, reports and Git. Check the endpoint and model before approving
the first read. A live run allows up to four potentially billable calls,
one supervisor turn and up to three worker turns. The supervisor receives
the objective and tool descriptions. The worker can send source text to
the provider through its supervised bridge. Check that sharing is appropriate.

For each decision, inspect the JSON and type the exact action hash. Any other
line or end of input denies the action and stops the run. The four decisions
cover the initial read, the delegated worker and its bounded read access, the
proposed edit and sandboxed test execution. Inspect the untrusted diff before
approving the edit and again before authorizing execution. The harness expects
one appended provider test and the original tests to pass. A failed proposal
does not trigger an automatic retry. Inspect the retained database with
`ollo --db NEW_RUN_DIR/state.db actions AGENT` and `calls AGENT`.

Choose a new private run directory each time. It retains the database,
temporary source trees and available evidence even when a run stops. A
successful run adds a results directory. The default invocation without
--live still uses the scripted loopback provider and fixture approvals.

### One repair after a rejected live diff

If the first worker succeeded but the snapshot check rejected the diff,
reuse the same live directory with `--repair BASE_COMMIT` and the original
Git revision from the approval screen. Start a fresh delegated scope and
use the same model, endpoint and credential variable. For example, inside
that scope run the following command.

```sh
OLLO_TEST_CGROUP="$cg" python3 tests/self_host_demo.py \
  --live "$PWD/target/interactive-run" --repair "$BASE_COMMIT"
```

This requires an unchanged pair of trees, a recorded failed check, no later
actions and an unused call in the original budget. The new worker receives
the previous diff, rejection reason and an exact append header. Its workspace
read policy is disabled. It needs a separate approval and has one model call.
The original proposal and failed check remain available in rejected.json.
The normal edit and test approval steps still apply.

## Promote a tested edit to a local review branch

Use the retained live database, the verification action ID in report.json
and the full base_revision from that report. Inspect the diff and decide
whether the test is sufficient. The intended branch is a new local feature/
branch with one commit on the chosen base. A merge or push is a separate
operator decision. No model calls or additional tests are made here.

```sh
ollo --db "$DB" observe worker-review "$AGENT" "$WORKER"
ollo --db "$DB" grant "$AGENT" --tool worker.patch_promote
ollo --db "$DB" worker-patch-promote-request "$AGENT" "$VERIFY" \
  --repo "$PWD" --base "$BASE" --branch "$BRANCH" --subject "$SUBJECT"
ollo --db "$DB" actions "$AGENT"
# Inspect the proposed repository, parent, ref, commit subject and evidence.
ollo --db "$DB" approve "$AGENT" "$PROMOTE" --action-hash "$HASH" --expires-at "$EXPIRY"
ollo --db "$DB" worker-patch-promote-execute "$AGENT" "$PROMOTE"
git diff "$BASE" "$BRANCH"
```

Only the operator can dispatch this command. Use a trusted, quiescent Linux
x86-64 repository with a real .git directory and a configured Git identity.
The request checks the journal for a passing runtime test, reconstructs the
edit from the worker proposal and original Git blob, and checks every file
in the test manifest against the proposed snapshot. Other repository files
are inherited unchanged from the selected commit. Only the manifest inputs
were exercised in the sandbox. Promotion supports ordinary non-executable
files. The disposable checkout is never copied into the repository.

Execution repeats the checks after claiming exact approval. It uses
/usr/bin/git with a temporary index, disabled hooks and an unsigned commit.
The commit records the verification ID and result digest. Git creates the
ref only if absent. The active worktree, its index and existing refs are
left alone. Use this path only where local unsigned review branches without
hooks are permitted.

If the process stops after writing objects, unreachable Git objects may
remain. For an uncertain action, inspect worker_branch_planned in the agent
logs and compare its commit with the actual ref, parent and diff. Resolve
the outcome with the owner reconcile command after inspection. Never
assume an interrupted promotion needs a retry. A successful operation adds
worker_branch_created to the worker review history.
