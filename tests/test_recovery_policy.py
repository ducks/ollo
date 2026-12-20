import copy
import json
import os
from pathlib import Path
import unittest

from coordination_eval import RECOVERY, SOURCE, check_setup, client, digest, run
from recovery_policy import STEPS, check_action, repair_digest


class ApprovalPolicy(unittest.TestCase):
    def test_restricts_expression_without_prescribing_answer(self):
        original = 'fn f(x: i32) -> i32 {\n    x / 2\n}\n'
        for expression in ['x / 2 + x % 2', '(x >> 1) + (x & 1)']:
            self.assertEqual(repair_digest(original, '+    ' + expression, 'x / 2'),
                             digest(original.replace('x / 2', expression).encode()))
        for patch in ['+    panic!()', '+    x\n+    x', '+    include!("file")', '']:
            with self.assertRaises(RuntimeError):
                repair_digest(original, patch, 'x / 2')

    def test_rejects_other_tools_and_extra_steps(self):
        for tool in ['git.merge', 'git.push', 'grant', 'shell']:
            with self.assertRaises(RuntimeError):
                check_action(dict(tool=tool, status='approval_pending'), [], {}, RECOVERY, None)
        with self.assertRaises(RuntimeError):
            check_action({}, [{}] * len(STEPS), {}, RECOVERY, None)

    def test_rejects_resume_and_over_budget_before_setup(self):
        for resume, budget in [(True, '8'), (False, '9')]:
            from unittest.mock import patch
            with patch.dict(os.environ, {'OLLO_EVAL_MODEL': 'fixture', 'OLLO_EVAL_MAX_CALLS': budget,
                                         'OLLO_EVAL_CREDENTIAL_ENV': ''}):
                with self.assertRaisesRegex(RuntimeError, 'fresh seeded'):
                    run(None, RECOVERY, '', True, resume=resume, seeded=True, unattended=True)

    @unittest.skipUnless(os.getenv('OLLO_RECOVERY_REPLAY'), 'requires a successful recovery journal')
    def test_journal_replay_and_tampering(self):
        root = Path(os.environ['OLLO_RECOVERY_REPLAY']).resolve()
        spec = json.loads((root / 'spec.json').read_text())
        agent = json.loads((root / 'report.json').read_text())['agent']
        cli, _ = client(SOURCE / 'target/debug/ollo', root)
        actions = cli('actions', agent)
        patch = cli('observe', 'worker-review', agent, actions[4]['id'])['proposal']['content']
        self.assertEqual(len(actions), len(STEPS))

        def replay(i, args):
            row = dict(actions[i], args=args, status='approval_pending', outcome=None)
            if i < 4:
                check_setup(row, spec, i)
            check_action(row, actions[:i], spec, RECOVERY, patch)

        for i, action in enumerate(actions):
            replay(i, action['args'])
        for i, key, value in [
            (0, 'path', '../outside'), (1, 'allow_workspace_read', True),
            (2, 'check.result_sha256', 'different'), (3, 'spec.test', 'other'),
            (4, 'max_model_calls', 20), (4, 'gate_path', '/other'),
            (5, 'checkout', spec['repo']), (5, 'check.result_sha256', 'unrelated'),
            (6, 'spec.files.Cargo.toml', 'different'), (6, 'apply_hash', 'other'),
            (7, 'branch', 'main'), (7, 'repo', '/other'), (7, 'report.tests_passed', 5),
            (7, 'verification_hash', 'other'), (7, 'report.result_sha256', 'other'),
        ]:
            with self.subTest(step=i, field=key):
                args = copy.deepcopy(actions[i]['args'])
                parts = key.split('.', 2)
                parent = args
                for field in parts[:-1]:
                    parent = parent[field]
                parent[parts[-1]] = value
                with self.assertRaises(RuntimeError):
                    replay(i, args)
