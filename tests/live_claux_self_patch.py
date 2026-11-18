"""Opt-in isolated Claux patch proposal against a disposable Ollo workspace.

Requires OLLO_TEST_CGROUP, OLLO_TEST_CLAUX, OLLO_EVAL_ENDPOINT, and
OLLO_EVAL_MODEL. OLLO_EVAL_CREDENTIAL_ENV names an optional credential variable.
The worker workspace is read-only. The designed-test scenario executes model-generated
test code only in the separate opt-in isolated verifier.
"""
import hashlib
from contextlib import ExitStack
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from self_patch_smoke import verify_patch
from self_code_fixture import EXPECTED, TARGET, verify_code_patch, parse_designed_test_patch


def sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def main():
    binary = Path(os.environ.get('OLLO_BIN', 'target/debug/ollo')).resolve(strict=True)
    gate = Path(os.environ.get('OLLO_GATE_BIN', binary.with_name('ollo-claux-gate'))).resolve(strict=True)
    claux = Path(os.environ['OLLO_TEST_CLAUX']).resolve(strict=True)
    cgroup = Path(os.environ['OLLO_TEST_CGROUP']).resolve(strict=True)
    endpoint = os.environ['OLLO_EVAL_ENDPOINT']
    model = os.environ['OLLO_EVAL_MODEL']
    credential_env = os.environ.get('OLLO_EVAL_CREDENTIAL_ENV')
    scenario = os.environ.get('OLLO_EVAL_SCENARIO', 'manifest')
    if scenario not in ('manifest', 'rust-test', 'designed-test'):
        raise RuntimeError('unknown evaluation scenario')
    if scenario == 'designed-test' and os.environ.get('OLLO_EVAL_VERIFY_ISOLATED') != '1':
        raise RuntimeError('designed-test requires isolated verification')
    source = Path(__file__).resolve().parents[1]
    original = (source / 'Cargo.toml').read_bytes()
    with ExitStack() as stack:
        tmp = stack.enter_context(tempfile.TemporaryDirectory(prefix='ollo-claux-self-patch-'))
        root = Path(tmp)
        workspace = root / 'workspace'
        workspace.mkdir()
        (workspace / 'Cargo.toml').write_bytes(original)
        provider_test = (source / 'tests/provider.rs').read_bytes()
        (workspace / 'tests').mkdir()
        (workspace / 'tests/provider.rs').write_bytes(provider_test)
        state_parent = os.environ.get('OLLO_EVAL_DB_DIR')
        state_root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix='ollo-eval-state-', dir=state_parent))) if state_parent else root
        db = state_root / 'state.db'
        def cli(*args, timeout=20):
            result = subprocess.run([str(binary), '--db', str(db), *args], text=True, capture_output=True, timeout=timeout)
            if result.returncode:
                raise RuntimeError('ollo command failed: ' + result.stderr[:1000])
            return json.loads(result.stdout)
        agent = cli('create', '--workspace', str(workspace), '--objective', 'Propose a bounded change to the supplied Ollo manifest.')['id']
        for grant in ('claux.worker', 'workspace.read'):
            cli('grant', agent, '--tool', grant)
        configure = ['configure', agent, '--endpoint', endpoint, '--model', model, '--max-calls', '6', '--timeout-seconds', '90', '--max-output-tokens', '2048']
        if credential_env:
            if not os.environ.get(credential_env):
                raise RuntimeError('configured credential environment variable is empty')
            configure.extend(['--credential-env', credential_env])
        cli(*configure)
        spec = {
            'claux_path': str(claux), 'claux_sha256': sha256(claux),
            'gate_path': str(gate), 'gate_sha256': sha256(gate),
            'cgroup_parent': str(cgroup),
            'prompt': 'Read /workspace/Cargo.toml. Return only a valid unified git diff that adds the single line "# Reviewed by Ollo." as the first line of Cargo.toml and makes no other change. Do not use tools other than Read. Do not use Markdown fences.',
            'timeout_seconds': 120, 'memory_bytes': 536870912, 'max_processes': 32,
            'cpu_quota_us': 100000, 'max_model_calls': 3, 'max_gate_calls': 2,
            'allow_workspace_read': True,
        }
        if scenario == 'rust-test':
            spec['prompt'] = ('Read /workspace/tests/provider.rs. Return only a valid unified git diff creating ' + TARGET +
                              ' with exactly the following content and no other changes. Do not use tools other than Read. '
                              'Do not use Markdown fences. Exact content follows:\n' + EXPECTED.decode())
        if scenario == 'designed-test':
            spec['prompt'] = ('Read /workspace/tests/provider.rs. Design a Rust integration test verifying that '
                              'ollo::provider::parse_response rejects a response without choices. Return only a valid '
                              'unified diff creating tests/ollo_self_host.rs, with no other file changes. '
                              'Use serde_json::json. Start the diff with --- /dev/null followed by +++ b/tests/ollo_self_host.rs, then one @@ -0,0 +1,N @@ hunk with the correct line count. Do not use tools other than Read or Markdown fences.')
        failures = []
        isolated_test = None
        runtime_patch_check = None
        action_records = []
        for attempt in (1, 2):
            spec_path = root / f'spec-{attempt}.json'
            spec_path.write_text(json.dumps(spec))
            action = cli('worker-request', agent, '--spec', str(spec_path))['action_id']
            record = next(item for item in cli('actions', agent) if item['id'] == action)
            cli('approve', agent, action, '--action-hash', record['action_hash'], '--expires-at', '4102444800')
            supervisor = cli('supervise', agent, '--allow-workers', '--max-steps', '1', timeout=150)
            if supervisor['reason'] != 'step_limit' or supervisor['steps'] != 1:
                raise RuntimeError('supervisor did not complete exactly one worker action')
            completed_action = next(item for item in cli('actions', agent) if item['id'] == action)
            if (completed_action['status'] != 'succeeded' or completed_action['action_hash'] != record['action_hash']
                    or completed_action['args'] != spec):
                raise RuntimeError('journaled worker action does not match the approved request')
            result = json.loads(completed_action['outcome'])
            action_records.append({'action_id':action, 'action_hash':record['action_hash']})
            if result['exit_code'] != 0 or result['verified'] is not False:
                raise RuntimeError('worker did not return an unverified successful process result')
            output = json.loads(result['output'])
            proposal = output.get('result')
            if not isinstance(proposal, str) or not proposal:
                raise RuntimeError('worker did not provide a patch proposal')
            patch = root / f'proposal-{attempt}.patch'
            # Normalize only an optional Markdown envelope and final line terminator.
            patch_text = proposal
            if patch_text.startswith('```diff\n') and patch_text.rstrip().endswith('\n```'):
                patch_text = patch_text.rstrip()[8:-4]
            patch.write_text(patch_text if patch_text.endswith('\n') else patch_text + '\n')
            try:
                if scenario == 'manifest':
                    verify_patch(original, patch, root / f'verify-{attempt}')
                elif scenario == 'rust-test':
                    runtime_patch_check = cli('worker-patch-check', agent, action, '--target', TARGET)
                    verify_code_patch(patch, root / f'verify-{attempt}')
                else:
                    runtime_patch_check = cli('worker-patch-check', agent, action, '--target', TARGET)
                    parse_designed_test_patch(patch)
                if os.environ.get('OLLO_EVAL_VERIFY_ISOLATED') == '1':
                    completed = subprocess.run([sys.executable, str(source / 'tests/isolated_self_verify.py'), '--scenario', scenario, '--patch', str(patch)], text=True, capture_output=True, timeout=630)
                    if completed.returncode:
                        raise RuntimeError('isolated verification failed: ' + completed.stderr[-3000:])
                    isolated_test = json.loads(completed.stdout)
                    if isolated_test['status'] != 'passed':
                        raise RuntimeError('isolated verification did not pass')
                break
            except (RuntimeError, subprocess.CalledProcessError, OSError, ValueError) as error:
                failures.append(str(error)[:500])
                if attempt == 2:
                    raise RuntimeError('both worker patch attempts failed verification: ' + '; '.join(failures) + '; final proposal preview: ' + repr(proposal[:1200])) from error
                if len(proposal.encode()) > 4096:
                    raise RuntimeError('unverified patch is too large to include in feedback') from error
                spec['prompt'] += (' The independent verifier rejected the prior proposal: ' + failures[-1] +
                                   '. Correct the patch and return only the revised unified diff, preserving the requested target and requirements. The previous untrusted proposal follows:\n' + proposal)
        if ((workspace / 'Cargo.toml').read_bytes() != original or (source / 'Cargo.toml').read_bytes() != original
                or (workspace / 'tests/provider.rs').read_bytes() != provider_test or (source / 'tests/provider.rs').read_bytes() != provider_test
                or (workspace / TARGET).exists() or (source / TARGET).exists()):
            raise RuntimeError('worker or source files changed')
        calls = cli('calls', agent)
        revision = subprocess.run(['git', 'rev-parse', 'HEAD'], cwd=source, check=True, text=True, capture_output=True).stdout.strip()
        report = {'status':'passed', 'scenario':scenario, 'worker_process_verified':False,
                  'model_requested':model, 'base_revision':revision, 'patch_sha256':sha256(patch),
                  'agent_id':agent, 'worker_actions':action_records,
                  'verified_action_id':action, 'claux_sha256':spec['claux_sha256'], 'gate_sha256':spec['gate_sha256'],
                  'manifest_sha256':hashlib.sha256(original).hexdigest(),
                  'provider_test_sha256':hashlib.sha256(provider_test).hexdigest(),
                  'checks':['supervised isolated worker', 'exact approved and journaled worker', 'single patch target',
                            'candidate independently checked', 'source and worker files unchanged'],
                  'runtime_patch_check':runtime_patch_check, 'isolated_test':isolated_test, 'attempts':attempt, 'previous_failures':failures,
                  'model_calls':len(calls), 'cost_usd':None}
        evidence = {'action_id':action, 'status':'passed',
                    'verifier':'isolated-self-verify.v1' if isolated_test is not None else 'fixture-patch-verifier.v1',
                    'proposal_sha256':hashlib.sha256(proposal.encode('utf-8')).hexdigest(),
                    'patch_sha256':report['patch_sha256'], 'scenario':scenario,
                    'isolated_test':isolated_test}
        evidence_bytes = (json.dumps(evidence, sort_keys=True) + '\n').encode()
        evidence_path = root / 'verifier-report.json'
        evidence_path.write_bytes(evidence_bytes)
        evidence_result = cli('worker-evidence', agent, action, '--report', str(evidence_path))
        if evidence_result['recorded'] is not True or evidence_result['source'] != 'operator_submitted':
            raise RuntimeError('worker evidence was not recorded')
        evidence_digest = hashlib.sha256(evidence_bytes).hexdigest()
        events = cli('logs', agent)
        records = [item['data'] for item in events if item['kind'] == 'worker_evidence_submitted']
        if len(records) != 1 or records[0]['action_id'] != action or records[0]['report_sha256'] != evidence_digest:
            raise RuntimeError('worker evidence journal entry does not match report')
        report['operator_evidence'] = {'source':'operator_submitted', 'report_sha256':evidence_digest}
        review = cli('observe', 'worker-review', agent, action)
        if (review['worker_verified'] is not False or review['worker_action_id'] != action
                or review['proposal']['content'] != proposal
                or review['proposal']['sha256'] != evidence['proposal_sha256']
                or not any(item['kind'] == 'worker_evidence_submitted' and item['data']['report_sha256'] == evidence_digest
                           for item in review['checks'])):
            raise RuntimeError('review package does not match journaled worker evidence')
        review_bytes = (json.dumps(review, sort_keys=True) + '\n').encode()
        report['review_sha256'] = hashlib.sha256(review_bytes).hexdigest()
        artifact_dir = os.environ.get('OLLO_EVAL_ARTIFACT_DIR')
        if artifact_dir:
            # Create a new private directory; never overwrite or follow an existing path.
            destination = Path(artifact_dir)
            destination.mkdir(mode=0o700)
            (destination / 'candidate.patch').write_bytes(patch.read_bytes())
            (destination / 'verifier-report.json').write_bytes(evidence_bytes)
            (destination / 'review.json').write_bytes(review_bytes)
            (destination / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(report))


if __name__ == '__main__':
    main()
