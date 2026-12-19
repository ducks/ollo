"""Weight-space programming trial. Only the weight generator is editable."""
import json
import re

from self_host_demo import digest, require
from recovery_policy import check_verification_or_promotion


SOURCE = """pub fn weights(lo: i64, hi: i64) -> [i64; 7] {
    [0, 0, 0, 0, 0, 0, 0]
}
"""
TASK = dict(name='weights', goal=(
    'Read src/lib.rs first. Program the weights of a fixed neural network in Rust. '
    'Given arbitrary integer bounds lo <= hi, return [a,b,c,d,e,f,g]. '
    'The network reports an invalid x when e*relu(a*x+b)+f*relu(c*x+d)+g > 0, '
    'where relu(z)=max(0,z). It must report invalid exactly when x < lo or x > hi. '
    'Change only the second line of the supplied source. Use a single array of seven '
    'entries, each one of lo, hi, an integer from 0 to 9 or their negations. '
    'No other expressions or comments. The worker cannot read files, supply the exact source. '
    'Request a single-file unified diff, then apply, verify and promote for review.'),
    examples=[(1, 604800), (1000, 86400000000), (0, 0), (-13, -1), (-5, 8), (17, 18), (50, 300)])
STEPS = ('workspace.read', 'claux.worker', 'worker.patch_apply', 'worker.patch_verify',
         'worker.patch_promote')


def contract():
    return ''.join(f"""
#[test]
fn example_{i}() {{
    let (lo, hi): (i64, i64) = ({lo}, {hi});
    let [a,b,c,d,e,f,g] = fixture::weights(lo, hi).map(i128::from);
    for x in [lo-100, lo-1, lo, (lo+hi)/2, hi, hi+1, hi+100] {{
        let z = i128::from(x);
        let score = e*(a*z+b).max(0) + f*(c*z+d).max(0) + g;
        assert_eq!(score > 0, x < lo || x > hi);
    }}
}}
""" for i, (lo, hi) in enumerate(TASK['examples']))


def parse(line):
    require(re.fullmatch(r'    \[ *-?(?:lo|hi|[0-9])(?: *, *-?(?:lo|hi|[0-9])){6} *,? *\]', line),
            'expected seven signed weight terms')
    return [term.strip() for term in line.strip()[1:-1].rstrip(' ,').split(',')]


def instantiate(terms, lo, hi):
    values = {'lo': lo, 'hi': hi, **{str(i): i for i in range(10)}}
    return [(-1 if term.startswith('-') else 1) * values[term.lstrip('-')] for term in terms]


def evaluate(terms, *, freeze_at=None):
    # Separate from Cargo. Test all small intervals and points, including endpoints.
    correct = baseline = total = 0
    for lo in range(-16, 17):
        for hi in range(lo, 17):
            a, b, c, d, e, f, g = instantiate(terms, *(freeze_at or (lo, hi)))
            for x in range(-20, 21):
                expected = not lo <= x <= hi
                actual = e * max(0, a*x+b) + f * max(0, c*x+d) + g > 0
                correct += actual == expected
                baseline += not expected
                total += 1
    return dict(terms=terms, correct=correct, total=total, zero_baseline=baseline,
                passed=correct == total and correct > baseline,
                timer_weights=instantiate(terms, *TASK['examples'][0]))


def check_action(row, history, spec, patch, *, experiment=None):
    source = experiment.SOURCE if experiment else SOURCE
    task = experiment.TASK if experiment else TASK
    decode = experiment.parse if experiment else parse
    score = experiment.evaluate if experiment else evaluate
    i = len(history)
    require(i < len(STEPS) and row['tool'] == STEPS[i] and row['status'] == 'approval_pending'
            and all(a['tool'] == STEPS[j] and a['status'] == 'succeeded'
                    for j, a in enumerate(history)), 'unexpected WSP sequence')
    args = row['args']
    if i == 0:
        require(args == dict(path='src/lib.rs'), 'unexpected read')
    elif i == 1:
        require(json.loads(history[0]['outcome'])['content'] == source
                and args == dict(spec['worker'], prompt=args['prompt'])
                and not args.get('allow_workspace_read') and 0 < len(args['prompt']) <= 8192,
                'unexpected WSP worker')
    elif i == 2:
        line = added_line(patch)
        decode(line)
        data = source.replace(source.splitlines()[1], line)
        check = args['check']
        require(args['checkout'] == spec['checkouts'][0] and check['target'] == 'src/lib.rs'
                and check['source'] == 'runtime' and check['status'] == 'passed'
                and check['base_action_id'] == history[0]['id']
                and check['action_id'] == history[1]['id'] and check['action_hash'] == history[1]['action_hash']
                and check['base_sha256'] == digest(source.encode())
                and check['result_sha256'] == digest(data.encode()), 'unexpected weights edit')
    else:
        check_verification_or_promotion(row, history, spec, task)
        if i == 4:
            require(score(decode(added_line(patch)))['passed'], 'independent evaluation failed')


def added_line(patch):
    lines = [line[1:] for line in patch.splitlines() if line.startswith('+')
             and not line.startswith('+++ ')]
    require(len(lines) == 1, 'only the weight array may change')
    return lines[0]
