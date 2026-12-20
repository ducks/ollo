"""Offline checks. The search below is never imported by the live harness."""
import itertools
import json
import sqlite3
import tempfile
from pathlib import Path
import unittest

import weight_repair as trial
import wsp
from self_host_demo import digest


def candidates():
    yield trial.BASE
    for count in (1, 2):
        for indices in itertools.combinations(range(len(trial.BASE)), count):
            choices = [[v for v in range(-9, 10) if v != trial.BASE[i]] for i in indices]
            for values in itertools.product(*choices):
                weights = trial.BASE.copy()
                for i, value in zip(indices, values):
                    weights[i] = value
                yield weights


class WeightRepair(unittest.TestCase):
    def test_visible_examples_identify_one_repair(self):
        rows = trial.observations()
        fits = []
        count = 0
        for weights in candidates():
            count += 1
            if all(trial.predict(weights, x, y) == desired for x, y, _, desired in rows):
                fits.append(weights)
        self.assertEqual(count, 11827)
        self.assertEqual(len(fits), 1)
        score = trial.evaluate(fits[0])
        self.assertTrue(score['passed'])
        self.assertEqual(score['held_out']['regressions'], 0)
        self.assertEqual(len(score['changed_indices']), 2)

    def test_hidden_inputs_are_disjoint_and_baseline_fails(self):
        held = trial.held_out()
        self.assertFalse(set(held).intersection(trial.OBSERVED))
        self.assertEqual(len(set(held)), 4213)
        score = trial.evaluate(trial.BASE)
        self.assertFalse(score['passed'])
        self.assertEqual(score['held_out']['before'], 1022)
        self.assertEqual(score['observed']['before'], 2)
        self.assertNotIn('32, 32', trial.TASK['goal'])

    def test_partial_improvement_is_rejected(self):
        partial = trial.evaluate([1, -1, -1, -1, -1, 1, 2, -2, 1])
        self.assertEqual(partial['observed']['after'], 4)
        self.assertEqual(partial['held_out']['after'], 2076)
        self.assertFalse(partial['passed'])
        self.assertEqual(trial.score([0] * 9, trial.OBSERVED)['regressions'], 2)

    def test_feedback_recomputes_only_visible_predictions(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            source = root / 'candidate-1/src/lib.rs'
            source.parent.mkdir(parents=True)
            source.write_text(trial.SOURCE.replace('-2', '-4'))
            (root / 'report.json').write_text(json.dumps(dict(task='weight_repair', agent='a',
                                                              objective_completed=False, hidden='private')))
            db = sqlite3.connect(root / 'state.db')
            db.execute('create table actions(agent_id,tool,status,outcome)')
            result = dict(source='runtime', status='failed', result_sha256=digest(source.read_bytes()),
                          failed_example_indices=[0, 1])
            db.execute("insert into actions values('a','worker.patch_verify','failed_known',?)",
                       (json.dumps(result),))
            db.commit()
            db.close()
            feedback = trial.failed_attempt(root)
            self.assertEqual(set(feedback), {'weights', 'predictions'})
            self.assertEqual(feedback['predictions'],
                             [trial.predict(feedback['weights'], *xy) for xy in trial.OBSERVED])
            source.write_text(trial.SOURCE)
            with self.assertRaises(RuntimeError):
                trial.failed_attempt(root)

    def test_strict_numeric_policy(self):
        self.assertEqual(trial.parse(trial.SOURCE.splitlines()[1]), trial.BASE)
        for line in ['    [0,0,0,0,0,0,0,0,0]', '    [1,-1,-2,-1,-1,1,2,-3,10]',
                     '    [1,-1,-2,-1,-1,1,2,-3,x]', '    [1,-1,-2,-1,-1,1,2,-3,1]; panic!()']:
            with self.assertRaises(RuntimeError):
                trial.parse(line)

    def test_apply_is_bound_to_the_actual_array(self):
        history = [dict(id='r', tool=wsp.STEPS[0], status='succeeded'),
                   dict(id='w', action_hash='hash', tool=wsp.STEPS[1], status='succeeded')]
        check = dict(target='src/lib.rs', source='runtime', status='passed', base_action_id='r',
                     action_id='w', action_hash='hash', base_sha256=digest(trial.SOURCE.encode()),
                     result_sha256=digest(trial.SOURCE.replace('-2', '-4').encode()))
        row = dict(status='approval_pending', tool=wsp.STEPS[2], args=dict(checkout='copy', check=check))
        spec = dict(checkouts=['copy'])
        patch = '+' + trial.SOURCE.splitlines()[1].replace('-2', '-4')
        wsp.check_action(row, history, spec, patch, experiment=trial)
        with self.assertRaises(RuntimeError):
            wsp.check_action(row, history, spec, patch.replace('-4', '-5'), experiment=trial)
