from collections import Counter
import json
import os
from pathlib import Path
import tempfile
import unittest

from paired_study import schedule, freeze
from repair_lab import generate, Trial
from study_results import analyze, summarize


class PairedStudy(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cases = list(generate())

    def test_balance(self):
        pairs = schedule(self.cases)
        self.assertEqual(len(set(c['id'] for c, _ in pairs)), 12)
        self.assertTrue(all(c['edits'] == 2 and c['split'] == 'evaluation' for c, _ in pairs))
        self.assertEqual(Counter((c['width'], order[0]) for c, order in pairs),
                         {(w, arm): 2 for w in (1,2,3) for arm in ('fresh','memory')})

    def test_only_the_verified_record_is_forwarded(self):
        case = self.cases[0]
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / 'practice').mkdir()
            report = dict(task='lab_' + case['id'], verified=True, objective_completed=True,
                          wsp=Trial(case).evaluate(case['target']))
            (root / 'practice/report.json').write_text(json.dumps(report))
            memory = [dict(case=case['id'], before=case['base'], after=case['target'],
                           observations=case['visible'])]
            (root / 'memory.json').write_text(json.dumps(memory))
            self.assertEqual(freeze(self.cases, root), memory)
            memory[0]['additional'] = 'untrusted'
            (root / 'memory.json').write_text(json.dumps(memory))
            with self.assertRaises(RuntimeError):
                freeze(self.cases, root)

    def test_unknowns_stay_in_denominator(self):
        win = dict(solved=True, tested=True, calls=3, tokens=100, reason='review_branch_created')
        failed = dict(solved=False, tested=True, calls=3, tokens=150, reason='no_safe_action')
        unknown = dict(solved=False, tested=False, calls=2, tokens=None, reason='model_outcome_unknown')
        s = summarize([dict(fresh=win, memory=win), dict(fresh=failed, memory=win),
                       dict(fresh=win, memory=unknown), dict(fresh=unknown, memory=failed)])
        self.assertEqual(s['n'], 4)
        self.assertEqual(s['paired'], dict(fresh=1, memory=1, both=1, neither=1))
        self.assertEqual(s['arms']['memory']['missing_usage'], 1)
        self.assertEqual(s['matched_tokens'], dict(n=1, fresh=100, memory=100))

    @unittest.skipUnless(os.environ.get('OLLO_PAIRED_REPLAY'), 'requires a complete local study')
    def test_replay(self):
        root = Path(os.environ['OLLO_PAIRED_REPLAY'])
        self.assertEqual(analyze(root), json.loads((root / 'analysis.json').read_text()))
