"""Three memory conditions, each tested on the same wider networks."""
import argparse
import csv
from concurrent.futures import ThreadPoolExecutor
import itertools
import json
import os
from pathlib import Path

from paired_study import execute, snapshot_claux
from repair_lab import GRID, forward, generate
from self_host_demo import digest, require, write_json
from study_results import analyze, read_result

ARMS = ('fresh', 'examples', 'strategy')
WIDTHS = (4, 6, 8)
SEED = 411
MODEL = 'particle-ai/particle-1'


def archive(history):
    # Retire the entire earlier benchmark from evaluation. Select the first
    # fresh task at each width before looking at any new outcomes.
    records = json.loads(Path(__file__).with_name('complex_memory.json').read_text())
    selected = ('w1-e2-001', 'w2-e2-001', 'w3-e2-001')
    source = [c for c in generate() if c['id'] in selected]
    expected = [dict(case=c['id'], before=c['base'], after=c['target'], observations=c['visible'])
                for c in source]
    require(records == expected, 'unexpected prior repairs')
    if history:
        prior = analyze(history)
        require(prior['plan']['seed'] == 410 and prior['plan']['model'] == MODEL, 'wrong prior study')
        verified = {p['case'] for p in prior['pairs'] if p['fresh']['solved']}
        for record in records:
            require(record['case'] in verified, 'missing verified prior example')
            report = json.loads((history / record['case'] / 'fresh/report.json').read_text())
            require(record['after'] == report['wsp']['weights'], 'archived repair differs')
    # Preserve the original prompt field order even after JSON serialization.
    return [{key: record[key] for key in template} for record, template in zip(records, expected, strict=True)]


def strategy(records):
    additive = 0
    for record in records:
        before, after = record['before'], record['after']
        changed = [i for i, (a,b) in enumerate(zip(before, after)) if a != b]
        require(len(changed) == 2, 'expected two edits')
        singles = []
        for i in changed:
            w = before.copy()
            w[i] = after[i]
            singles.append(w)
        if all(sum(forward(w,x,y) - old for w in singles) == desired - old
               for x,y,old,desired in record['observations']):
            additive += 1
    hint = ('Check pairs within a single block first. Recompute the ReLU and multiplier jointly.'
            if additive * 2 < len(records) else
            'Check pairs in distinct blocks first. Their output changes add independently.')
    return (f'In {len(records)-additive} of {len(records)} prior repairs, the two edits interacted. '
            f'{hint} Also consider other pairs. Verify all rows, including unchanged outputs.')


def prepare(records, edits=2):
    seed = {2: SEED, 3: 412}[edits]
    cases = [c for c in generate(seed, 4, widths=WIDTHS, edit_counts=(edits,))
             if c['split'] == 'evaluation']
    signatures = {tuple(forward(record[key], *xy) for xy in GRID)
                  for record in records for key in ('before', 'after')}
    require(all(tuple(forward(c[k], *xy) for xy in GRID) not in signatures
                for c in cases for k in ('base', 'target')), 'archive overlap')
    # Each condition takes each position twice. Reverse the order within widths.
    orders = list(itertools.permutations(ARMS))
    groups = [(case, orders[i]) for case, i in zip(cases, (0,5,1,3,2,4), strict=True)]
    memory = dict(fresh=[], examples=records, strategy=strategy(records))
    if edits == 3:
        memory['strategy'] += ' For a third edit, consider both the same and other blocks.'
    plan = dict(seed=seed, model=MODEL, request_timeout=300, calls_per_arm=4,
                max_output_tokens=65536, cases_sha256=digest(json.dumps(cases,sort_keys=True).encode()),
                memory_sha256=digest(json.dumps(memory,sort_keys=True).encode()),
                groups=[dict(case=c['id'], order=list(order)) for c,order in groups])
    return groups, memory, plan


def summarize(rows):
    totals = {}
    for arm in ARMS:
        subset = [r for r in rows if r['arm'] == arm]
        known = [r['tokens'] for r in subset if r['tokens'] is not None]
        totals[arm] = dict(attempts=len(subset), solved=sum(r['solved'] for r in subset),
                           tested=sum(r['tested'] for r in subset),
                           calls=sum(r['calls'] for r in subset), reported_tokens=sum(known),
                           missing_usage=len(subset)-len(known))
    return totals


def export(root, rows):
    write_json(root / 'analysis.json', rows)
    with (root / 'outcomes.csv').open('w', newline='') as stream:
        writer = csv.writer(stream, lineterminator='\n')
        writer.writerow(['case','arm','solved','tested','reason','diagnostic','finish','calls','tokens',
                         'visible_correct','hidden_correct','hidden_regressions'])
        for row in rows:
            diagnostic = row['diagnostic'] or {}
            writer.writerow([row['case'],row['arm'],row['solved'],row['tested'],row['reason'],
                             diagnostic.get('kind'), diagnostic.get('finish_reason'),
                             row['calls'],row['tokens'],row.get('visible', {}).get('after'),
                             row.get('hidden', {}).get('after'),row.get('hidden', {}).get('regressions')])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=['plan','live','score'])
    parser.add_argument('directory', type=Path)
    parser.add_argument('--edits', type=int, choices=(2, 3), default=2)
    parser.add_argument('--history', type=Path, help='Also verify archive against original run journals')
    args = parser.parse_args()
    root = args.directory.resolve()
    groups, memory, plan = prepare(archive(args.history), args.edits)
    if args.mode == 'score':
        require(json.loads((root / 'plan.json').read_text()) == plan and
                json.loads((root / 'memory.json').read_text()) == memory, 'plan or memory changed')
        snapshot = digest((root / 'claux').read_bytes())
        rows = []
        for case, order in groups:
            for arm in order:
                path = root / case['id'] / arm
                spec = json.loads((path / 'spec.json').read_text())
                require(spec['worker']['claux_sha256'] == snapshot, 'Claux changed')
                row = read_result(path, plan, case, memory[arm])
                rows.append(dict(case=case['id'], arm=arm, **row))
        export(root, rows)
        print(json.dumps(summarize(rows), indent=2))
        return
    root.mkdir(mode=0o700)
    write_json(root / 'plan.json', plan)
    write_json(root / 'memory.json', memory)
    print(plan, memory['strategy'], flush=True)
    if args.mode == 'live':
        require(os.environ['OLLO_EVAL_MODEL'] == MODEL, 'wrong provider model')
        os.environ['OLLO_EVAL_MAX_CALLS'] = str(plan['calls_per_arm'])
        os.environ['OLLO_EVAL_MAX_OUTPUT_TOKENS'] = str(plan['max_output_tokens'])
        snapshot_claux(root)
        with ThreadPoolExecutor(max_workers=3) as pool:
            for offset in (0, 1):
                jobs = [pool.submit(execute, root, case, order, memory, plan['request_timeout'])
                        for case,order in groups[offset::2]]
                for job in jobs:
                    job.result()


if __name__ == '__main__':
    main()
