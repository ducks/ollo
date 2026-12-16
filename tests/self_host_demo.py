"""Scripted local delegation, supervised Claux, approved edit and isolated Cargo test."""
import difflib
import hashlib
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

SOURCE = Path(__file__).resolve().parents[1]
TARGET = 'tests/provider.rs'
PROMPT = ('Read /workspace/tests/provider.rs and propose a unified diff appending a '
          'regression test for a provider response with missing choices. Only use Read.')
ADDITION = '''
#[test]
fn rejects_missing_choices() {
    assert!(parse_response(&json!({"model": "fixture"})).is_err());
}
'''


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + '\n')
    return path


def provider(patch, requests):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
            requests.append(request)
            step = len(requests)
            if step == 1:
                names = [t['function']['name'] for t in request['tools']]
                require('request_worker' in names, 'delegation unavailable')
                call = {'id': 'delegate', 'type': 'function', 'function': {
                    'name': 'request_worker', 'arguments': json.dumps({'prompt': PROMPT})}}
                choice = {'message': {'content': None, 'tool_calls': [call]}, 'finish_reason': 'tool_calls'}
                payload = json.dumps({'model': 'scripted-fixture', 'choices': [choice]}).encode()
                mime = 'application/json'
            else:
                require(step in (2, 3), 'unexpected worker request')
                if step == 2:
                    delta = {'tool_calls': [{'index': 0, 'id': 'read', 'type': 'function',
                              'function': {'name': 'Read', 'arguments': json.dumps(
                                  {'file_path': '/workspace/' + TARGET})}}]}
                else:
                    require('complete_model_response_and_usage_are_durable' in json.dumps(request['messages']),
                            'worker did not see the target contents')
                    delta = {'content': patch}
                choice = {'index': 0, 'delta': delta, 'finish_reason': 'tool_calls' if step == 2 else 'stop'}
                payload = ('data: ' + json.dumps({'choices': [choice]}) + '\n\ndata: [DONE]\n\n').encode()
                mime = 'text/event-stream'
            self.send_response(200)
            self.send_header('Content-Type', mime)
            self.send_header('Content-Length', str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
    return Handler


def demo(root):
    binary = Path(os.environ.get('OLLO_BIN', SOURCE / 'target/debug/ollo')).resolve(strict=True)
    gate = Path(os.environ.get('OLLO_GATE_BIN', binary.with_name('ollo-claux-gate'))).resolve(strict=True)
    claux = Path(os.environ['OLLO_TEST_CLAUX']).resolve(strict=True)
    group = str(Path(os.environ['OLLO_TEST_CGROUP']).resolve(strict=True))
    toolchain = Path(os.environ['OLLO_TEST_TOOLCHAIN']).resolve(strict=True)
    registry = Path(os.environ.get('CARGO_HOME', Path.home() / '.cargo')) / 'registry'

    def git(*args):
        return subprocess.check_output(['git', *args], cwd=SOURCE)

    revision = git('rev-parse', 'HEAD').decode().strip()
    workspace, copy = root / 'workspace', root / 'copy'
    names = git('ls-tree', '-r', '--name-only', revision, '--', 'src').decode().splitlines()
    inputs = ['Cargo.toml', 'Cargo.lock', TARGET] + [name for name in names if name.endswith('.rs')]
    manifest = {}
    for name in inputs:
        data = git('show', revision + ':' + name)
        manifest[name] = digest(data)
        for tree in (workspace, copy):
            (tree / name).parent.mkdir(parents=True, exist_ok=True)
            (tree / name).write_bytes(data)
    original = (workspace / TARGET).read_text()
    expected = original + ADDITION
    patch = ''.join(difflib.unified_diff(original.splitlines(True), expected.splitlines(True),
                                         'a/' + TARGET, 'b/' + TARGET))
    requests = []
    template = dict(claux_path=str(claux), claux_sha256=digest(claux.read_bytes()),
                    gate_path=str(gate), gate_sha256=digest(gate.read_bytes()),
                    cgroup_parent=group, prompt='Operator template', timeout_seconds=120,
                    memory_bytes=536870912, max_processes=32, cpu_quota_us=100000,
                    max_model_calls=2, max_gate_calls=2, allow_workspace_read=True)
    template_path = write_json(root / 'template.json', template)

    def cli(*args, timeout=30):
        run = subprocess.run([binary, '--db', root / 'state.db', *args],
                             capture_output=True, text=True, timeout=timeout)
        require(run.returncode == 0, f'{args[0]} failed: {run.stderr[:500]} {run.stdout[:800]}')
        return json.loads(run.stdout)

    agent = cli('create', '--workspace', workspace, '--objective', PROMPT)['id']
    for tool in ('workspace.read', 'claux.worker', 'worker.patch_apply', 'worker.patch_verify'):
        cli('grant', agent, '--tool', tool)

    approvals = []

    def approve(action, tool):
        row = next(r for r in cli('actions', agent) if r['id'] == action)
        require(row['tool'] == tool and row['status'] == 'approval_pending', 'unexpected action')
        cli('approve', agent, action, '--action-hash', row['action_hash'],
            '--expires-at', str(int(time.time()) + 180))
        approvals.append(dict(tool=tool, id=action, action_hash=row['action_hash']))

    read = cli('workspace-read-request', agent, '--path', TARGET)['action_id']
    approve(read, 'workspace.read')
    require(cli('workspace-read-execute', agent, read)['content'] == original, 'snapshot mismatch')
    with http.server.HTTPServer(('127.0.0.1', 0), provider(patch, requests)) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            cli('configure', agent, '--endpoint', f'http://127.0.0.1:{server.server_port}/v1/chat/completions',
                '--model', 'scripted-fixture', '--max-calls', '3', '--timeout-seconds', '90',
                '--max-output-tokens', '2048')
            cli('supervise', agent, '--allow-workers', '--worker-template', template_path, '--max-steps', '1')
            pending = cli('actions', agent)[-1]
            require(pending['args'] == dict(template, prompt=PROMPT), 'unexpected delegated specification')
            worker = pending['id']
            approve(worker, 'claux.worker')
            cli('supervise', agent, '--allow-workers', '--max-steps', '1', timeout=150)
        finally:
            server.shutdown()
            thread.join()

    review = cli('observe', 'worker-review', agent, worker)
    require(len(requests) == 3 and review['proposal']['content'].rstrip('\n') == patch.rstrip('\n'),
            'unexpected proposal or provider calls')
    apply = cli('worker-patch-apply-request', agent, worker, '--target', TARGET,
                '--base-action-id', read, '--checkout', copy)['action_id']
    approve(apply, 'worker.patch_apply')
    result = cli('worker-patch-apply-execute', agent, apply)
    require((copy / TARGET).read_bytes() == expected.encode() and result['worker_action_id'] == worker,
            'unexpected applied edit')
    files = dict(manifest)
    files[TARGET] = digest(expected.encode())
    spec = dict(test='provider', files=files, toolchain=str(toolchain),
                registry=str(registry.resolve(strict=True)), cgroup_parent=group)
    verify = cli('worker-patch-verify-request', agent, apply,
                 '--spec', write_json(root / 'verify.json', spec))['action_id']
    approve(verify, 'worker.patch_verify')
    tests = cli('worker-patch-verify-execute', agent, verify, timeout=330)
    require(tests['status'] == 'passed' and tests['tests_passed'] == original.count('#[test]') + 1
            and tests['result_sha256'] == files[TARGET] == result['result_sha256']
            and tests['apply_action_id'] == apply and tests['verification_action_id'] == verify,
            'test evidence mismatch')
    review = cli('observe', 'worker-review', agent, worker)
    require(review['worker_verified'] is False and review['review_required']
            and any(e['kind'] == 'worker_patch_tested' and e['data'] == tests for e in review['checks']),
            'missing runtime evidence')
    for tree, hashes in [(workspace, manifest), (copy, files)]:
        require(all(digest((tree / name).read_bytes()) == h for name, h in hashes.items()), 'tree changed')
    calls = cli('calls', agent)
    require(len(calls) == 3, 'unexpected journaled call count')
    report = dict(status='passed', model='scripted-fixture', base_revision=revision, agent_id=agent,
                  approvals=approvals, model_calls=len(calls), token_usage=None, applied=result, tests=tests,
                  review_required=True, risks=['Scripted local model and approvals', 'Only provider tests ran',
                                               'Passing test output does not prove correctness'])
    if destination := os.environ.get('OLLO_EVAL_ARTIFACT_DIR'):
        out = Path(destination)
        out.mkdir(mode=0o700, parents=True, exist_ok=False)
        (out / 'candidate.patch').write_bytes(review['proposal']['content'].encode())
        write_json(out / 'review.json', review)
        write_json(out / 'manifest.json', files)
        write_json(out / 'report.json', report)
    print(json.dumps(report, indent=2))


if __name__ == '__main__':
    with tempfile.TemporaryDirectory(prefix='ollo-self-host-') as directory:
        demo(Path(directory))
