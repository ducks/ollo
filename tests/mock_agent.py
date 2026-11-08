"""Local HTTP integration test; no paid provider. Requires loopback binding."""
import http.server
import json
import pathlib
import subprocess
import tempfile
import threading

requests = []
class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        requests.append(request)
        if len(requests) == 1:
            message = {'content': None, 'tool_calls': [{'id': 'fixture-1', 'type': 'function', 'function': {'name': 'workspace_read', 'arguments': '{"path":"notes.txt"}'}}]}
            reason = 'tool_calls'
        else:
            message = {'content': 'The fixture says hello.'}
            reason = 'stop'
        data = json.dumps({'model': 'fixture/actual', 'choices': [{'message': message, 'finish_reason': reason}], 'usage': {'total_tokens': 7}}).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)
    def log_message(self, *args):
        pass

server = http.server.HTTPServer(('127.0.0.1', 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
try:
    with tempfile.TemporaryDirectory() as temp:
        root = pathlib.Path(temp)
        work = root / 'work'
        work.mkdir()
        (work / 'notes.txt').write_text('hello from fixture')
        binary = str(pathlib.Path(__file__).resolve().parents[1] / 'target/debug/ollo')
        def cli(*args):
            return json.loads(subprocess.check_output([binary, '--db', str(root / 'state.db'), *args], text=True))
        agent = cli('create', '--workspace', str(work), '--objective', 'Read the note')['id']
        cli('grant', agent, '--tool', 'workspace.read')
        cli('configure', agent, '--endpoint', f'http://127.0.0.1:{server.server_port}/v1/chat/completions', '--model', 'fixture/model', '--max-calls', '2')
        first = cli('advance', agent)
        assert first['state'] == 'awaiting_approval'
        action = first['action_id']
        entry = cli('actions', agent)[0]
        cli('approve', agent, action, '--action-hash', entry['action_hash'], '--expires-at', '4102444800')
        assert cli('workspace-read-execute', agent, action)['content'] == 'hello from fixture'
        second = cli('advance', agent)
        assert second['state'] == 'awaiting_review'
        assert requests[0]['tools'][0]['function']['name'] == 'workspace_read'
        assert requests[0]['parallel_tool_calls'] is False
        assert requests[1]['messages'][-1]['role'] == 'tool'
        assert 'hello from fixture' in requests[1]['messages'][-1]['content']
        print('mock agent: tool proposal, approval, actual read and resumed context verified')
finally:
    server.shutdown()
