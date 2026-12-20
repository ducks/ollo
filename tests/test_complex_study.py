import itertools
import json
import unittest

from complex_study import ARMS, WIDTHS, archive, prepare, strategy, summarize
from repair_lab import Trial, candidates, forward, generate


class ComplexStudy(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.records = [dict(case=c['id'], before=c['base'], after=c['target'], observations=c['visible'])
                       for c in generate() if c['id'] in ('w1-e2-001', 'w2-e2-001', 'w3-e2-001')]
        cls.groups, cls.memory, cls.plan = prepare(cls.records)

    def test_frozen_examples(self):
        self.assertEqual(archive(None), self.records)

    def test_three_edits(self):
        groups, memory, plan = prepare(self.records, 3)
        self.assertEqual(plan['seed'], 412)
        self.assertEqual(memory['examples'], self.memory['examples'])
        self.assertIn('third edit', memory['strategy'])
        self.assertEqual([(c['width'], order) for c, order in groups],
                         [(c['width'], order) for c, order in self.groups])
        for case, _ in groups:
            self.assertEqual(case['split'], 'evaluation')
            trial = Trial(case)
            self.assertIn('at most 3 entries', trial.TASK['goal'])
            changed = [i for i, (a, b) in enumerate(zip(case['base'], case['target'])) if a != b]
            self.assertEqual(len(changed), 3)
            self.assertTrue(trial.evaluate(case['target'])['passed'])
            for i in changed:
                partial = case['target'].copy()
                partial[i] = case['base'][i]
                self.assertFalse(trial.evaluate(partial)['passed'])

    def test_summary_counts_untested_runs(self):
        rows = [dict(arm='fresh', solved=True, tested=True, tokens=1300, calls=3),
                dict(arm='fresh', solved=False, tested=False, tokens=None, calls=2)]
        self.assertEqual(summarize(rows)['fresh'],
                         dict(attempts=2, solved=1, tested=1, calls=5, reported_tokens=1300, missing_usage=1))

    def test_counterbalance(self):
        self.assertEqual({order for _, order in self.groups}, set(itertools.permutations(ARMS)))
        for width in WIDTHS:
            orders = [order for c, order in self.groups if c['width'] == width]
            self.assertEqual(len(orders), 2)
            self.assertEqual(orders[0], orders[1][::-1])

    def test_unique_and_disjoint(self):
        for case, _ in self.groups:
            self.assertEqual(case['split'], 'evaluation')
            self.assertEqual(len(case['base']), case['width'] * 4 + 1)
            fits = [w for w in candidates(case['base'], case['edits'])
                    if all(forward(w,x,y) == desired for x,y,_,desired in case['visible'])]
            self.assertEqual(fits, [case['target']])
            self.assertTrue(Trial(case).evaluate(fits[0])['passed'])
            self.assertFalse(Trial(case).evaluate(case['base'])['passed'])

    def test_prompt_boundaries(self):
        self.assertIn('3 of 3', self.memory['strategy'])
        self.assertNotIn(str(self.records[0]['after']), self.memory['strategy'])
        self.assertLess(len(self.memory['strategy']), len(json.dumps(self.records)))
        for case, _ in self.groups:
            trials = [Trial(case, self.memory[arm]) for arm in ARMS]
            self.assertEqual(len({t.SOURCE for t in trials}), 1)
            self.assertEqual(len({t.contract() for t in trials}), 1)
            goals = [t.TASK['goal'] for t in trials]
            self.assertEqual(len(set(goals)), 3)
            for goal in goals:
                self.assertNotIn(str(case['target']), goal)
            for record in self.records:
                self.assertNotIn(record['case'], goals[0])
                self.assertIn(record['case'], goals[1])
                self.assertNotIn(record['case'], goals[2])

    def test_advice_depends_on_diagnostics(self):
        additive = dict(before=[1,1,0,1,1], after=[2,1,0,1,2], observations=[[1,1,3,5]])
        self.assertIn('0 of 1', strategy([additive]))
        self.assertIn('distinct blocks', strategy([additive]))
