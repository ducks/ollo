"""Opt-in Linux x86-64 crash test; traces a real workspace write, no test hooks.

Requires ptrace of a child process (some container policies prohibit it).
"""
import ctypes
import errno
import json
import os
from pathlib import Path
import platform
import signal
import subprocess
import tempfile
import time

if platform.system() != 'Linux' or platform.machine() != 'x86_64':
    raise SystemExit('SKIP: requires Linux x86-64')

libc = ctypes.CDLL(None, use_errno=True)
libc.ptrace.restype = ctypes.c_long
PTRACE_TRACEME, PTRACE_SYSCALL, PTRACE_SETOPTIONS, PTRACE_GETREGS = 0, 24, 0x4200, 12
PTRACE_O_TRACESYSGOOD = 1

class Registers(ctypes.Structure):
    _fields_ = [(name, ctypes.c_ulonglong) for name in (
        'r15 r14 r13 r12 rbp rbx r11 r10 r9 r8 rax rcx rdx rsi rdi '
        'orig_rax rip cs eflags rsp ss fs_base gs_base ds es fs gs').split()]

def trace(request, pid, address=0, data=0):
    result = libc.ptrace(request, pid, ctypes.c_void_p(address), ctypes.c_void_p(data))
    if result == -1:
        errno = ctypes.get_errno()
        raise OSError(errno, os.strerror(errno))
    return result

def run_crash(after_link):
    binary = str(Path(os.environ.get('OLLO_BIN', 'target/debug/ollo')).resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix='ollo-real-write-crash-') as tmp:
        root = Path(tmp)
        workspace = root / 'workspace'
        workspace.mkdir()
        db = root / 'state.db'
        def cli(*args):
            result = subprocess.run([binary, '--db', str(db), *args], capture_output=True, text=True, timeout=15, check=True)
            return json.loads(result.stdout)
        agent = cli('create', '--workspace', str(workspace), '--objective', 'Create the approved fixture report.')['id']
        cli('grant', agent, '--tool', 'workspace.write_new')
        action = cli('workspace-write-new-request', agent, '--path', 'report.txt', '--content', 'durable report\n')['action_id']
        pending = cli('actions', agent)[0]
        cli('approve', agent, action, '--action-hash', pending['action_hash'], '--expires-at', '4102444800')
        pid = os.fork()
        if pid == 0:
            try:
                trace(PTRACE_TRACEME, 0)
                os.kill(os.getpid(), signal.SIGSTOP)
                os.execv(binary, [binary, '--db', str(db), 'serve', '--agent', agent, '--idle-timeout-seconds', '1'])
            finally:
                os._exit(127)
        reaped = False
        def timeout(_signum, _frame):
            raise TimeoutError('timed out waiting for the destination link')
        old_handler = signal.signal(signal.SIGALRM, timeout)
        signal.alarm(30)
        try:
            _, status = os.waitpid(pid, 0)
            if not os.WIFSTOPPED(status):
                reaped = True
                raise RuntimeError('child did not enter tracing stop; ptrace may be prohibited')
            trace(PTRACE_SETOPTIONS, pid, 0, PTRACE_O_TRACESYSGOOD)
            trace(PTRACE_SYSCALL, pid)
            while True:
                _, status = os.waitpid(pid, 0)
                if os.WIFEXITED(status) or os.WIFSIGNALED(status):
                    reaped = True
                    raise RuntimeError('service exited before the destination link')
                sig = os.WSTOPSIG(status)
                if sig == signal.SIGTRAP | 0x80:
                    regs = Registers()
                    trace(PTRACE_GETREGS, pid, 0, ctypes.addressof(regs))
                    if regs.orig_rax in (86, 265):
                        # At syscall entry rax is -ENOSYS. A successful exit is zero.
                        if after_link and regs.rax == 0 and (workspace / 'report.txt').exists():
                            break
                        if not after_link and regs.rax == ctypes.c_ulonglong(-errno.ENOSYS).value and (workspace / f'.ollo-write-{action}').exists():
                            break
                trace(PTRACE_SYSCALL, pid, 0, 0 if sig in (signal.SIGTRAP, signal.SIGSTOP, signal.SIGTRAP | 0x80) else sig)
            assert (workspace / f'.ollo-write-{action}').read_text() == 'durable report\n'
            assert (workspace / 'report.txt').exists() == after_link
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
            reaped = True
        finally:
            signal.alarm(0)
            signal.signal(signal.SIGALRM, old_handler)
            if not reaped:
                os.kill(pid, signal.SIGKILL)
                os.waitpid(pid, 0)
        service = subprocess.Popen([binary, '--db', str(db), 'serve', '--agent', agent, '--idle-timeout-seconds', '30'], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        try:
            deadline = time.monotonic() + 10
            while cli('observe', 'inspect', agent)['state'] != 'needs_reconciliation':
                assert service.poll() is None and time.monotonic() < deadline
                time.sleep(0.05)
            observation = cli('observe', 'workspace-write', agent, action)
            assert cli('observe', 'actions', agent)[0]['status'] == 'outcome_unknown'
            assert observation['staging']['matches_requested_content'], observation
            if after_link:
                assert observation['same_file'], observation
                assert observation['destination']['matches_requested_content'], observation
                assert observation['destination']['links'] == 2, observation
                assert (workspace / 'report.txt').read_text() == 'durable report\n'
                resolution, evidence, expected_status = 'applied', 'Verified report.txt content on disk.', 'succeeded'
            else:
                assert not observation['same_file'], observation
                assert not observation['destination']['exists'], observation
                assert observation['staging']['links'] == 1, observation
                resolution, evidence, expected_status = 'not_applied', 'Verified destination absent in quiescent workspace.', 'not_applied'
            cli('approval', 'pause', agent)
            cli('approval', 'reconcile-workspace-write', agent, action, '--resolution', resolution, '--evidence', evidence)
            assert cli('observe', 'actions', agent)[0]['status'] == expected_status
            assert cli('observe', 'inspect', agent)['dispatch_paused']
            assert cli('observe', 'inspect', agent)['state'] == 'ready'
            assert sum(event['kind'] == 'action_reconciled' for event in cli('observe', 'logs', agent)) == 1
        finally:
            if service.poll() is None:
                service.kill()
            service.communicate(timeout=10)
        assert cli('inspect', agent)['dispatch_paused']
        assert cli('actions', agent)[0]['status'] == expected_status
        cli('approval', 'resume', agent)
        result = cli('serve', '--agent', agent, '--idle-timeout-seconds', '1')
        assert result['agents'][0]['reason'] == 'provider_unconfigured', result
        assert sum(event['kind'] == 'action_started' for event in cli('logs', agent)) == 1
        assert (workspace / 'report.txt').exists() == after_link
        if not after_link:
            # A new proposal and approval can perform the confirmed-unapplied work.
            retry = cli('workspace-write-new-request', agent, '--path', 'report.txt', '--content', 'durable report\n')['action_id']
            retry_record = next(item for item in cli('actions', agent) if item['id'] == retry)
            cli('approve', agent, retry, '--action-hash', retry_record['action_hash'], '--expires-at', '4102444800')
            cli('workspace-write-new-execute', agent, retry)
            assert (workspace / 'report.txt').read_text() == 'durable report\n'
            assert sum(event['kind'] == 'action_started' for event in cli('logs', agent)) == 2
        print(f'PASS: killed real service {"after" if after_link else "before"} workspace link; recovery blocked replay until reconciliation.')

if __name__ == '__main__':
    run_crash(after_link=False)
    run_crash(after_link=True)
