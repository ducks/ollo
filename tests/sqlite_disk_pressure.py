"""Opt-in SQLite WAL disk-pressure test in a tiny disposable tmpfs.

Requires Linux, Bubblewrap, and OLLO_BIN. It fills only a private 1 MiB tmpfs,
checks that a database operation fails, then frees space and verifies the
existing agent is intact. It does not alter host filesystem capacity.
"""
import json
import errno
import os
from pathlib import Path
import sqlite3
import subprocess
import sys


def inside():
    root = Path('/limited')
    workspace = root / 'workspace'
    workspace.mkdir()
    second_workspace = root / 'second-workspace'
    second_workspace.mkdir()
    db = root / 'state.db'
    def command(*args):
        return subprocess.run(['/ollo', '--db', str(db), *args], text=True, capture_output=True, timeout=20)
    created = command('create', '--workspace', str(workspace), '--objective', 'disk pressure fixture')
    if created.returncode:
        raise RuntimeError('fixture initialization failed: ' + created.stderr)
    agent = json.loads(created.stdout)['id']
    filler = root / 'filler'
    size = 0
    with filler.open('wb', buffering=0) as stream:
        try:
            while True:
                written = stream.write(b'x' * 4096)
                if not written:
                    raise RuntimeError('fixture write made no progress')
                size += written
        except OSError as error:
            if error.errno != errno.ENOSPC:
                raise
        if size < 32768:
            raise RuntimeError('fixture filesystem too small')
        stream.truncate(size - 8192)
    failed = command('create', '--workspace', str(second_workspace), '--objective', 'second fixture')
    if failed.returncode == 0:
        raise RuntimeError('disk-pressure operation unexpectedly succeeded')
    if 'OS error 28' not in failed.stderr or 'WAL shared-memory file' not in failed.stderr:
        raise RuntimeError('expected a useful shared-memory no-space diagnostic: ' + failed.stderr)
    separate = subprocess.run(['/ollo', '--db', '/state/state.db', 'create', '--workspace', str(second_workspace), '--objective', 'separate state'], text=True, capture_output=True, timeout=20)
    if separate.returncode or not json.loads(separate.stdout).get('id'):
        raise RuntimeError('agent creation with separate state storage failed: ' + separate.stderr)
    filler.unlink()
    recovered = command('inspect', agent)
    if recovered.returncode or json.loads(recovered.stdout)['objective'] != 'disk pressure fixture':
        raise RuntimeError('agent was not recoverable after disk space was restored')
    agents = command('list')
    if agents.returncode or len(json.loads(agents.stdout)) != 1:
        raise RuntimeError('failed creation left an unexpected agent record')
    second = command('create', '--workspace', str(second_workspace), '--objective', 'second fixture')
    if second.returncode or len(json.loads(command('list').stdout)) != 2:
        raise RuntimeError('agent creation did not recover after disk space was restored')
    with sqlite3.connect(db) as connection:
        if connection.execute('PRAGMA integrity_check').fetchone() != ('ok',):
            raise RuntimeError('SQLite integrity check failed')
    print(json.dumps({'status':'passed', 'error':failed.stderr.strip(), 'separate_state_succeeded':True, 'agent_preserved':True, 'retry_succeeded':True, 'integrity_check':'ok'}))


def main():
    if len(sys.argv) == 2 and sys.argv[1] == '--inside':
        inside()
        return
    if sys.platform != 'linux':
        raise SystemExit('SKIP: requires Linux and Bubblewrap')
    binary = str(Path(os.environ.get('OLLO_BIN', 'target/debug/ollo')).resolve(strict=True))
    command = ['/usr/bin/bwrap', '--unshare-all', '--die-with-parent', '--new-session', '--cap-drop', 'ALL', '--clearenv', '--setenv', 'PATH', '/usr/bin', '--ro-bind', '/usr', '/usr', '--symlink', 'usr/lib', '/lib', '--symlink', 'usr/lib', '/lib64', '--symlink', 'usr/bin', '/bin', '--proc', '/proc', '--dev', '/dev', '--size', '1048576', '--tmpfs', '/limited', '--size', '1048576', '--tmpfs', '/state', '--ro-bind', binary, '/ollo', '--ro-bind', str(Path(__file__).resolve()), '/probe.py', '--', '/usr/bin/python3', '/probe.py', '--inside']
    result = subprocess.run(command, capture_output=True, text=True, timeout=30)
    if result.returncode:
        raise RuntimeError('disk-pressure probe failed: ' + result.stderr[-4000:])
    print(result.stdout.strip())


if __name__ == '__main__':
    main()
