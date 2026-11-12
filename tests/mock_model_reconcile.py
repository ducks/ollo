"""Opt-in process test for live reconciliation, with a loopback mock provider."""
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

requests = []
first_started = threading.Event()
release_first = threading.Event()

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        requests.append(request)
        if len(requests) == 1:
            first_started.set()
            release_first.wait(20)
        payload = json.dumps({'model': 'fixture', 'choices': [{'message': {'content': 'Finished.'}, 'finish_reason': 'stop'}], 'usage': {'total_tokens': 3}}).encode()
        try:
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
        except (BrokenPipeError, ConnectionResetError):
            pass

def main():
    binary = str(Path(os.environ.get('OLLO_BIN', 'target/debug/ollo')).resolve(strict=True))
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    process = None
    try:
        with tempfile.TemporaryDirectory(prefix='ollo-model-reconcile-') as tmp:
            root = Path(tmp)
            workspace = root / 'work'
            workspace.mkdir()
            db = root / 'state.db'
            def cli(*args):
                result = subprocess.run([binary, '--db', str(db), *args], text=True, capture_output=True, timeout=15, check=True)
                return json.loads(result.stdout)
            agent = cli('create', '--workspace', str(workspace), '--objective', 'Respond to the task.')['id']
            cli('configure', agent, '--endpoint', f'http://127.0.0.1:{server.server_port}/v1/chat/completions', '--model', 'fixture', '--max-calls', '2')
            def start():
                return subprocess.Popen([binary, '--db', str(db), 'serve', '--agent', agent, '--idle-timeout-seconds', '5'], text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            process = start()
            assert first_started.wait(10), 'provider did not receive first request'
            process.kill()
            process.communicate(timeout=10)
            release_first.set()
            process = start()
            deadline = time.monotonic() + 10
            while cli('observe', 'inspect', agent)['state'] != 'needs_reconciliation':
                assert process.poll() is None and time.monotonic() < deadline
                time.sleep(0.05)
            calls = cli('observe', 'calls', agent)
            assert len(calls) == 1 and calls[0]['status'] == 'outcome_unknown'
            time.sleep(0.3)
            assert len(requests) == 1
            cli('approval', 'pause', agent)
            cli('approval', 'reconcile-call', agent, calls[0]['id'], '--evidence', 'Mock response was lost; usage remains reserved.')
            time.sleep(0.3)
            assert cli('observe', 'inspect', agent)['dispatch_paused']
            assert len(requests) == 1
            cli('approval', 'resume', agent)
            deadline = time.monotonic() + 10
            while cli('observe', 'inspect', agent)['state'] != 'awaiting_review':
                assert process.poll() is None and time.monotonic() < deadline
                time.sleep(0.05)
            assert len(requests) == 2
            calls = cli('observe', 'calls', agent)
            assert [call['status'] for call in calls] == ['reconciled', 'completed']
            events = cli('observe', 'logs', agent)
            assert sum(event['kind'] == 'model_call_reconciled' for event in events) == 1
            print('PASS: reconciled an uncertain call while service owned the database; pause prevented redispatch until resume.')
    finally:
        release_first.set()
        if process is not None and process.poll() is None:
            process.kill()
            process.communicate(timeout=10)
        server.shutdown()
        server.server_close()

if __name__ == '__main__':
    main()
