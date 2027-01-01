"""Synthetic loopback smoke test. Run after cargo build. Optional --browser needs Playwright."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.request import Request, build_opener, ProxyHandler

binary = Path(os.getenv('LINKLINK_BIN','target/debug/linklink')).resolve()
calls = []
class Model(BaseHTTPRequestHandler):
    def log_message(self,*args):
        pass

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        messages = data['messages']
        body = json.loads(messages[1]['content'])
        calls.append(body)
        assert "do-not-export" not in str(body)
        assert "secret-raw" not in str(body)
        if "trivial" in messages[0]["content"]:
            payload = {"transient":[{"index":body[0]['index'],"confidence":0.99,"reason":"generic_qa"}]}
        elif "Review whether" in messages[0]["content"]:
            payload = {}
        else:
            payload = {"title":"断线恢复经验","summary":"连接恢复时重新读取权威快照","category":"solution",
                       "quotes":[item["text"] for item in body]}
        self.send_response(200)
        self.send_header('Content-Type','text/event-stream')
        self.end_headers()
        chunk = {"choices":[{"delta":{"content":json.dumps(payload)}}]}
        self.wfile.write(("data: "+json.dumps(chunk)+"\n\ndata: [DONE]\n\n").encode())

def api(path='dreaming', **args):
    req = Request(base+path, json.dumps(args).encode() if args else None,
                  headers={'Content-Type':'application/json'})
    with build_opener(ProxyHandler({})).open(req,timeout=5) as r:
        return json.load(r)

def until(test):
    for _ in range(250):
        try:
            if test():
                return
        except OSError:
            pass
        time.sleep(.1)
    raise AssertionError("timeout: "+str(api()))

def mcp(tool, args, history=True):
    req = {'method':'tools/call','id':1,'jsonrpc':'2.0','params':{'name':tool,'arguments':args}}
    cmd = [binary,'mcp']+(['--history-only','--project','A'] if history else [])
    out = subprocess.check_output(cmd,input=json.dumps(req)+'\n',env=env,text=True,timeout=10)
    result = json.loads(out)['result']
    assert not result.get('isError'),result
    return result['content'][0]['text']

def ingest(sid,project,question,answer):
    for e in [dict(event='session_start',project=project,title=question),
              dict(event='user_prompt',content=question),dict(event='assistant_text',content=answer)]:
        api("ingest",session_id=sid,**e)

def browser():
    from playwright.sync_api import sync_playwright
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=shutil.which('chromium'),headless=True)
        page = browser.new_page(viewport={'width':1280,'height':800})
        errors = []
        page.on('pageerror',lambda exc:errors.append(str(exc)))
        page.goto(base.removesuffix('api/'))
        page.get_by_role('button',name='记忆整理').click()
        dialog = page.get_by_role('dialog',name='记忆整理')
        dialog.get_by_text('断线恢复经验',exact=True).first.wait_for()
        dialog.get_by_text('临时对话',exact=False).first.click()
        dialog.get_by_text('ephemeral 是什么意思？').first.wait_for()
        dialog.get_by_text('恢复并保留').first.click()
        dialog.get_by_text('标为临时').first.wait_for()
        dialog.get_by_text('整理设置').first.click()
        assert dialog.get_by_label('允许将已抽取').is_checked()
        page.set_viewport_size({'width':390,'height':740})
        assert dialog.evaluate('(e)=>e.scrollWidth<=e.clientWidth')
        dialog.get_by_text('主题知识').first.click()
        dialog.get_by_text('在图谱显示归纳节点').click()
        page.wait_for_timeout(450)
        assert not errors,errors
        browser.close()
        print('Chromium: topic / restore / settings / narrow view / graph OK')

with tempfile.TemporaryDirectory() as tmp:
    model = ThreadingHTTPServer(('127.0.0.1',0),Model)
    threading.Thread(target=model.serve_forever,daemon=True).start()
    import socket
    with socket.socket() as sock:
        sock.bind(('127.0.0.1',0))
        port = sock.getsockname()[1]
    env = {k:v for k,v in os.environ.items() if not k.startswith("LINKLINK_")}
    env.update(LINKLINK_DATA_DIR=tmp,LINKLINK_PORT=str(port))
    base = f'http://127.0.0.1:{port}/api/'
    Path(tmp,'config.toml').write_text(f'auto_check_updates=false\n[llm]\nbase_url="http://127.0.0.1:{model.server_port}/v1"\nmodel="mock"\napi_key="test"\n')
    def launch():
        daemon = subprocess.Popen([binary,'serve'],env=env,stdout=subprocess.DEVNULL)
        until(lambda: api('health'))
        return daemon
    proc=launch()
    try:
        ingest('word','A','ephemeral 是什么意思？','短暂的。')
        ingest('mix','A','ephemeral 是什么意思？','短暂的。')
        api('ingest',event='user_prompt',session_id='mix',content='TQ-4317 以后要用 pnpm')
        api('ingest',event='assistant_text',session_id='mix',content='可以')
        ingest('s1','A','掉线后补拉权威快照','已验证')
        ingest('s2','A','重新连接并恢复数据','已修复')
        ingest('s3','B','do-not-export secret-raw?', 'A generic answer')
        ingest('s4','A','如何计算矩形的面积？','长乘宽。')
        for sid,title,content in [('s1','重连处理','断线后刷新权威快照'),('s2','恢复数据','重新连接时补拉快照'),
                                  ('s3','重连处理','do-not-export'),('s1','重连处理','断线后刷新权威快照')]:
            api('memories',source_session_id=sid,kind='pitfall',tags=['sync'],project='B' if sid=='s3' else 'A',title=title,content=content)
        api(action="run")
        until(lambda: api()['pending']==0)
        assert not calls
        assert api()['processed']==7
        search=lambda **kw:json.loads(mcp('session_search',kw))
        assert search(query='ephemeral')['total_hits']==0
        assert search(query='ephemeral',quality='all')['total_hits']>=2
        assert search(quality='transient')['total_hits']==2
        hit=search(query='TQ-4317')['items'][0]
        assert hit['session_id']=='mix' and hit['offset']==2
        full=json.loads(mcp('session_read',{'session_id':'mix'}))
        assert full['items'][0]['quality']=='transient' and full['items'][2]['quality']=='retain'
        print('Default-off, mixed turns, literal ID, read-only MCP OK')
        prop=api()['proposals'][0]
        api(action='hide',id=prop['id'])
        assert prop['target'] not in str(api('graph'))
        assert prop['target'] not in mcp('memory_search',{'query':'重连处理'},False)
        assert prop['target'] in mcp('memory_search',{'query':'重连处理','include_hidden':True},False)
        api(action='restore',id=prop['id'])
        assert prop['target'] in str(api('graph'))
        opts=api()['settings']
        opts.update(memories=True,projects=['A'])
        api(action='settings',settings=opts)
        api(action='run')
        until(lambda: api()['pending']==0)
        report=api()
        assert report['progress']['failed']==0
        assert report['progress']['calls']==len(calls)
        assert len([c for c in calls if 'messages' in c[0]])==1
        assert len(report['insights'])==1
        insight=report['insights'][0]
        assert insight['project']=='A' and len(insight['evidence'])>=2
        assert 'insight' in str(search(query='断线恢复经验'))
        assert search(query='断线恢复经验',include_insights=False)['total_hits']==0
        assert search(query='断线恢复经验',kind='todo')['total_hits']==0
        assert all(e['session_id'] in ['s1','s2'] for e in insight['evidence'])
        api(action='run')
        time.sleep(.15)
        assert api()['insights']==report['insights'] and len(calls)==report['progress']['calls']
        assert search(query='断线恢复经验',mode='literal')['total_hits']==0
        assert '断线恢复经验' in mcp('memory_get',{'id':insight['id']},False)
        assert '断线恢复经验' in mcp('memory_search',{'query':'断线恢复经验'},False)
        proc.terminate()
        proc.wait()
        proc=launch()
        assert api()['insights']==report['insights']
        assert api()['progress']['calls']==len(calls)
        print('Review, graph, scoped mock, citations, persistence OK; calls',len(calls))
        if '--browser' in sys.argv:
            browser()
        api(action='pause')
        assert api()['progress']['paused']
        api(action='resume')
        assert not api()['progress']['paused']
        used=len(calls)
        opts['budget']=used
        api(action='settings',settings=opts)
        ingest('late','A','请问椭圆的周长如何计算？','可以用近似算法。')
        api(action='run')
        until(lambda: api()['processed']==8 and '预算' in api()['status'])
        assert len(calls)==used
        api(action='cancel')
        assert api()['progress']['paused']
        urlopen=build_opener(ProxyHandler({})).open
        payload = dict(base_url='http://127.0.0.1:1/v1', model='other')
        with urlopen(Request(base+'settings/llm',json.dumps(payload).encode(),{'Content-Type':'application/json'},method='PUT')) as response:
            assert response.status==200
        assert api()['settings']['memories'] is False
        assert not api()['settings']['projects']
        print('Pause, resume, cancellation, quota, provider revocation OK')
    finally:
        proc.terminate()
        proc.wait()
        model.shutdown()
