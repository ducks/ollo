import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest
from unittest.mock import patch

import paired_study
from compare_limits import peak_completion, compare, claux_digest
from self_host_demo import digest


class Limits(unittest.TestCase):
    def plan(self, *args, **env):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp) / 'study'
            command = ['paired_study.py', 'plan', str(root), '--pilot', temp, *args]
            with patch.dict(os.environ, env, clear=True), patch.object(sys, 'argv', command), \
                    patch.object(paired_study, 'generate', return_value=[]), \
                    patch.object(paired_study, 'freeze', return_value=[]), \
                    patch.object(paired_study, 'schedule', return_value=[]), patch('builtins.print'):
                paired_study.main()
            return json.loads((root / 'plan.json').read_text())

    def test_limit_precedence(self):
        base = self.plan()
        self.assertEqual(base['max_output_tokens'], 65536)
        self.assertEqual(base['calls_per_arm'], 4)
        self.assertEqual(self.plan(OLLO_EVAL_MAX_OUTPUT_TOKENS='16384'),
                         dict(base, max_output_tokens=16384))
        self.assertEqual(self.plan('--max-output-tokens', '32768', OLLO_EVAL_MAX_OUTPUT_TOKENS='16384'),
                         dict(base, max_output_tokens=32768))

    def test_request_timeout_config(self):
        self.assertEqual(self.plan()['request_timeout'], 300)
        self.assertEqual(self.plan('--request-timeout', '150')['request_timeout'], 150)
        for value in ('0', '601'):
            with self.assertRaises(SystemExit), patch('sys.stderr'):
                self.plan('--request-timeout', value)

    def test_bad_limits_rejected(self):
        for n in ('0', '-1', '65537', 'invalid'):
            with self.assertRaises(SystemExit), patch('sys.stderr'):
                self.plan('--max-output-tokens', n)

    def test_failed_worker_stops_pair(self):
        case = dict(id='w1-e2-001', edits=2, base=[1,1,1,1,1], visible=[])
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, OLLO_EVAL_ENDPOINT='fixture'), \
                patch.object(paired_study, 'run', return_value=dict(reason='action_failed', metrics=dict(model_calls=3))) as run:
            with self.assertRaisesRegex(RuntimeError, 'Worker failed'):
                paired_study.execute(Path(tmp), case, paired_study.ARMS, [])
            self.assertEqual(run.call_count, 1)
            self.assertEqual(run.call_args.args[1]['request_timeout'], 300)

    def test_peak_is_per_completed_call(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            db = sqlite3.connect(root / 'state.db')
            db.execute('CREATE TABLE model_calls(status, response)')
            for status, value in [('completed', 42), ('completed', 70), ('unknown', 900)]:
                db.execute('INSERT INTO model_calls VALUES(?,?)',
                           (status, json.dumps(dict(usage=dict(completion_tokens=value)))))
            db.commit()
            db.close()
            self.assertEqual(peak_completion(root), 70)

    def test_snapshot_must_match_both_worker_specs(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'claux').write_bytes(b'worker')
            plan = dict(pairs=[dict(case='pair')])
            for arm in paired_study.ARMS:
                folder = root / 'pair' / arm
                folder.mkdir(parents=True)
                spec = dict(worker=dict(claux_sha256=digest(b'worker')))
                (folder / 'spec.json').write_text(json.dumps(spec))
            self.assertEqual(claux_digest(root, plan), digest(b'worker'))
            spec['worker']['claux_sha256'] = digest(b'other')
            (root / 'pair/memory/spec.json').write_text(json.dumps(spec))
            with self.assertRaises(RuntimeError):
                claux_digest(root, plan)

    def test_refuse_different_models(self):
        data = [dict(plan=dict(max_output_tokens=limit, model=model))
                for limit, model in [(1, 'a'), (2, 'b')]]
        with patch('compare_limits.analyze', side_effect=data), self.assertRaises(RuntimeError):
            compare(None, None)
