"""Tests of the independent verifier, without a model or network."""
import difflib
from pathlib import Path
import tempfile
import unittest

from self_patch_smoke import verify_patch
from self_code_fixture import EXPECTED, TARGET, fixture_patch, verify_code_patch


class VerifyPatchTests(unittest.TestCase):
    def test_accepts_only_the_expected_effect(self):
        original = b'[package]\nname = "ollo"\n'
        def diff(after, path='Cargo.toml'):
            return ''.join(difflib.unified_diff(original.decode().splitlines(keepends=True), after.decode().splitlines(keepends=True), fromfile='a/' + path, tofile='b/' + path))
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            patch = root / 'proposal.patch'
            patch.write_text(diff(b'# Reviewed by Ollo.\n' + original))
            verify_patch(original, patch, root / 'valid')
            patch.write_text('not a diff')
            with self.assertRaises(RuntimeError):
                verify_patch(original, patch, root / 'invalid')
            patch.write_text(diff(b'# Different comment\n' + original))
            with self.assertRaises(RuntimeError):
                verify_patch(original, patch, root / 'wrong-effect')
            patch.write_text(diff(b'# Reviewed by Ollo.\n' + original, 'other.toml'))
            with self.assertRaises(RuntimeError):
                verify_patch(original, patch, root / 'wrong-target')

    def test_rust_test_patch_must_match_exact_approved_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            patch = root / 'proposal.patch'
            patch.write_text(fixture_patch())
            verify_code_patch(patch, root / 'valid-code')
            self.assertEqual((root / 'valid-code' / TARGET).read_bytes(), EXPECTED)
            patch.write_text(fixture_patch().replace('assert!(parse_response', 'assert!(!parse_response'))
            with self.assertRaises(RuntimeError):
                verify_code_patch(patch, root / 'wrong-code')
            patch.write_text(fixture_patch().replace('b/' + TARGET, 'b/tests/other.rs'))
            with self.assertRaises(RuntimeError):
                verify_code_patch(patch, root / 'wrong-code-target')


if __name__ == '__main__':
    unittest.main()
