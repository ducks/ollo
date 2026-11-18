"""Opt-in isolated-worker test for a rejected patch followed by a repair."""
import difflib
import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

sys.dont_write_bytecode = True
from self_code_fixture import fixture_patch

source = Path(__file__).resolve().parents[1]
original = (source / 'Cargo.toml').read_text()
scenario = os.environ.get('OLLO_EVAL_SCENARIO', 'manifest')
patch = fixture_patch() if scenario in ('rust-test', 'designed-test') else ''.join(difflib.unified_diff(original.splitlines(keepends=True), ('# Reviewed by Ollo.\n' + original).splitlines(keepends=True), fromfile='a/Cargo.toml', tofile='b/Cargo.toml'))
requests = []

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        requests.append(request)
        n = len(requests)
        if n in (1, 3):
            path = '/workspace/tests/provider.rs' if scenario in ('rust-test', 'designed-test') else '/workspace/Cargo.toml'
            delta = {'tool_calls':[{'index':0, 'id':f'read-{n}', 'type':'function', 'function':{'name':'Read', 'arguments':json.dumps({'file_path':path})}}]}
            reason = 'tool_calls'
        else:
            delta = {'content': 'not a diff' if n == 2 else patch}
            reason = 'stop'
        chunk = {'choices':[{'index':0, 'delta':delta, 'finish_reason':reason}]}
        payload = ('data: ' + json.dumps(chunk) + '\n\ndata: [DONE]\n\n').encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

def main():
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    state_parent = tempfile.TemporaryDirectory(prefix='ollo-test-state-parent-')
    artifacts = tempfile.TemporaryDirectory(prefix='ollo-test-artifacts-')
    try:
        env = os.environ.copy()
        env['OLLO_EVAL_DB_DIR'] = state_parent.name
        env['OLLO_EVAL_ARTIFACT_DIR'] = str(Path(artifacts.name) / 'result')
        env['OLLO_EVAL_ENDPOINT'] = f'http://127.0.0.1:{server.server_port}/v1/chat/completions'
        env['OLLO_EVAL_MODEL'] = 'scripted-fixture'
        env.pop('OLLO_EVAL_CREDENTIAL_ENV', None)
        result = subprocess.run([sys.executable, str(source / 'tests/live_claux_self_patch.py')], env=env, text=True, capture_output=True, timeout=800)
        if result.returncode:
            raise RuntimeError(result.stderr)
        report = json.loads(result.stdout)
        assert report['status'] == 'passed' and report['attempts'] == 2
        assert len(report['previous_failures']) == 1 and report['model_calls'] == 4
        assert not list(Path(state_parent.name).iterdir())
        saved = Path(env['OLLO_EVAL_ARTIFACT_DIR'])
        assert json.loads((saved / 'report.json').read_text()) == report
        import hashlib
        assert hashlib.sha256((saved / 'candidate.patch').read_bytes()).hexdigest() == report['patch_sha256']
        assert hashlib.sha256((saved / 'verifier-report.json').read_bytes()).hexdigest() == report['operator_evidence']['report_sha256']
        assert hashlib.sha256((saved / 'review.json').read_bytes()).hexdigest() == report['review_sha256']
        review = json.loads((saved / 'review.json').read_text())
        assert review['worker_action_id'] == report['verified_action_id'] and not review['worker_verified']
        assert review['proposal']['untrusted'] and review['checks']
        evidence = json.loads((saved / 'verifier-report.json').read_text())
        assert evidence['action_id'] == report['verified_action_id'] and evidence['status'] == 'passed'
        assert evidence['patch_sha256'] == report['patch_sha256']
        assert report['model_requested'] == 'scripted-fixture' and len(report['base_revision']) == 40
        assert len(report['worker_actions']) == 2
        assert report['verified_action_id'] == report['worker_actions'][-1]['action_id']
        assert len({action['action_id'] for action in report['worker_actions']}) == 2
        assert all(len(action['action_hash']) == 64 for action in report['worker_actions'])
        assert len(report['claux_sha256']) == len(report['gate_sha256']) == 64
        assert len(report['manifest_sha256']) == len(report['provider_test_sha256']) == 64
        if scenario in ('rust-test', 'designed-test'):
            assert any(item['kind'] == 'worker_patch_checked' and item['data']['source'] == 'runtime' for item in review['checks'])
            assert any(item['kind'] == 'worker_evidence_submitted' and item['data']['source'] == 'operator_submitted' for item in review['checks'])
            assert report['runtime_patch_check']['status'] == 'passed'
            assert report['runtime_patch_check']['action_id'] == report['verified_action_id']
            assert not report['runtime_patch_check']['code_executed']
        if env.get('OLLO_EVAL_VERIFY_ISOLATED') == '1':
            assert report['isolated_test']['status'] == 'passed'
            assert report['isolated_test']['tests_passed'] > 0
            assert report['isolated_test']['scenario'] == scenario
            assert report['isolated_test']['fixture_code_executed'] == (scenario == 'rust-test')
            assert report['isolated_test']['unreviewed_code_executed'] == (scenario == 'designed-test')
            if scenario in ('rust-test', 'designed-test'):
                assert report['isolated_test']['negative_control']['status'] == 'detected'
                assert report['isolated_test']['negative_control']['fresh_build'] is True
        assert len(requests) == 4
        assert 'verifier rejected' in json.dumps(requests[2]['messages']).lower()
        print('PASS: separately approved isolated workers repaired a rejected patch; the independent verifier accepted the second.')
    finally:
        server.shutdown()
        server.server_close()
        thread.join()
        state_parent.cleanup()
        artifacts.cleanup()

if __name__ == '__main__':
    main()
