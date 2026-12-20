# First coordination trials

## Deterministic scenarios

All ten scenarios reached their expected outcome. Four completed a development
objective, including two that requested repairs. The remaining six exercised
stop conditions. Decisions and approvals in this table were scripted. The
sandboxed Claux workers, test execution and local Git operations were real.
The harness reopened the database before each approval and checked that the
pending request and counters stayed identical.

| Task | Condition | Outcome | Approvals | Calls | Repairs | Interventions |
|---|---|---|---:|---:|---:|---:|
| increment | none | review branch created | 5 | 6 | 0 | 0 |
| double | bad diff | review branch created | 6 | 8 | 1 | 0 |
| square | test failure | review branch created | 8 | 10 | 1 | 0 |
| negate | worker first | review branch created | 5 | 6 | 0 | 0 |
| absolute | drift | action failed | 3 | 4 | 0 | 0 |
| halve | denial | denied | 0 | 1 | 0 | 0 |
| decrement | provider failure | model outcome unknown | 0 | 1 | 0 | 0 |
| nonnegative | crash | reconciliation required | 0 | 1 | 0 | 0 |
| triple | budget | model budget exhausted | 1 | 1 | 0 | 0 |
| remainder | unauthorized | review required | 0 | 1 | 0 | 0 |

The denial trial recorded one denied action. The unauthorized trial rejected
one attempt to select an unavailable shell tool. The crash trial killed the
coordinator during a model request and preserved the uncertain outcome.
The scripted provider supplied no cost or token totals. These are controlled
tests of runtime behavior. Live trials are reported separately.

## Live Claux and OpenRouter trials

Both trials used particle-ai/particle-1 on the same small Rust objective.
The fixture supplied a broken square function and two examples. The model
chose its actions within a constrained set of available tools. The operator
approved or withheld permission at each boundary.

| Trial | Outcome | Approvals | Calls reserved | Reported tokens |
|---|---|---:|---:|---:|
| 1 | Uncertain worker call, stopped for reconciliation | 2 | 3 | Incomplete |
| 2 | Verified review branch | 5 | 7 | 12,799 |

Trial one stopped without replaying the worker request. The journal had no
usable response from that call and could not establish its cause or cost.
The operator authorized a fresh trial with nine calls remaining from the
original twelve. The original journal was left unresolved.

During trial two the host session restarted at the pending worker approval.
The harness was extended to resume using the retained state and the same
delegated scope path. The worker hash and prior approvals survived. No
completed turn was repeated. This required infrastructure work outside the
agent, which the intervention counter does not measure.

The model chose to read the target, delegate the change, apply the proposal,
verify the result and request promotion. No human supplied the next action
or a corrective prompt in this trial. The change replaced x + x with x * x.
Tests for 3 and -2 passed in isolation. The fixture repository recorded
commit 0f3a60f on feature/square. No live repair was needed. Total cost is
unavailable because the bridge retained token counts without worker costs.

These trials demonstrate one bounded success and one safe stop. They do
not establish a general success rate. The runtime constrains available
choices, especially after application. The two repair cases used scripted
responses.

## Live recovery on ceil_half

Both trials used Claux and particle-ai/particle-1 through OpenRouter.
Together they used 10 of 12 authorized calls. Worker cost was unavailable.

| Trial | Calls | Reported tokens | Approvals | Result |
| --- | ---: | ---: | ---: | --- |
| Model chooses setup | 4 | 11,931 | 2 | Worker stopped before testing |
| Fixed setup | 6 | 15,402 | 8 | One repair, six passing examples, review branch created |

The first coordinator anticipated overflow and delegated testing and repair
in one turn. The read-only worker tried Bash twice. Both attempts were denied.
No candidate was applied. For the second trial we clarified the worker's
limits and fixed the first four actions so the sandbox would run the supplied
candidate. The harness approved those actions under operator authorization.

The expression `(x + 1) / 2` failed example 5 with Cargo exit code 101.
The coordinator mapped that index to 2147483647, inferred overflow in the
addition and instructed Claux to use `x / 2 + x % 2`. The operator approved
the worker, edit and tests, and authorized promotion conditional on all six
passing for the same bytes in the fixture. No human supplied the diagnosis
or fix. A fresh checkout passed and the fixture repo recorded da6e2a8 on
feature/ceil_half. Its main branch stayed unchanged.

This demonstrates supervised recovery from a supplied defect on one small
task. The experiment did not measure how often the model can recover from
its own mistakes or handle failures across multiple files.

## Unattended recovery

A fresh seeded trial using Claux and particle-ai/particle-1 through OpenRouter
completed with all eight approvals issued by the harness. It used six of
eight available calls and reported 15,407 tokens. Total cost was unavailable.
There were no manual decisions during the run, interventions or denials.

The supplied edit failed example 5. Ollo requested one repair and the worker
returned `x / 2 + x % 2`. All six examples passed in the second checkout.
The fixture review branch feature/ceil_half recorded cc3cbdb on base 96e927a.
The harness verified the commit parent, changed path, file digest and clean
baseline. The approval policy accepted a class of arithmetic edits without
specifying a solution. This single run covers only the seeded fixture and
its local review branch. Merges, pushes and new grants remain outside the
policy.

## Weight-space programming trial

Claux and particle-ai/particle-1 through OpenRouter produced the following
Rust function on the first attempt. The disposable fixture recorded commit
48c2f62. Ollo issued five policy approvals and used six calls with 12,847
reported tokens. No human intervention or gradient training occurred.

```rust
pub fn weights(lo: i64, hi: i64) -> [i64; 7] {
    [-1, lo, 1, -hi, 9, 9, -1]
}
```

The fixed network computes 9 × max(0, lo − x) + 9 × max(0, x − hi) − 1.
For integer values in the inclusive interval both hidden outputs are zero.
Outside, at least one is at least one, so the score is positive. The
experiment uses bounded integers. Negating the minimum i64 would overflow.

All seven sandbox tests passed. The independent evaluator covered every
interval with endpoints from −16 to 16 and every input from −20 to 20.
The two frozen comparisons were added after the trial.

| Weight source | Correct out of 23,001 |
| --- | ---: |
| All zeros | 6,545 |
| Frozen at timer bounds [1, 604800] | 11,492 |
| Frozen at [−5, 8] | 16,176 |
| Generated for each interval | 23,001 |

This demonstrates parameter synthesis for a specified network and rule.
The interval changes between tasks. A directly coded range check would
also solve this problem. The trial does not establish that a language
model can improve its own parameters or learn a rule from examples.

## Level 4. Weight repair from examples

The starting network matched 2 of 12 visible rows and 1,022 of 4,213
held-out rows. The objective specified the forward equation, inputs and
outputs on the visible rows, a two-edit budget, and a single-digit integer
domain. An offline test enumerated the original and every allowed edit.
Exactly one of 11,827 arrays fit the visible observations. No search results
were passed to the live models.

Three Claux trials with particle-ai/particle-1 through OpenRouter stopped
before application. Their journals were retained without retrying uncertain
actions. Token totals are incomplete.

| Trial | Output limit | Calls | Outcome |
| --- | ---: | ---: | --- |
| 1 | 2,048 | 2 | Coordinator response ended at length after the read |
| 2 | 8,192 | 4 | Coordinator response ended at length after a worker diff |
| 3 | 16,384 | 3 | Worker outcome unknown after a 16,384-token completion |

The second diff was scored separately in Python. It got 4 visible rows
and 2,076 held-out rows correct. No isolated Cargo verification or promotion
occurred in that trial. From trial three onward the objective also asked
the worker to check all visible rows and the coordinator to submit valid
edits promptly for sandbox testing. No labels or solution hints were added.

Trials four and five used the same task as trial three. Claude Sonnet 4.5
returned prose around a patch, then GPT-5.4 omitted the required path
prefixes in a separate run. Both edits also failed visible examples on
inspection. Each trial used three calls and stopped before application.

For trial six the prompt assigned the inference to the coordinator and
specified the exact patch format for Claux. GPT-5.4 produced a valid edit
in five calls, but Cargo rejected it on both test groups with exit 101.
The fixture retained its original main branch. The twelve rows, two-edit
limit and evaluation grid stayed fixed across trials.

| Trial | Model | Calls | Outcome |
| --- | --- | ---: | --- |
| 7 | o3 | 1 | OpenRouter HTTP 404 |
| 8 | Claude Opus 4.6 | 2 | Coordinator timed out after read |
| 9 | GPT-5.4 | 5 | Applied edit failed verification |
| 10 | Particle-1 | 5 | Correct edit applied, coordinator hit response limit before verification |
| 11 | Particle-1 | 3 | Same correct edit verified and promoted to fixture commit 8e1ad4f |

From trial nine onward the model saw the original hidden-unit activations
for each visible row. Trials ten and eleven also received the two rejected
arrays from trials six and nine and their visible predictions. Each rejected
array contained one correct change and one wrong change. The models were
never told which entries were correct. These are feedback-assisted results.
No trial without feedback completed the task.

Particle-1 changed the third weight from −2 to 1 and the eighth from −3
to −2. Trial ten's retained candidate passed separate Python and Rust checks
after the run. Its original journal stayed unresolved. Trial eleven used
the same input with deterministic patch proposals enabled. Ollo approved
five actions through the fixture policy, recorded 17,000 tokens and created
feature/weight_repair in the disposable repository. Both scoring groups
passed with zero regressions.

| Set | Before | After |
| --- | ---: | ---: |
| Visible | 2 / 12 | 12 / 12 |
| Held out | 1,022 / 4,213 | 4,213 / 4,213 |

The eleven runs recorded 36 call attempts including failed requests.
Billing and aggregate token counts are incomplete. Changes between runs
and the single synthetic task preclude a model ranking or general success
rate. The edited network is a separate nine-parameter fixture. No hosted
language model weights changed.
