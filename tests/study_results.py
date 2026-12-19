"""Offline paired study analysis. Only numeric results and terminal reasons are exported."""
import argparse
from collections import Counter
import json
from pathlib import Path
import sqlite3

from paired_study import ARMS, schedule
from repair_lab import generate, Trial
from self_host_demo import digest, require, write_json


def read_result(folder, plan, case, memory):
    report = json.loads((folder / 'report.json').read_text())
    metrics = report['metrics']
    trial = Trial(case, memory)
    require(report['task'] == trial.TASK['name'] and report['model'] == plan['model']
            and report['unattended'] and not report['resumed']
            and metrics['model_calls'] <= plan['calls_per_arm'], 'wrong task, model or budget')
    solved = report['objective_completed']
    result = dict(solved=solved, reason=report['reason'], calls=metrics['model_calls'],
                  tokens=metrics['reported_tokens'], diagnostic=report.get('diagnostic'),
                  tested=False)
    db = sqlite3.connect((folder / 'state.db').resolve().as_uri() + '?mode=ro', uri=True)
    try:
        objective, config, limit = db.execute(
            "SELECT objective, config, max_calls FROM agents JOIN provider_configs ON agents.id=agent_id "
            "WHERE agents.id=?", (report['agent'],)).fetchone()
        provider = json.loads(config)
        require(objective == trial.TASK['goal'] and provider['model'] == plan['model']
                and provider['max_output_tokens'] == plan['max_output_tokens']
                and provider['timeout_seconds'] == plan.get('request_timeout', 150)
                and limit == plan['calls_per_arm'], 'objective or provider mismatch')
        rows = db.execute("SELECT outcome FROM actions WHERE agent_id=? AND tool='worker.patch_verify' "
                          "AND status IN ('succeeded','failed_known')", (report['agent'],)).fetchall()
    finally:
        db.close()
    require(len(rows) <= 1, 'multiple attempts')
    if rows:
        evidence = json.loads(rows[0][0])
        source = (folder / 'candidate-1/src/lib.rs').read_bytes()
        require(evidence['source'] == 'runtime' and evidence['result_sha256'] == digest(source),
                'candidate changed')
        if evidence['status'] in ('passed', 'failed'):
            line = source.decode().splitlines()[1]
            require(source == trial.SOURCE.replace(trial.SOURCE.splitlines()[1], line).encode(),
                    'source mismatch')
            score = trial.evaluate(trial.parse(line))
            require(score['passed'] == (evidence['status'] == 'passed'), 'scorer disagreement')
            result.update(tested=True, visible=score['visible'], hidden=score['hidden'])
    if solved:
        require(result['tested'] and report['verified'] and score['passed'] and report['wsp'] == score
                and report['promotion']['result_sha256'] == digest(source), 'unverified success')
    return result


def summarize(pairs):
    outcomes = Counter()
    for pair in pairs:
        winners = [arm for arm in ARMS if pair[arm]['solved']]
        outcomes['both' if len(winners) == 2 else winners[0] if winners else 'neither'] += 1
    totals = {}
    for arm in ARMS:
        rows = [pair[arm] for pair in pairs]
        known = [r['tokens'] for r in rows if r['tokens'] is not None]
        totals[arm] = dict(solved=sum(r['solved'] for r in rows),
                           tested=sum(r['tested'] for r in rows),
                           calls=sum(r['calls'] for r in rows),
                           reported_tokens=sum(known), missing_usage=len(rows)-len(known),
                           reasons=dict(Counter(r['reason'] for r in rows)))
    comparable = [p for p in pairs if all(p[a]['solved'] and p[a]['tokens'] is not None for a in ARMS)]
    matched = {a: sum(p[a]['tokens'] for p in comparable) for a in ARMS}
    return dict(n=len(pairs), matched_tokens=dict(n=len(comparable), **matched),
                paired={k: outcomes[k] for k in (*ARMS, 'both', 'neither')}, arms=totals)


def analyze(root):
    plan = json.loads((root / 'plan.json').read_text())
    cases = list(generate(plan['seed']))
    require(digest((root / 'memory.json').read_bytes()) == plan['memory_sha256']
            and digest(json.dumps(cases,sort_keys=True).encode()) == plan['cases_sha256'],
            'benchmark or memory changed')
    pilot = cases[0]
    memory = [dict(case=pilot['id'], before=pilot['base'], after=pilot['target'],
                   observations=pilot['visible'])]
    require(memory == json.loads((root / 'memory.json').read_text()), 'unexpected practice data')
    expected = schedule(cases)
    require(plan['pairs'] == [dict(case=c['id'], order=list(order)) for c, order in expected],
            'unexpected schedule')
    pairs = []
    for case, order in expected:
        pair = dict(case=case['id'], width=case['width'], first=order[0])
        for arm in ARMS:
            pair[arm] = read_result(root / case['id'] / arm, plan, case,
                                    memory if arm == 'memory' else [])
        pairs.append(pair)
    return dict(plan=plan, pairs=pairs, summary=summarize(pairs))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    root = parser.parse_args().directory
    data = analyze(root)
    write_json(root / 'analysis.json', data)
    print(json.dumps(data['summary'], indent=2))
