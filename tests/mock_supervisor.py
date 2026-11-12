"""Opt-in CLI/process demonstration with a local mock provider; no paid calls."""
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

requests = []
serve = os.environ.get('OLLO_TEST_SERVE') == '1'

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        requests.append(request)
        n = len(requests)
        if n == 1:
            message = {'content': None, 'tool_calls': [{'id': 'read-1', 'type': 'function', 'function': {'name': 'workspace_read', 'arguments': json.dumps({'path': 'products.txt'})}}]}
            reason = 'tool_calls'
        elif n == 2:
            assert 'Gamma' in request['messages'][-1]['content']
            message = {'content': None, 'tool_calls': [{'id': 'write-1', 'type': 'function', 'function': {'name': 'workspace_write_new', 'arguments': json.dumps({'path': 'report.txt', 'content': 'Alpha: developers, low. Beta: operators, medium. Gamma: enterprises, high.'})}}]}
            reason = 'tool_calls'
        elif n == 3:
            message = {'content': 'The report is ready for review.'}
            reason = 'stop'
        else:
            assert 'mention the audience' in request['messages'][-1]['content']
            message = {'content': 'The report compares the three audiences.'}
            reason = 'stop'
        payload = json.dumps({'model': 'fixture', 'choices': [{'message': message, 'finish_reason': reason}], 'usage': {'total_tokens': 7}}).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def main():
    binary = Path(os.environ.get('OLLO_BIN', Path(__file__).resolve().parents[1] / 'target/debug/ollo')).resolve(strict=True)
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    process = None
    try:
        with tempfile.TemporaryDirectory(prefix='ollo-supervisor-eval-') as tmp:
            root = Path(tmp)
            work = root / 'work'
            work.mkdir()
            (work / 'products.txt').write_text('Alpha: developers, low. Beta: operators, medium. Gamma: enterprises, high.')
            db = root / 'state.db'
            def cli(*args):
                result = subprocess.run([str(binary), '--db', str(db), *args], capture_output=True, text=True, timeout=10)
                if result.returncode:
                    raise RuntimeError(f'CLI failed: {result.stderr}')
                return json.loads(result.stdout)
            def start():
                if serve:
                    return subprocess.Popen([str(binary), '--db', str(db), 'serve', '--agent', agent, '--idle-timeout-seconds', '3'], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                return subprocess.Popen([str(binary), '--db', str(db), 'supervise', agent, '--wait', '--idle-timeout-seconds', '20'], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            def pending():
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    if process.poll() is not None:
                        raise RuntimeError(f'supervisor exited: {process.stderr.read()}')
                    actions = cli('approval', 'actions', agent)
                    matches = [a for a in actions if a['status'] == 'approval_pending']
                    if matches:
                        return matches[0]
                    time.sleep(0.05)
                raise TimeoutError('approval not requested')
            def approve(action):
                cli('approval', 'allow', agent, action['id'], '--action-hash', action['action_hash'], '--expires-at', '4102444800')
            agent = cli('create', '--workspace', str(work), '--objective', 'Compare the supplied products and write a report.')['id']
            cli('grant', agent, '--tool', 'workspace.read')
            cli('grant', agent, '--tool', 'workspace.write_new')
            cli('configure', agent, '--endpoint', f'http://127.0.0.1:{server.server_port}/v1/chat/completions', '--model', 'fixture', '--max-calls', '4' if serve else '3')
            process = start()
            first = pending()
            assert cli('observe', 'calls', agent)[0]['status'] == 'completed'
            assert any(event['kind'] == 'approval_requested' for event in cli('observe', 'logs', agent))
            if serve:
                cli('approval', 'pause', agent)
                approve(first)
                time.sleep(0.5)
                assert cli('observe', 'inspect', agent)['dispatch_paused']
                assert cli('observe', 'actions', agent)[0]['status'] == 'approved'
            process.kill()
            process.communicate(timeout=5)
            process = None
            if not serve:
                approve(first)
            process = start()
            if serve:
                assert cli('observe', 'inspect', agent)['dispatch_paused']
                cli('approval', 'resume', agent)
            second = pending()
            assert second['id'] != first['id']
            approve(second)
            if serve:
                deadline = time.monotonic() + 15
                while cli('observe', 'inspect', agent)['state'] != 'awaiting_review':
                    if process.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError('service did not reach review')
                    time.sleep(0.05)
                assert (work / 'report.txt').read_text() == 'Alpha: developers, low. Beta: operators, medium. Gamma: enterprises, high.'
                final_call = cli('observe', 'calls', agent)[-1]['id']
                cli('approval', 'revise', agent, '--call', final_call, '--feedback', 'Please mention the audience.')
                deadline = time.monotonic() + 15
                while True:
                    calls = cli('observe', 'calls', agent)
                    state = cli('observe', 'inspect', agent)['state']
                    if len(calls) == 4 and calls[-1]['status'] == 'completed' and state == 'awaiting_review':
                        break
                    if process.poll() is not None or time.monotonic() >= deadline:
                        raise RuntimeError('service did not return for review after feedback')
                    time.sleep(0.05)
                final_call = calls[-1]['id']
                cli('approval', 'complete', agent, '--call', final_call, '--evidence', 'Verified fixture report on disk.')
                assert cli('observe', 'inspect', agent)['state'] == 'completed'
            out, err = process.communicate(timeout=20)
            if process.returncode:
                raise RuntimeError(f'supervisor failed: {err}')
            process = None
            result = json.loads(out)
            if serve:
                assert result['reason'] == 'idle_timeout' and result['agents'][0]['state'] == 'completed', result
            else:
                assert result['reason'] == 'review_required', result
            assert (work / 'report.txt').read_text() == 'Alpha: developers, low. Beta: operators, medium. Gamma: enterprises, high.'
            assert len(requests) == (4 if serve else 3)
            events = cli('logs', agent)
            assert sum(e['kind'] == 'action_finished' for e in events) == 2
            if serve:
                assert sum(e['kind'] == 'completion_accepted' for e in events) == 1
                assert sum(e['kind'] == 'review_feedback' for e in events) == 1
                assert sum(e['kind'] == 'dispatch_paused' for e in events) == 1
                assert sum(e['kind'] == 'dispatch_resumed' for e in events) == 1
            assert len(cli('calls', agent)) == (4 if serve else 3)
            print('PASS: supervisor restarted after a kill, honored both approvals, and produced the verified fixture report.')
    finally:
        if process is not None and process.poll() is None:
            process.kill()
            process.communicate(timeout=5)
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == '__main__':
    main()
