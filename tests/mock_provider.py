import http.server, threading, subprocess, json, tempfile, pathlib
calls=[]
class Handler(http.server.BaseHTTPRequestHandler):
 def do_POST(self):
  payload=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
  calls.append(payload)
  data=json.dumps({'model':'fixture/selected','choices':[{'message':{'content':'hello from mock'},'finish_reason':'stop'}],'usage':{'total_tokens':9}}).encode()
  self.send_response(200); self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(data))); self.end_headers(); self.wfile.write(data)
 def log_message(self,*args): pass
server=http.server.HTTPServer(('127.0.0.1',0),Handler)
thread=threading.Thread(target=server.serve_forever,daemon=True);thread.start()
with tempfile.TemporaryDirectory() as d:
 root=pathlib.Path(d);(root/'work').mkdir(); binary=str(pathlib.Path(__file__).resolve().parents[1]/'target/debug/ollo'); db=str(root/'db')
 def cli(*args): return json.loads(subprocess.check_output([binary,'--db',db,*args],text=True))
 agent=cli('create','--workspace',str(root/'work'),'--objective','Make a report')['id']
 cli('configure',agent,'--endpoint',f'http://127.0.0.1:{server.server_port}/v1/chat/completions','--model','fixture/model','--max-calls','2')
 for prompt in ('first','second'):
  reply=cli('ask',agent,'--prompt',prompt)
  assert reply['reply']['model']=='fixture/selected'
 result=cli('calls',agent)
 assert len(result)==2 and result[1]['response']['usage']['total_tokens']==9
 assert len(calls)==2 and calls[1]['messages'][1]['content']=='first' and calls[1]['messages'][2]['content']=='hello from mock'
 print('mock HTTP: 2 model turns, conversation continuity, returned model and usage verified')
server.shutdown()
