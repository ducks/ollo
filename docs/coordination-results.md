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
