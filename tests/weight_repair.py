"""One-shot numeric repair from labeled observations, with a disjoint evaluation grid."""
import json
import re
import sqlite3

from self_host_demo import digest, require

SOURCE = """pub fn weights() -> [i64; 9] {
    [1, -1, -2, -1, -1, 1, 2, -3, 1]
}
"""
OBSERVED = ((0, 0), (1, 0), (0, 1), (-1, 0), (0, -1), (2, 1),
            (3, -1), (-3, 1), (2, 4), (-1, -3), (1, -4), (4, 3))


def parse(line):
    require(re.fullmatch(r'    \[ *-?[0-9](?: *, *-?[0-9]){8} *,? *\]', line),
            'expected nine signed integer weights')
    values = json.loads(line.strip().rstrip(']').rstrip(' ,') + ']')
    require(sum(x != y for x, y in zip(values, BASE)) <= 2, 'too many weights changed')
    return values


BASE = json.loads(SOURCE.splitlines()[1])


def predict(weights, x, y):
    a, b, c, d, e, f, g, h, i = weights
    return g * max(0, a*x+b*y+c) + h * max(0, d*x+e*y+f) + i


def label(x, y):
    # Evaluator only. No teacher code, hidden labels or holdout inputs in the objective.
    return 1 + 2 * (max(0, 1-y+x) - max(0, 1-y-x))


def observations():
    return [(x, y, predict(BASE, x, y), label(x, y)) for x, y in OBSERVED]


def diagnostics():
    a, b, c, d, e, f, *_ = BASE
    return [[x, y, max(0, a*x+b*y+c), max(0, d*x+e*y+f), current, desired]
            for x, y, current, desired in observations()]


TASK = dict(name='weight_repair', max_output_tokens=16384, goal=(
    'Read src/lib.rs first. Repair a neural network using the observations below. '
    'Weights [a,b,c,d,e,f,g,h,i] produce g*relu(a*x+b*y+c)+h*relu(d*x+e*y+f)+i '
    'where relu(z)=max(0,z). Change at most two weights to match the desired outputs '
    'including previously correct cases. Infer the edit from these [x,y,current_relu1,current_relu2,current,desired] rows: '
    + json.dumps(diagnostics()) + '. Change only line 2 of the original file. '
    'Keep four spaces indentation and a single array of nine integers, each from -9 to 9. '
    'No expressions or comments. Supply the exact source to the worker, which cannot read files. '
    'As coordinator, solve the equations yourself before delegation. Start with rows where one unit is inactive. Check every visible row. '
    'Give the worker your inferred array and original source. Require just the diff, '
    'starting with --- a/src/lib.rs then +++ b/src/lib.rs then @@ -2 +2 @@ '
    'and exactly the removed and added array lines. No commentary or fences. '
    'Once you receive a structurally valid diff, apply it immediately and let the runtime '
    'test it. Promote for review if it passes.'),
    examples=['observed', 'held_out'])


def held_out():
    return [(x, y) for x in range(-32, 33) for y in range(-32, 33) if (x, y) not in OBSERVED]


def contract():
    # Cargo runs the actual generated array through an independent Rust forward pass.
    tests = []
    for index, points in enumerate((OBSERVED, held_out())):
        rows = ','.join(f'({x},{y},{label(x,y)})' for x, y in points)
        tests.append(f"""
#[test]
fn example_{index}() {{
    let [a,b,c,d,e,f,g,h,i] = fixture::weights();
    let rows: &[(i64,i64,i64)] = &[{rows}];
    for &(x,y,expected) in rows {{
        let left = (a*x + b*y + c).max(0);
        let right = (d*x + e*y + f).max(0);
        assert_eq!(g*left + h*right + i, expected);
    }}
}}
""")
    return ''.join(tests)


def score(weights, points):
    before = after = regressions = 0
    for x, y in points:
        expected = label(x, y)
        old = predict(BASE, x, y) == expected
        new = predict(weights, x, y) == expected
        before += old
        after += new
        regressions += old and not new
    return dict(total=len(points), before=before, after=after, regressions=regressions)


def evaluate(weights):
    observed = score(weights, OBSERVED)
    unseen = score(weights, held_out())
    changes = [i for i, (a, b) in enumerate(zip(BASE, weights)) if a != b]
    return dict(original=BASE, weights=weights, changed_indices=changes,
                observed=observed, held_out=unseen,
                passed=0 < len(changes) <= 2 and all(
                    s['after'] == s['total'] and s['after'] > s['before'] and not s['regressions']
                    for s in (observed, unseen)))


def failed_attempt(root):
    """Import a tested, rejected candidate. Never forward prior free text or holdout results."""
    report = json.loads((root / 'report.json').read_text())
    require(report['task'] == TASK['name'] and not report['objective_completed'],
            'expected failed weight trial')
    candidate = (root / 'candidate-1/src/lib.rs').read_bytes()
    line = candidate.decode().splitlines()[1]
    weights = parse(line)
    require(candidate == SOURCE.replace(SOURCE.splitlines()[1], line).encode(), 'unexpected source')
    db = sqlite3.connect((root / 'state.db').resolve().as_uri() + '?mode=ro', uri=True)
    try:
        [(raw,)] = db.execute("SELECT outcome FROM actions WHERE agent_id=? AND tool='worker.patch_verify' "
                              "AND status='failed_known'", (report['agent'],)).fetchall()
    finally:
        db.close()
    evidence = json.loads(raw)
    require(evidence['source'] == 'runtime' and evidence['status'] == 'failed'
            and evidence['result_sha256'] == digest(candidate), 'unverified prior candidate')
    outputs = [predict(weights, x, y) for x, y in OBSERVED]
    require(outputs != [label(x, y) for x, y in OBSERVED], 'no visible mistakes')
    return dict(weights=weights, predictions=outputs)
