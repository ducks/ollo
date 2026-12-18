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
responses. Testing live repair on more complex objectives remains open.
