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
