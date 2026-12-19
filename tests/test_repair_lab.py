from collections import Counter
import unittest

from repair_lab import GRID, Trial, candidates, forward, generate, practice_record


class LabTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.cases = list(generate())

    def test_balanced_splits_and_disjoint_functions(self):
        groups = Counter((c['split'], c['width'], c['edits']) for c in self.cases)
        self.assertEqual(len(groups), 12)
        self.assertEqual(set(groups.values()), {20})
        functions = {tuple(forward(case[k], *xy) for xy in GRID)
                     for case in self.cases for k in ('base', 'target')}
        self.assertEqual(len(functions), 480)

    def test_reproducible_unique_repairs(self):
        self.assertEqual(self.cases, list(generate()))
        for case in self.cases:
            experiment = Trial(case)
            self.assertFalse(experiment.evaluate(case['base'])['passed'])
            self.assertTrue(experiment.evaluate(case['target'])['passed'])
            self.assertEqual(len(experiment.groups[1]), 277)
            self.assertFalse(set(experiment.groups[0]).intersection(experiment.groups[1]))
            fits = [w for w in candidates(case['base'], case['edits'])
                    if all(forward(w,x,y) == z for x,y,_,z in case['visible'])]
            self.assertEqual(fits, [case['target']])

    def test_memory_boundary(self):
        practice, evaluation = self.cases[:2]
        report = dict(verified=True, objective_completed=True,
                      wsp=Trial(practice).evaluate(practice['target']))
        memory = practice_record(practice, report)
        self.assertEqual(set(memory), {'case','before','after','observations'})
        with self.assertRaises(RuntimeError):
            practice_record(evaluation, report)
        with self.assertRaises(RuntimeError):
            practice_record(practice, dict(report, verified=False))
        fresh = Trial(evaluation)
        prior = Trial(evaluation, [memory])
        self.assertEqual(fresh.SOURCE, prior.SOURCE)
        self.assertEqual(fresh.contract(), prior.contract())
        self.assertNotIn(practice['id'], fresh.TASK['goal'])
        self.assertIn(practice['id'], prior.TASK['goal'])
        self.assertNotIn(str(evaluation['target']), prior.TASK['goal'])

    def test_edit_limits(self):
        c = self.cases[0]
        t = Trial(c)
        self.assertEqual(t.parse('    '+str(c['target'])), c['target'])
        for line in [t.SOURCE.splitlines()[1], '    [0,0,0,0,0]', '    [4]', '    [x]', '    [0];']:
            with self.assertRaises(RuntimeError):
                t.parse(line)
