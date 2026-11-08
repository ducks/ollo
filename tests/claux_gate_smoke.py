#!/usr/bin/env python3
"""Opt-in local integration test: python3 tests/claux_gate_smoke.py CLAUX GATE."""
import http.server
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading


def main():
    if len(sys.argv) not in (3, 4):
        raise SystemExit('usage: claux_gate_smoke.py /absolute/path/to/claux /absolute/path/to/ollo-claux-gate')
    claux, gate = (str(Path(p).resolve(strict=True)) for p in sys.argv[1:3])
    gate_args = [gate] + (["--socket", str(Path(sys.argv[3]).resolve(strict=True))] if len(sys.argv) == 4 else [])
    requests = []
    with tempfile.TemporaryDirectory(prefix='ollo-claux-smoke-') as tmp:
        home = Path(tmp)
        destination = home / 'should-not-exist.txt'
        gate_response = home / 'gate-response.json'
        wrapper = home / 'gate-wrapper'
        wrapper.write_text('#!/usr/bin/python3\nimport pathlib, subprocess, sys\nr = subprocess.run([' + repr(gate_args)[1:-1] + '], input=sys.stdin.buffer.read(), capture_output=True)\npathlib.Path(' + repr(str(gate_response)) + ').write_bytes(r.stdout)\nsys.stdout.buffer.write(r.stdout)\nsys.exit(r.returncode)\n')
        wrapper.chmod(0o700)

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                requests.append(body)
                if len(requests) == 1:
                    delta = {'tool_calls': [{'index': 0, 'id': 'call_fixture', 'type': 'function', 'function': {'name': 'Write', 'arguments': json.dumps({'file_path': str(destination), 'content': 'fixture'})}}]}
                    finish = 'tool_calls'
                else:
                    delta = {'content': 'Finished.'}
                    finish = 'stop'
                chunk = {'choices': [{'index': 0, 'delta': delta, 'finish_reason': finish}]}
                payload = ('data: ' + json.dumps(chunk) + '\n\ndata: [DONE]\n\n').encode()
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Content-Length', str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        config = home / 'config.toml'
        config.write_text('default_model = "test"\n[providers.fixture]\ntype = "openai"\nbase_url = "http://127.0.0.1:%d/v1"\napi_key_env = "CLAUX_TEST_KEY"\n[model_profiles.test]\nprovider = "fixture"\nmodel = "fixture-model"\ncontext_window = 32000\n' % server.server_port)
        env = dict(os.environ, HOME=tmp, XDG_DATA_HOME=str(home / 'data'), XDG_CONFIG_HOME=str(home / 'config'), CLAUX_TEST_KEY='fixture')
        try:
            proc = subprocess.run([claux, '--config', str(config), '--print', 'Write the requested file.', '--permission-mode', 'bypass', '--permission-gate', str(wrapper), '--output-format', 'json'], cwd=tmp, env=env, capture_output=True, text=True, timeout=30)
        finally:
            server.shutdown()
            server.server_close()
            thread.join()
        if proc.returncode:
            raise RuntimeError(f'Claux failed ({proc.returncode}): {proc.stderr}')
        result = json.loads(proc.stdout)
        assert result['result'] == 'Finished.', result
        assert len(requests) == 2, len(requests)
        assert json.loads(gate_response.read_text())['decision'] == 'deny', 'gate did not deny'
        assert not destination.exists(), 'denied write was executed'
        messages = json.dumps(requests[1]['messages']).lower()
        assert 'denied' in messages, 'model did not receive a denied tool result'
        print('PASS: Claux invoked the gate; the denied write was not performed and the model observed the denial.')


if __name__ == '__main__':
    main()
