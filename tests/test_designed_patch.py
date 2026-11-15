import tempfile
import unittest
from pathlib import Path

from self_code_fixture import EXPECTED, fixture_patch, parse_designed_test_patch


class DesignedPatchTests(unittest.TestCase):
    def check_patch(self, data):
        with tempfile.TemporaryDirectory() as tmp:
            patch = Path(tmp) / 'candidate.patch'
            patch.write_bytes(data)
            return parse_designed_test_patch(patch)

    def test_accepts_single_new_file(self):
        self.assertEqual(self.check_patch(fixture_patch().encode()), EXPECTED)

    def test_rejects_invalid_or_extra_content(self):
        good = fixture_patch().encode()
        for bad in (good.replace(b'ollo_self_host.rs', b'../escape.rs'),
                    good.replace(b'@@ -0,0 +1,7 @@', b'@@ -0,0 +1,8 @@'),
                    good + good, good.replace(b'\n', b'\r\n'), b'x' * 8193):
            with self.subTest(bad=bad[:80]), self.assertRaises(RuntimeError):
                self.check_patch(bad)


if __name__ == '__main__':
    unittest.main()
