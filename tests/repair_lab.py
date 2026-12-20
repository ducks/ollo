"""Seeded neural repair benchmark. Only the explicit pilot command calls a provider."""
import argparse
import itertools
import json
import os
from pathlib import Path
import random
import re

from coordination_eval import run
from self_host_demo import digest, require, write_json

GRID = tuple(itertools.product(range(-8, 9), repeat=2))
DOMAIN = tuple(range(-3, 4))


def forward(w, x, y):
    return w[-1] + sum(w[j+3]*max(0, w[j]*x+w[j+1]*y+w[j+2]) for j in range(0, len(w)-1, 4))


def candidates(base, edits):
    for n in range(1, edits+1):
        for ix in itertools.combinations(range(len(base)), n):
            for values in itertools.product(*[[v for v in DOMAIN if v != base[i]] for i in ix]):
                w = base.copy()
                for i, value in zip(ix, values):
                    w[i] = value
                yield w


def generate(seed=410, per_group=40, *, widths=(1, 2, 3), edit_counts=(1, 2)):
    rng = random.Random(seed)
    seen = set()
    for width, edits in itertools.product(widths, edit_counts):
        accepted = 0
        for _ in range(per_group*100):
            target = [rng.choice(DOMAIN) for _ in range(4*width+1)]
            if any(not target[j+3] or target[j:j+2] == [0, 0] for j in range(0, 4*width, 4)):
                continue
            base = target.copy()
            for j in rng.sample(range(len(base)), edits):
                base[j] = rng.choice([v for v in DOMAIN if v != base[j]])
            inputs = rng.sample(GRID, 12)
            visible = [[x, y, forward(base,x,y), forward(target,x,y)] for x,y in inputs]
            if not 2 <= sum(a == b for _,_,a,b in visible) <= 10:
                continue
            labels = tuple(forward(target,*xy) for xy in GRID)
            original = tuple(forward(base,*xy) for xy in GRID)
            if labels in seen or original in seen:
                continue
            if any(w != target and all(forward(w,x,y) == z for x,y,_,z in visible)
                   for w in candidates(base, edits)):
                continue
            seen.update((labels, original))
            split = 'practice' if accepted % 2 == 0 else 'evaluation'
            yield dict(id=f'w{width}-e{edits}-{accepted:03}', split=split, edits=edits,
                       width=width, base=base, visible=visible, target=target)
            accepted += 1
            if accepted == per_group:
                break
        require(accepted == per_group, 'could not generate enough unambiguous cases')


class Trial:
    def __init__(self, case, memory=()):
        self.case = case
        base = case['base']
        self.SOURCE = f"pub fn weights() -> [i64; {len(base)}] {{\n    {base}\n}}\n"
        goal = ("Read src/lib.rs first. Repair this ReLU network. Each consecutive block of four "
                "weights [a,b,c,d] contributes d*max(0,a*x+b*y+c). Sum the blocks then add the "
                f"final scalar bias. Change at most {case['edits']} entries. All entries must be "
                f"integers in [-3,3]. Rows [x,y,current,desired]: {case['visible']}. "
                "Infer the array yourself. Tell the worker the exact original source and your array. "
                "Require just a diff with --- a/src/lib.rs then +++ b/src/lib.rs then @@ -2 +2 @@ "
                "and the removed and added lines with four spaces indentation. No tools or prose.")
        if isinstance(memory, str):
            goal += ' ' + memory
        elif memory:
            goal += ' Prior practice attempts on different networks: ' + json.dumps(memory)
        self.TASK = dict(name='lab_' + case['id'], goal=goal, examples=['visible','hidden'],
                         max_output_tokens=16384)
        visible = {(x,y) for x,y,_,_ in case['visible']}
        self.groups = (sorted(visible), sorted(set(GRID)-visible))

    def parse(self, line):
        require(re.fullmatch(r'    \[ *-?[0-3](?: *, *-?[0-3])* *,? *\]', line), 'invalid array')
        weights = [int(v) for v in re.findall(r'-?[0-3]', line)]
        base = self.case['base']
        require(len(weights) == len(base) and
                0 < sum(a != b for a,b in zip(base,weights)) <= self.case['edits'], 'edit budget')
        return weights

    def contract(self):
        result = ''
        for i, group in enumerate(self.groups):
            rows = [(x,y,forward(self.case['target'],x,y)) for x,y in group]
            result += f"""
#[test]
fn example_{i}() {{
    let weights = fixture::weights();
    for (x,y,expected) in {rows} {{
        let mut score = *weights.last().unwrap();
        for u in weights.chunks_exact(4) {{
            score += u[3]*(u[0]*x+u[1]*y+u[2]).max(0);
        }}
        assert_eq!(score, expected);
    }}
}}
"""
        return result

    def evaluate(self, weights):
        result = dict(weights=weights)
        for name, points in zip(('visible','hidden'), self.groups):
            old = new = lost = 0
            for xy in points:
                target = forward(self.case['target'], *xy)
                before = forward(self.case['base'], *xy) == target
                after = forward(weights, *xy) == target
                old += before
                new += after
                lost += before and not after
            result[name] = dict(total=len(points), before=old, after=new, regressions=lost)
        result['passed'] = all(result[k]['after'] == result[k]['total'] for k in ('visible','hidden'))
        return result


def practice_record(case, report):
    require(case['split'] == 'practice', 'evaluation data cannot enter memory')
    require(report['objective_completed'] and report['verified'] and report['wsp']['passed'],
            'no verified practice repair')
    trial = Trial(case)
    weights = trial.parse('    ' + json.dumps(report['wsp']['weights']))
    require(trial.evaluate(weights)['passed'], 'practice replay mismatch')
    return dict(case=case['id'], before=case['base'], after=weights, observations=case['visible'])


def pilot(root, cases):
    require(os.environ['OLLO_EVAL_MODEL'] == 'particle-ai/particle-1', 'pilot requires Particle-1')
    os.environ['OLLO_EVAL_MAX_CALLS'] = '4'
    os.environ['OLLO_EVAL_MAX_OUTPUT_TOKENS'] = '16384'
    results = {}
    for arm, case in zip(('practice', 'fresh', 'memory'), (cases[0], cases[1], cases[1])):
        directory = root / arm
        directory.mkdir(mode=0o700)
        memory = json.loads((root / 'memory.json').read_text()) if arm == 'memory' else []
        trial = Trial(case, memory)
        report = run(directory, trial.TASK, os.environ['OLLO_EVAL_ENDPOINT'], True,
                     unattended=True, experiment=trial)
        results[arm] = dict(case=case['id'], reason=report['reason'], metrics=report['metrics'],
                            score=report['wsp'], model=report['model'])
        write_json(root / 'results.json', results)
        print(arm, results[arm], flush=True)
        if arm == 'practice':
            write_json(root / 'memory.json', [practice_record(case, report)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['generate','pilot'])
    parser.add_argument('directory', type=Path)
    parser.add_argument('--seed', type=int, default=410)
    args = parser.parse_args()
    root = args.directory.resolve()
    root.mkdir(mode=0o700, exist_ok=False)
    cases = list(generate(args.seed))
    path = write_json(root / 'cases.json', cases)
    manifest = dict(seed=args.seed, count=len(cases), sha256=digest(path.read_bytes()),
                    practice=sum(c['split']=='practice' for c in cases))
    write_json(root / 'manifest.json', manifest)
    print(manifest, flush=True)
    if args.mode == 'pilot':
        pilot(root, cases)


if __name__ == '__main__':
    main()
