import unittest
from pathlib import Path

from isolated_self_verify import with_fresh_build


class FreshBuildTests(unittest.TestCase):
    def test_replaces_only_the_build_mount(self):
        command = ['bwrap', '--ro-bind', '/code', '/work', '--bind', '/original', '/build', '--', 'cargo']
        updated = with_fresh_build(command, Path('/original'), Path('/mutant'))
        self.assertEqual(updated, ['bwrap', '--ro-bind', '/code', '/work', '--bind', '/mutant', '/build', '--', 'cargo'])
        self.assertEqual(command[5], '/original')

    def test_rejects_missing_duplicate_or_reused_build_mounts(self):
        mount = ['--bind', '/original', '/build']
        for command, fresh in [([], '/mutant'), (mount * 2, '/mutant'), (mount, '/original'),
                               (['--ro-bind', '/original', '/build'], '/mutant')]:
            with self.subTest(command=command), self.assertRaises(RuntimeError):
                with_fresh_build(command, Path('/original'), Path(fresh))


if __name__ == '__main__':
    unittest.main()
