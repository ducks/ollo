import json
import unittest

import wsp
from self_host_demo import digest


class WeightProgram(unittest.TestCase):
    def test_baseline_and_transfer(self):
        zero = wsp.evaluate(wsp.parse(wsp.SOURCE.splitlines()[1]))
        self.assertFalse(zero['passed'])
        self.assertEqual(zero['correct'], zero['zero_baseline'])
        good = wsp.parse('    [1, -hi, -1, lo, 1, 1, 0]')
        self.assertEqual(wsp.instantiate(good, -3, 7), [1, -7, -1, -3, 1, 1, 0])
        self.assertTrue(wsp.evaluate(good)['passed'])
        self.assertFalse(wsp.evaluate(good, freeze_at=(1, 604800))['passed'])
        self.assertFalse(wsp.evaluate(wsp.parse('    [1, -hi, -1, lo, 1, 1, 1]'))['passed'])

    def test_rejects_input_access_and_executable_code(self):
        for item in ('x', 'lo + 1', 'include!("tests")', '0]; panic!(); [0', '100', '1,2'):
            with self.subTest(item=item), self.assertRaises(RuntimeError):
                wsp.parse('    [1, 2, 3, 4, 5, 6, ' + item + ']')
        with self.assertRaises(RuntimeError):
            wsp.added_line('+    [1,2,3,4,5,6,7]\n+fn extra() {}')

    def test_only_the_reconstructed_source_can_be_applied(self):
        patch = '+    [-1, lo, 1, -hi, 1, 1, 0]'
        source = wsp.SOURCE.replace(wsp.SOURCE.splitlines()[1], patch[1:])
        history = [dict(id='r', tool=wsp.STEPS[0], status='succeeded'),
                   dict(id='w', action_hash='hash', tool=wsp.STEPS[1], status='succeeded')]
        check = dict(target='src/lib.rs', source='runtime', status='passed', base_action_id='r',
                     action_id='w', action_hash='hash', base_sha256=digest(wsp.SOURCE.encode()),
                     result_sha256=digest(source.encode()))
        row = dict(status='approval_pending', tool=wsp.STEPS[2], args=dict(checkout='copy', check=check))
        spec = dict(checkouts=['copy'])
        wsp.check_action(row, history, spec, patch)
        check['result_sha256'] = digest((source + '// extra').encode())
        with self.assertRaises(RuntimeError):
            wsp.check_action(row, history, spec, patch)

    def test_worker_cannot_read_or_change_its_budget(self):
        history = [dict(tool=wsp.STEPS[0], status='succeeded', outcome=json.dumps(dict(content=wsp.SOURCE)))]
        spec = dict(worker=dict(prompt='placeholder', max_model_calls=2))
        row = dict(status='approval_pending', tool=wsp.STEPS[1], args=dict(prompt='edit', max_model_calls=2))
        wsp.check_action(row, history, spec, None)
        for change in [dict(max_model_calls=3), dict(allow_workspace_read=True)]:
            with self.assertRaises(RuntimeError):
                wsp.check_action(dict(row, args=dict(row['args'], **change)), history, spec, None)
