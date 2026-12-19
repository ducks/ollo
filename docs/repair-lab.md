# Does a verified example help a frozen model repair another network?

Generate the benchmark offline from the repository root with Python 3.

```sh
python3 -B tests/repair_lab.py generate target/lab-data --seed 410
python3 -B -m unittest discover -s tests -p 'test_repair_lab.py'
```

Use a new output directory for each run. The default seed produces 240
two-input networks. Each width (one, two or three ReLU units) and edit
budget (one or two) has 20 practice and 20 evaluation cases. All weights
are integers from −3 through 3. Each block of four weights describes a
unit's two input coefficients, bias and output multiplier. The final entry
is the shared output bias.

Every case has 12 visible predictions and 277 held-out points on the integer
grid from −8 through 8 on both axes. The generator rejects ambiguous repairs
by exhaustive search over allowed edits. Neither the initial nor the target
function repeats anywhere on this grid across the suite. This selection
favors identifiable problems. It does not represent naturally occurring
neural network faults.

The manifest records the seed and SHA-256 of cases.json. That file contains
answers. Keep it outside the agent workspace. Only the damaged array and
visible rows are supplied to the coordinator. The Claux worker cannot
read files. The policy checks the numeric edit before isolated Cargo tests
and a separate Python forward pass. Both implementations use the same labels.

## Matched pilot

Follow the build, provider and delegated scope setup in docs/coordination.md.
Set OLLO_EVAL_MODEL to particle-ai/particle-1. This command can spend up to
12 paid calls.

```sh
python3 -B tests/repair_lab.py pilot target/lab-pilot --seed 410
```

The pilot takes the first practice and evaluation cases in the smallest
group. It stops if practice fails. A verified practice repair is saved
to memory.json as numeric before and after weights plus visible observations.
The fresh and memory agents each start in a new database on the same
evaluation case. Only the memory agent gets the practice record. Each
agent has a four-call limit and a 16,384-token output ceiling per request.
The extra example increases input length. Actual token usage can differ.
Results are saved in results.json after each run. No training takes place.

One fixed-order pair tests the workflow. Estimating a memory effect requires
many pairs with counterbalanced order, a frozen memory snapshot and separate
reporting of provider failures, solve rates and token use.

## First live pilot

Seed 410 produced manifest digest
9d183398ffb0287348caa7cf8d728993aa03fa7ea3c916be406fb7a09349f784.
Claux used particle-ai/particle-1 through OpenRouter.

| Agent | Case | Hidden before | Hidden after | Calls | Reported tokens |
| --- | --- | ---: | ---: | ---: | ---: |
| Practice | w1-e1-000 | 146/277 | 277/277 | 3 | 7,052 |
| Fresh | w1-e1-001 | 152/277 | 277/277 | 3 | 6,923 |
| Memory | w1-e1-001 | 152/277 | 277/277 | 3 | 8,009 |

Every run passed all 12 visible examples and preserved all previously
correct outputs. Both evaluation agents found the same weights. The
memory agent used 1,086 additional tokens. This pair showed no accuracy
or call-count benefit from the practice example.

## Twelve matched pairs on two-edit tasks

The follow-up used the first four two-edit evaluation cases at each
width in seed 410. The first agent alternated within each width. Three
pairs ran concurrently, with the two agents in each pair running in order.
Each run started with a new database and fixture. The memory agent received
only the same verified one-edit, one-unit practice record from the pilot.
No evaluation result became an example. There was no training.

A solve required full visible and held-out correctness, policy approval
and verified promotion to a local fixture branch. All scheduled pairs count
toward completion, even if a provider response was unusable. The two arms
used Particle-1 through Claux and OpenRouter, with the same four-call cap
and 16,384-token per-response limit. Input lengths differed.

| Hidden width | Fresh solved | Memory solved |
| --- | ---: | ---: |
| 1 | 4/4 | 4/4 |
| 2 | 3/4 | 4/4 |
| 3 | 3/4 | 1/4 |
| Overall | 10/12 | 9/12 |

Both arms solved eight cases. Fresh alone solved two, memory alone solved
one, and neither solved one. All 19 tested edits passed all 12 visible
and 277 held-out points. All five unresolved attempts returned a length
finish with missing content. No failed request was repeated. These results
show no clear solve-rate advantage for the example. They do not isolate
its effect on the quality of proposed edits.

The runs used 67 calls. On the eight mutually solved cases, fresh used
85,509 reported tokens and memory used 81,018. Memory used fewer tokens
on four of those eight. Usage was incomplete for the five unresolved
attempts, so the totals cannot establish a cost advantage. Per-run results
are in docs/paired-repair-results.csv. Blank token counts mean unknown.

### Replay

Use the retained pilot directory from seed 410. The plan command checks
the practice record and writes the schedule and digests without provider
calls. The live command requires the same delegated scope and provider
settings as the pilot. It can spend up to 96 calls. Use a new output
directory for each command.

```sh
python3 -B tests/paired_study.py plan target/paired-plan --pilot target/lab-pilot --max-output-tokens 16384
python3 -B tests/paired_study.py live target/paired-live --pilot target/lab-pilot --max-output-tokens 16384 --request-timeout 150
python3 -B tests/study_results.py target/paired-live
OLLO_PAIRED_REPLAY=target/paired-live python3 -B -m unittest discover -s tests -p 'test_paired_study.py'
```

Analysis checks every journal's objective and configured limits, checks
the candidate digest against runtime test evidence and repeats scoring
in Python. It requires all 24 reports. Keep the private trial directories
locally for replay. A useful next comparison would rerun the same full
schedule with a higher response ceiling for both arms.

## Higher coordinator response limit

The first increase set the paired study ceiling to 32,768 tokens per call.
An explicit --max-output-tokens overrides OLLO_EVAL_MAX_OUTPUT_TOKENS.
Values from 1 to 65,536 are accepted. Ollo caps the managed Claux worker's
output reservation at the smaller of the configured limit and 16,384 to
leave input space in its 32,000-token context. The original pilot retains
its own settings.

Use a new directory and the same live environment. The runner snapshots
Claux once and runs the first pair before parallel batches. An action
failure stops that pair and prevents subsequent batches. A batch already
in flight can finish. The default aggregate budget is 96 calls. Use
--call-budget to lower it. Each batch must fit at its worst-case size.

```sh
python3 -B tests/paired_study.py live target/paired-high --pilot target/lab-pilot --max-output-tokens 32768 --request-timeout 150
python3 -B tests/study_results.py target/paired-high
python3 -B tests/compare_limits.py target/paired-live target/paired-high
```

The comparison checks the two plan files, replays scoring from both studies
and writes comparison.csv in the second directory. Peak response counts
cover completed calls with reported usage only. A truncated call may have
no usage record. The low peak shown for an unresolved case can therefore
belong to an earlier successful call.

| Coordinator limit | Fresh solved | Memory solved | Total solved | Length stops |
| --- | ---: | ---: | ---: | ---: |
| 16,384 | 10/12 | 9/12 | 19/24 | 5 |
| 32,768 | 9/12 | 11/12 | 20/24 | 4 |

Of the five earlier length stops, three succeeded on repeat. Two earlier
successes stopped at length this time. Three successful runs used more
than 16,384 completion tokens in a single call, peaking at 23,491.
Both agents solved nine common cases. Across those cases fresh reported
117,088 tokens and memory reported 108,506. All 20 tested edits passed.
The small sample, run variability, changed batching and different Claux
builds (baseline b9bf08c523, repeat dfc3223df7) limit causal conclusions.
See docs/paired-response-limits.csv for the individual outcomes.

### Excluded infrastructure runs

The first higher-limit run used 82 calls. Passing 32,768 through as the
worker reservation caused 20 Claux compaction failures. Three runs timed
out and one required review. None reached verification. After separating
the limits, executable pinning stopped one attempt after two calls when
the Claux build changed during launch. The subsequent fixed-snapshot
comparison used 68 calls. In total the follow-up used 152 calls including
infrastructure failures. Missing usage prevents a complete cost comparison.

## 65,536-token repeat

The paired study now defaults to 65,536 coordinator output tokens.
The managed worker still reserves up to 16,384. For this repeat we reused
the previous study's saved Claux executable. The comparison verified both
snapshots and the pinned digest in all 48 worker specifications. Cases,
order, practice example, four-call budget and 150-second request timeout
were unchanged. The run used 70 calls.

| Coordinator ceiling | Fresh solved | Memory solved | Verified total |
| --- | ---: | ---: | ---: |
| 32,768 | 9/12 | 11/12 | 20/24 |
| 65,536 | 11/12 | 9/12 | 20/24 |

Seventeen runs solved at both limits, three only at each limit and one
at neither. All 20 tested edits passed. Three coordinator calls timed out.
The fourth unresolved run (w3-e2-003, memory) exhausted its four calls
after the worker returned a diff. Its array passed all 12 visible and
277 hidden cases in a separate offline Python check. It never reached
application, isolated verification or promotion and remains unsolved.

There were no length stops. One successful response exceeded 32,768
tokens (34,154 on w3-e2-005, memory). That case also succeeded in the
previous study. No newly solved run used the additional output space in
a completed response. The higher ceiling showed no net improvement in
completion. The fresh and memory rankings reversed again. With just one
run per condition per case, neither ranking is reliable.

See docs/paired-response-64k.csv. To repeat with a trusted retained snapshot,
use the previous delegated scope setup with a new trial directory.

```sh
export OLLO_TEST_CLAUX="$PWD/target/paired-high/claux"
python3 -B tests/paired_study.py live target/paired-64k --pilot target/lab-pilot --max-output-tokens 65536 --request-timeout 150
python3 -B tests/study_results.py target/paired-64k
python3 -B tests/compare_limits.py target/paired-high target/paired-64k --require-same-claux
```


## Orchestration after the 65,536-token study

The paired runner now allows 300 seconds per provider request. Use
--request-timeout with an integer from 1 to 600 seconds to override this.
The per-worker execution cap stays at 360 seconds. The outer CLI deadline
allows for the worker and a subsequent coordinator call plus cleanup.
The plan records the request timeout. Analysis treats older plans as
150 seconds and checks each journal against its plan. A timeout still
requires reconciliation because the provider may have processed the request.

When a worker spends the final call producing a valid diff, a sole eligible
deterministic patch step can proceed to approval. Application, testing and
promotion still require separate approvals. The four-call cap is unchanged.

An offline replay of the saved w3-e2-003 memory proposal used a fresh
fixture and a scripted loopback provider. The worker returned that edit
on the last of three calls. With zero calls left, the coordinator obtained
three separate local approvals, verified 12 visible and 277 hidden cases
and created a review branch. The original study results remain unchanged.
## Live repeat after the orchestration changes

The repeat used Particle-1 over OpenRouter, the same pinned Claux build,
the same schedule and memory, and the same 65,536-token coordinator ceiling.
The request timeout increased from 150 to 300 seconds and the local patch
steps could proceed after the last model call. The runner recorded 72 calls.

| Arm | Prior verified | Repeat verified | Repeat reported tokens |
| --- | ---: | ---: | ---: |
| Fresh | 11/12 | 12/12 | 163,091 |
| Memory | 9/12 | 10/12 | 232,764 |

All four previously interrupted runs succeeded. Two other memory runs
failed. On w1-e2-001 the proposed edit still matched only 6 of 12 visible
and 112 of 277 hidden cases. On w3-e2-005 the array matched the target,
but leading spaces before both diff markers made the hunk invalid. The
runtime rejected it before application. Neither counted as a solve.

The longest coordinator request took approximately 123 seconds according
to journal timestamps. Every run used three of four calls. Neither the
longer deadline nor the zero-budget path was necessary for the observed
results. This repeat cannot establish a causal improvement. On the ten
mutually solved pairs, memory used 202,861 tokens versus 133,266 for fresh.
See docs/paired-timeout-results.csv for individual outcomes.
