"""Opt-in local HTTP test: diagnostics are useful without leaking provider data."""
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading

CANARY = 'private-provider-body-canary'

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers['Content-Length']))
        self.send_response(429 if self.path == '/limited' else 200)
        self.send_header('Content-Type', 'application/json')
        self.end_headers()
        if self.path == '/invalid-args':
            body = {'choices':[{'message':{'tool_calls':[{'id':'x', 'type':'function', 'function':{'name':'workspace_list', 'arguments': CANARY}}]}, 'finish_reason':'tool_calls'}]}
            self.wfile.write(json.dumps(body).encode())
        elif self.path == '/missing':
            self.wfile.write(json.dumps({'choices':[{'message':{'content':None}, 'finish_reason':CANARY}]}).encode())
        else:
            self.wfile.write(CANARY.encode())

def main():
    binary = str(Path(os.environ.get('OLLO_BIN', 'target/debug/ollo')).resolve(strict=True))
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        for path, expected in [('/limited', {'kind':'http', 'status':429}), ('/invalid', {'kind':'invalid_response', 'issue':'invalid_json'}), ('/invalid-args', {'kind':'invalid_response', 'issue':'invalid_arguments', 'finish_reason':'tool_calls'}), ('/missing', {'kind':'invalid_response', 'issue':'missing_content', 'finish_reason':'other'})]:
            with tempfile.TemporaryDirectory(prefix='ollo-provider-failure-') as tmp:
                root = Path(tmp)
                workspace = root / 'work'
                workspace.mkdir()
                db = root / 'state.db'
                def cli(*args):
                    result = subprocess.run([binary, '--db', str(db), *args], text=True, capture_output=True, timeout=15, check=True)
                    return json.loads(result.stdout)
                agent = cli('create', '--workspace', str(workspace), '--objective', 'Respond to this task.')['id']
                cli('configure', agent, '--endpoint', f'http://127.0.0.1:{server.server_port}{path}', '--model', 'fixture', '--max-calls', '1')
                report = cli('supervise', agent)
                assert report['reason'] == 'model_outcome_unknown'
                assert cli('inspect', agent)['state'] == 'needs_reconciliation'
                calls = cli('calls', agent)
                assert len(calls) == 1 and calls[0]['status'] == 'outcome_unknown'
                events = cli('logs', agent)
                event = next(event for event in events if event['kind'] == 'model_call_outcome_unknown')
                assert event['data']['diagnostic'] == expected, event
                assert CANARY not in json.dumps(events) and CANARY not in json.dumps(calls)
        print('PASS: HTTP and invalid-response diagnostics persisted without provider body data; outcomes remain uncertain.')
    finally:
        server.shutdown()
        server.server_close()
        thread.join()

if __name__ == '__main__':
    main()
