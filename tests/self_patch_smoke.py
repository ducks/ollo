"""Opt-in live-model patch proposal against a disposable copy of Ollo.

Requires OLLO_EVAL_ENDPOINT and OLLO_EVAL_MODEL. Set OLLO_EVAL_CREDENTIAL_ENV
to the name of an environment variable holding the provider credential.
The only model-written file is a patch; the verifier checks its target and
exact effect before accepting it. No model-written code is executed.
"""
import json
from contextlib import ExitStack
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import tomllib


def verify_patch(original, patch, verify):
    """Check a model-produced patch in a fresh directory; do not execute code."""
    comment = b'# Reviewed by Ollo.\n'
    original_manifest = tomllib.loads(original.decode())
    verify.mkdir()
    (verify / 'Cargo.toml').write_bytes(original)
    parsed = subprocess.run(['git', 'apply', '--numstat', str(patch)], cwd=verify, text=True, capture_output=True)
    if parsed.returncode:
        raise RuntimeError('patch is invalid: ' + parsed.stderr.strip()[:1000])
    paths = [line.split('\t', 2)[-1] for line in parsed.stdout.splitlines()]
    if paths != ['Cargo.toml']:
        raise RuntimeError('patch targets unexpected files')
    subprocess.run(['git', 'apply', '--check', str(patch)], cwd=verify, capture_output=True, check=True)
    subprocess.run(['git', 'apply', str(patch)], cwd=verify, capture_output=True, check=True)
    updated = (verify / 'Cargo.toml').read_bytes()
    if updated != comment + original or tomllib.loads(updated.decode()) != original_manifest:
        raise RuntimeError('patch does not produce the exact expected manifest')


def main():
    binary = str(Path(os.environ.get('OLLO_BIN', 'target/debug/ollo')).resolve(strict=True))
    endpoint = os.environ['OLLO_EVAL_ENDPOINT']
    model = os.environ['OLLO_EVAL_MODEL']
    credential_env = os.environ.get('OLLO_EVAL_CREDENTIAL_ENV')
    source = Path(__file__).resolve().parents[1]
    original = (source / 'Cargo.toml').read_bytes()
    with ExitStack() as stack:
        tmp = stack.enter_context(tempfile.TemporaryDirectory(prefix='ollo-self-patch-'))
        root = Path(tmp)
        work = root / 'workspace'
        work.mkdir()
        (work / 'Cargo.toml').write_bytes(original)
        shutil.copy2(source / 'README.md', work / 'README.md')
        state_parent = os.environ.get('OLLO_EVAL_DB_DIR')
        state_root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='ollo-eval-state-', dir=state_parent))) if state_parent else root
        db = state_root / 'state.db'
        def cli(*args):
            result = subprocess.run([binary, '--db', str(db), *args], text=True, capture_output=True, timeout=20)
            if result.returncode:
                raise RuntimeError(f'ollo failed: {result.stderr[:1000]}')
            return json.loads(result.stdout)
        objective = (
            'List the workspace root, read Cargo.toml, and create proposal-1.patch containing '
            'a valid git unified diff that adds the single line "# Reviewed by Ollo." '
            'as the first line of Cargo.toml, with no other changes. Then finish. '
            'Use workspace_list, workspace_read, and workspace_write_new in that order. '
            'If asked to revise, create proposal-2.patch instead.'
        )
        agent = cli('create', '--workspace', str(work), '--objective', objective)['id']
        for grant in ('workspace.list', 'workspace.read', 'workspace.write_new'):
            cli('grant', agent, '--tool', grant)
        configure = ['configure', agent, '--endpoint', endpoint, '--model', model, '--max-calls', '10', '--timeout-seconds', '90', '--max-output-tokens', '1024']
        if credential_env:
            if not os.environ.get(credential_env):
                raise RuntimeError('configured credential environment variable is empty')
            configure.extend(['--credential-env', credential_env])
        cli(*configure)
        process = subprocess.Popen([binary, '--db', str(db), 'serve', '--agent', agent, '--idle-timeout-seconds', '90'], text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            deadline = time.monotonic() + 240
            attempt = 1
            failures = []
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    raise RuntimeError(f'service exited: {process.stderr.read()[:1000]}')
                state = cli('observe', 'inspect', agent)['state']
                if state == 'awaiting_approval':
                    for action in cli('observe', 'actions', agent):
                        if action['status'] != 'approval_pending':
                            continue
                        args = action['args']
                        if (action['tool'], args.get('path')) not in (('workspace.list', '.'), ('workspace.read', 'Cargo.toml'), ('workspace.write_new', f'proposal-{attempt}.patch')):
                            raise RuntimeError('unexpected action requested')
                        cli('approval', 'allow', agent, action['id'], '--action-hash', action['action_hash'], '--expires-at', '4102444800')
                elif state == 'awaiting_review':
                    actions = cli('observe', 'actions', agent)
                    expected = ['workspace.list', 'workspace.read'] + ['workspace.write_new'] * attempt
                    if [a['tool'] for a in actions] != expected or any(a['status'] != 'succeeded' for a in actions):
                        raise RuntimeError('required action sequence did not succeed')
                    patch = work / f'proposal-{attempt}.patch'
                    try:
                        verify_patch(original, patch, root / f'verify-{attempt}')
                    except (RuntimeError, subprocess.CalledProcessError, OSError, ValueError) as error:
                        failures.append(str(error)[:500])
                        if attempt == 2:
                            raise RuntimeError('both patch attempts failed verification: ' + '; '.join(failures)) from error
                        calls = cli('observe', 'calls', agent)
                        feedback = ('The independent verifier rejected proposal-1.patch: ' + failures[-1] +
                                    '. Create proposal-2.patch with a correct unified diff. Ensure the hunk line counts match; the only change is adding the requested first line.')
                        cli('approval', 'revise', agent, '--call', calls[-1]['id'], '--feedback', feedback)
                        attempt += 1
                        continue
                    break
                elif state == 'needs_reconciliation':
                    calls = cli('observe', 'calls', agent)
                    events = cli('observe', 'logs', agent)
                    failures = [event['data'].get('diagnostic') for event in events if event['kind'] == 'model_call_outcome_unknown']
                    raise RuntimeError('agent needs reconciliation; call statuses: ' + ', '.join(call['status'] for call in calls) + '; diagnostics: ' + json.dumps(failures))
                time.sleep(0.15)
            else:
                raise TimeoutError('agent did not finish')
            if (source / 'Cargo.toml').read_bytes() != original or (work / 'Cargo.toml').read_bytes() != original:
                raise RuntimeError('source manifest changed')
            calls = cli('observe', 'calls', agent)
            usage = [(call.get('response') or {}).get('usage') or {} for call in calls]
            def total(field):
                values = [item.get(field) for item in usage]
                return sum(values) if all(isinstance(value, (int, float)) and not isinstance(value, bool) for value in values) else None
            print(json.dumps({'status':'passed', 'checks':['approved action sequence', 'single patch target', 'git apply --check', 'exact manifest change', 'TOML semantics unchanged', 'original manifest unchanged'], 'attempts':attempt, 'previous_failures':failures, 'model_calls':len(calls), 'reported_tokens':total('total_tokens'), 'reported_cost_usd':total('cost')}))
        finally:
            if process.poll() is None:
                process.kill()
            process.communicate(timeout=10)


if __name__ == '__main__':
    main()
