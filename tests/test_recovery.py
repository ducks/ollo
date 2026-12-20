import unittest

from coordination_eval import RECOVERY, recovery_evidence


class RecoveryEvidence(unittest.TestCase):
    def setUp(self):
        self.report = dict(objective_completed=True, metrics=dict(interventions=0),
                           promotion=dict(verification_action_id='verified', result_sha256='fixed'))
        self.actions = [dict(id=name, args=dict(checkout=name)) for name in ('first', 'second')]
        self.first = dict(status='failed', exit_code=101, failed_example_indices=[5],
                          apply_action_id='first',
                          result_sha256='b0f5ba7c12b664bbc6dc652ba6eb6dc6f8dd98b2da4727dbded3461cee113b83')
        self.second = dict(status='passed', exit_code=0, tests_passed=6, result_sha256='fixed',
                           action_id='repair', apply_action_id='second', verification_action_id='verified')
        self.events = [
            dict(kind='worker_patch_tested', data=self.first),
            dict(kind='coordination_proposed', data=dict(decision='request_repair', action_id='repair')),
            dict(kind='worker_patch_tested', data=self.second),
        ]

    def passed(self):
        return recovery_evidence(RECOVERY, self.report, self.actions, self.events)['passed']

    def test_requires_failure_before_repair(self):
        self.assertTrue(self.passed())
        self.events[0], self.events[1] = self.events[1], self.events[0]
        self.assertFalse(self.passed())
        self.events = self.events[-1:]
        self.assertFalse(self.passed())

    def test_rejects_unrelated_evidence(self):
        for record, key, value in [
            (self.first, 'result_sha256', 'other'),
            (self.first, 'failed_example_indices', [0]),
            (self.second, 'action_id', 'different-worker'),
            (self.second, 'apply_action_id', 'missing'),
            (self.second, 'tests_passed', 5),
            (self.actions[1]['args'], 'checkout', 'first'),
            (self.report['promotion'], 'verification_action_id', 'unverified'),
            (self.report['promotion'], 'result_sha256', 'other'),
            (self.report['metrics'], 'interventions', 1),
        ]:
            with self.subTest(key=key):
                original = record[key]
                record[key] = value
                self.assertFalse(self.passed())
                record[key] = original
