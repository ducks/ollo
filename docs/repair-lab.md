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
python3 -B tests/paired_study.py plan target/paired-plan --pilot target/lab-pilot
python3 -B tests/paired_study.py live target/paired-live --pilot target/lab-pilot
python3 -B tests/study_results.py target/paired-live
OLLO_PAIRED_REPLAY=target/paired-live python3 -B -m unittest discover -s tests -p 'test_paired_study.py'
```

Analysis checks every journal's objective and configured limits, checks
the candidate digest against runtime test evidence and repeats scoring
in Python. It requires all 24 reports. Keep the private trial directories
locally for replay. A useful next comparison would rerun the same full
schedule with a higher response ceiling for both arms.
