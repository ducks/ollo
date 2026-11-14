"""Run the self-patch workflow against a local scripted OpenAI-compatible provider."""
import difflib
import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading

source = Path(__file__).resolve().parents[1]
original = (source / 'Cargo.toml').read_text()
patch = ''.join(difflib.unified_diff(original.splitlines(keepends=True), ('# Reviewed by Ollo.\n' + original).splitlines(keepends=True), fromfile='a/Cargo.toml', tofile='b/Cargo.toml'))
requests = []
repair = False

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        requests.append(request)
        n = len(requests)
        if n <= 3:
            name, args = [
                ('workspace_list', {'path': '.'}),
                ('workspace_read', {'path': 'Cargo.toml'}),
                ('workspace_write_new', {'path': 'proposal-1.patch', 'content': 'not a diff' if repair else patch}),
            ][n - 1]
            message = {'content': None, 'tool_calls': [{'id': f'call-{n}', 'type': 'function', 'function': {'name': name, 'arguments': json.dumps(args)}}]}
            reason = 'tool_calls'
        elif repair and n == 5:
            assert 'independent verifier rejected' in request['messages'][-1]['content']
            message = {'content': None, 'tool_calls': [{'id': 'call-5', 'type': 'function', 'function': {'name': 'workspace_write_new', 'arguments': json.dumps({'path':'proposal-2.patch', 'content':patch})}}]}
            reason = 'tool_calls'
        else:
            message = {'content': 'Patch ready for review.'}
            reason = 'stop'
        payload = json.dumps({'model':'scripted-fixture', 'choices':[{'message':message, 'finish_reason':reason}], 'usage':{'total_tokens':7}}).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

def main():
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    state_parent = tempfile.TemporaryDirectory(prefix='ollo-test-state-parent-')
    try:
        env = os.environ.copy()
        env['OLLO_EVAL_DB_DIR'] = state_parent.name
        env['OLLO_EVAL_ENDPOINT'] = f'http://127.0.0.1:{server.server_port}/v1/chat/completions'
        env['OLLO_EVAL_MODEL'] = 'scripted-fixture'
        env.pop('OLLO_EVAL_CREDENTIAL_ENV', None)
        global repair
        for repair in (False, True):
            requests.clear()
            result = subprocess.run([sys.executable, str(source / 'tests/self_patch_smoke.py')], env=env, text=True, capture_output=True, timeout=90)
            if result.returncode:
                raise RuntimeError(result.stderr)
            report = json.loads(result.stdout)
            assert report['status'] == 'passed' and report['model_calls'] == (6 if repair else 4)
            assert report['attempts'] == (2 if repair else 1)
            assert report['reported_cost_usd'] is None
            assert not list(Path(state_parent.name).iterdir())
            assert len(requests) == (6 if repair else 4)
            assert 'Cargo.toml' in requests[1]['messages'][-1]['content']
        print('PASS: scripted model proposed a patch and repaired a rejected patch; independent checks verified both runs.')
    finally:
        server.shutdown()
        server.server_close()
        thread.join()
        state_parent.cleanup()

if __name__ == '__main__':
    main()
