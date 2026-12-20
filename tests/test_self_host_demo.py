import io
import json
import unittest
from unittest.mock import patch

from self_host_demo import confirm, endpoint_for, repair_prompt


class LiveApprovalTests(unittest.TestCase):
    def test_repair_uses_base_length_and_preserves_rejection(self):
        prompt = repair_prompt("first\nsecond\n", "bad diff", "line_count_mismatch")
        self.assertIn("@@ -2,0 +3,5 @@", prompt)
        self.assertIn("line_count_mismatch", prompt)
        self.assertTrue(prompt.endswith("bad diff"))

    def test_approval_requires_exact_hash(self):
        row = {'action_hash': 'a' * 64, 'args': {'prompt': '\033[2J\nforged prompt'}}
        for reply, approved in [('a' * 64 + '\n', True), ('', False), ('yes\n', False),
                                ('a' * 63 + '\n', False), ('b' * 64 + '\n', False)]:
            with self.subTest(reply=reply), patch('sys.stdin', io.StringIO(reply)), \
                    patch('sys.stderr', io.StringIO()) as output:
                self.assertEqual(confirm(row, {'model': 'local'}), approved)
                self.assertNotIn('\033', output.getvalue())
                shown, _ = json.JSONDecoder().raw_decode(output.getvalue())
                self.assertEqual(shown['action'], row)

    def test_live_provider_does_not_fall_back_to_scripted(self):
        with patch.dict('os.environ', {}, clear=True), self.assertRaises(KeyError):
            with endpoint_for(True, '', []):
                self.fail('missing live endpoint must stop the run')

    def test_scripted_provider_ignores_external_endpoint(self):
        with patch.dict('os.environ', {'OLLO_EVAL_ENDPOINT': 'https://example.invalid'}):
            with endpoint_for(False, '', []) as endpoint:
                self.assertTrue(endpoint.startswith('http://127.0.0.1:'))


if __name__ == '__main__':
    unittest.main()
