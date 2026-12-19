"""Matched comparison on unseen two-edit networks. Only 'live' uses a provider."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
import shutil
from pathlib import Path

from repair_lab import Trial, generate, practice_record, run
from self_host_demo import digest, require, write_json

ARMS = ('fresh', 'memory')


def schedule(cases):
    strata = [[c for c in cases if c['split'] == 'evaluation' and c['width'] == w
               and c['edits'] == 2][:4] for w in (1, 2, 3)]
    require(all(len(group) == 4 for group in strata), 'incomplete strata')
    return [(case, ARMS if i % 2 == 0 else ARMS[::-1])
            for i, group in enumerate(zip(*strata)) for case in group]


def freeze(cases, pilot):
    report = json.loads((pilot / 'practice/report.json').read_text())
    require(report['task'] == 'lab_' + cases[0]['id'], 'unexpected practice task')
    record = practice_record(cases[0], report)
    require([record] == json.loads((pilot / 'memory.json').read_text()), 'memory mismatch')
    return [record]


def execute(root, case, order, memory, request_timeout=300):
    calls = 0
    for arm in order:
        folder = root / case['id'] / arm
        folder.mkdir(parents=True, mode=0o700)
        trial = Trial(case, memory[arm] if isinstance(memory, dict) else (memory if arm == 'memory' else []))
        report = run(folder, dict(trial.TASK, request_timeout=request_timeout), os.environ['OLLO_EVAL_ENDPOINT'], True,
                     unattended=True, experiment=trial)
        calls += report['metrics']['model_calls']
        if report['reason'] == 'action_failed':
            raise RuntimeError(f"Worker failed in {folder}. Inspect the journal before spending more calls.")
        print(case['id'], arm, report['reason'], report['metrics']['model_calls'], flush=True)
    return calls


def snapshot_claux(root):
    # Use one executable even if a concurrent build replaces the original.
    original = Path(os.environ['OLLO_TEST_CLAUX']).resolve(strict=True)
    snapshot = root / 'claux'
    shutil.copyfile(original, snapshot)
    snapshot.chmod(0o500)
    require(digest(snapshot.read_bytes()) == digest(original.read_bytes()), 'Claux changed during copy')
    os.environ['OLLO_TEST_CLAUX'] = str(snapshot)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('mode', choices=('plan', 'live'))
    parser.add_argument('directory', type=Path)
    parser.add_argument('--pilot', required=True, type=Path)
    parser.add_argument('--max-output-tokens', type=int,
                        default=os.environ.get('OLLO_EVAL_MAX_OUTPUT_TOKENS', '65536'),
                        help='Per-response token ceiling (default 65536 or OLLO_EVAL_MAX_OUTPUT_TOKENS)')
    parser.add_argument('--call-budget', type=int, default=96,
                        help='Stop before a batch could exceed this total call budget')
    parser.add_argument('--request-timeout', type=int, default=300,
                        help='Provider request deadline in seconds (1-600, default 300)')
    args = parser.parse_args()
    if not 1 <= args.request_timeout <= 600:
        parser.error('--request-timeout must be between 1 and 600')
    if not 1 <= args.max_output_tokens <= 65536:
        parser.error('--max-output-tokens must be between 1 and 65536')
    cases = list(generate())
    memory = freeze(cases, args.pilot)
    pairs = schedule(cases)
    root = args.directory.resolve()
    root.mkdir(mode=0o700)
    path = write_json(root / 'memory.json', memory)
    plan = dict(seed=410, model='particle-ai/particle-1', calls_per_arm=4, request_timeout=args.request_timeout,
                max_output_tokens=args.max_output_tokens, memory_sha256=digest(path.read_bytes()),
                cases_sha256=digest(json.dumps(cases,sort_keys=True).encode()),
                pairs=[dict(case=c['id'], order=order) for c, order in pairs])
    write_json(root / 'plan.json', plan)
    if args.mode == 'live':
        require(os.environ['OLLO_EVAL_MODEL'] == plan['model'], 'wrong model')
        os.environ['OLLO_EVAL_MAX_CALLS'] = str(plan['calls_per_arm'])
        os.environ['OLLO_EVAL_MAX_OUTPUT_TOKENS'] = str(plan['max_output_tokens'])
        snapshot_claux(root)
        pair_budget = 2 * plan['calls_per_arm']
        require(args.call_budget >= pair_budget, 'insufficient budget for first pair')
        # Check the first pair before launching the remaining paid work.
        spent = execute(root, *pairs[0], memory, args.request_timeout)
        with ThreadPoolExecutor(max_workers=3) as pool:
            for group in range(1, len(pairs), 3):
                batch = pairs[group:group+3]
                require(spent + pair_budget * len(batch) <= args.call_budget,
                        'insufficient remaining budget for next batch')
                jobs = [pool.submit(execute, root, case, order, memory, args.request_timeout)
                        for case, order in batch]
                for job in jobs:
                    spent += job.result()


if __name__ == '__main__':
    main()
