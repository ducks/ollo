"""Compare two journal-verified studies on the same schedule."""
import argparse
import csv
import json
from collections import Counter
from pathlib import Path
import sqlite3

from self_host_demo import digest, require
from study_results import analyze, ARMS


def peak_completion(folder):
    db = sqlite3.connect((folder / 'state.db').resolve().as_uri() + '?mode=ro', uri=True)
    try:
        responses = db.execute("SELECT response FROM model_calls WHERE status='completed'").fetchall()
    finally:
        db.close()
    sizes = [(json.loads(raw).get('usage') or {}).get('completion_tokens') for raw, in responses]
    return max((size for size in sizes if size is not None), default=None)


def claux_digest(root, plan):
    snapshot = digest((root / 'claux').read_bytes())
    for pair in plan['pairs']:
        for arm in ARMS:
            spec = json.loads((root / pair['case'] / arm / 'spec.json').read_text())
            require(spec['worker']['claux_sha256'] == snapshot, 'Claux digest differs within study')
    return snapshot


def compare(previous, current, *, require_same_claux=False):
    old, new = analyze(previous), analyze(current)
    for study in (old, new):
        # Plans recorded before request timeouts became configurable used 150s.
        study['plan'].setdefault('request_timeout', 150)
    before = old['plan']['max_output_tokens']
    after = new['plan']['max_output_tokens']
    require(before < after and dict(old['plan'], max_output_tokens=after) == new['plan'],
            'plans must differ only by a higher output ceiling')
    if require_same_claux:
        require(claux_digest(previous, old['plan']) == claux_digest(current, new['plan']),
                'Claux snapshots differ between studies')
    rows = []
    for a, b in zip(old['pairs'], new['pairs'], strict=True):
        for arm in ARMS:
            first, second = a[arm], b[arm]
            peak = peak_completion(current / b['case'] / arm)
            rows.append(dict(case=b['case'], arm=arm, old_limit=before, new_limit=after,
                             old_solved=first['solved'], new_solved=second['solved'],
                             new_tested=second['tested'], new_reason=second['reason'],
                             new_diagnostic=(second['diagnostic'] or {}).get('kind'),
                             new_finish=(second['diagnostic'] or {}).get('finish_reason'),
                             new_calls=second['calls'], new_tokens=second['tokens'],
                             new_peak_completed_response=peak))
    return rows


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('previous', type=Path)
    parser.add_argument('current', type=Path)
    parser.add_argument('--require-same-claux', action='store_true',
                        help='Verify both snapshots and every worker spec used the same Claux binary')
    args = parser.parse_args()
    rows = compare(args.previous, args.current, require_same_claux=args.require_same_claux)
    with (args.current / 'comparison.csv').open('w', newline='') as out:
        writer = csv.DictWriter(out, fieldnames=list(rows[0]), lineterminator='\n')
        writer.writeheader()
        writer.writerows(rows)
    print(Counter((r['old_solved'], r['new_solved']) for r in rows))
