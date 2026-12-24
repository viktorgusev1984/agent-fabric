import json
import shutil
import socket
import subprocess
import tempfile
import threading
import time
import unittest
from http.client import HTTPConnection

import uvicorn

from releases import ROOT, digest
from server import create_app


class HTTP(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        s = socket.socket()
        self.addCleanup(s.close)
        s.bind(("127.0.0.1", 0))
        self.port = s.getsockname()[1]
        cfg = uvicorn.Config(create_app(tmp.name, demo=True), log_level="error", ws="none")
        server = uvicorn.Server(cfg)
        thread = threading.Thread(target=server.run, kwargs={"sockets":[s]},daemon=True)
        thread.start()
        self.addCleanup(thread.join, 5)
        self.addCleanup(setattr, server, "should_exit", True)
        deadline = time.monotonic() + 5
        while not server.started and time.monotonic() < deadline:
            time.sleep(.02)
        self.assertTrue(server.started)

    def call(self, path, body=None, code=200, **extra):
        client = HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            headers = {"Content-Type":"application/json","Origin":f"http://127.0.0.1:{self.port}", **extra}
            client.request("GET" if body is None else "POST", path,
                           None if body is None else json.dumps(body), headers)
            res = client.getresponse()
            raw = res.read()
            self.assertEqual(res.status, code, raw[:200])
            return json.loads(raw) if "application/json" in res.getheader("content-type","") else raw
        finally:
            client.close()

    def wait(self, rid, status):
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline:
            state = self.call("/api/state")
            run = next(r for r in state["runs"] if r["id"] == rid)
            if run["status"] == status:
                return run
            time.sleep(.06)
        self.fail(str(run))

    def test_decision_release_download_and_replay(self):
        for path in ("/", "/app.css", "/app.js"):
            self.assertGreater(len(self.call(path)), 500)
        body = {"base":1,"example":"s3","mode":"ask","header":"Прошло, ч"}
        params = {"Idempotency-Key": "once"}
        rid = self.call("/api/runs", body, **params)["id"]
        self.assertEqual(self.call("/api/runs", body, **params)["id"],rid)
        self.wait(rid, "waiting")
        path = "/api/runs/" + rid
        self.call(path+"/report",code=409)
        self.call(path+"/decision",{"action":"always"})
        self.call(path+"/decision",{"action":"stop"},code=409)
        run = self.wait(rid,"done")
        self.assertEqual(run["output_hash"],digest(self.call(path+"/report")))
        self.assertEqual(self.call(path+"/task")["expected"]["avg_hours"], 6)
        self.assertEqual(self.call("/api/state")["active"],2)
        self.call("/api/runs",body,code=409)
        self.call("/api/releases/1/activate",{"base":2})
        replay = self.call(path+"/replay",{})["id"]
        self.wait(replay,"waiting")
        self.call("/api/runs/"+replay+"/decision",{"action":"stop"})
        self.wait(replay, "stopped")
        self.assertEqual(self.call("/api/releases",{"base":1,"exclude_bots":False,"header":"Итого, ч"})["version"],3)
        new = self.call("/api/runs",{"payload":self.call("/api/examples/gitlab")})["id"]
        self.assertEqual(self.wait(new, "done")["metrics"]["merged_count"],4)

    def test_reject_cross_origin_and_invalid_requests(self):
        self.call("/api/runs",{},code=403, Origin="https://other.invalid")
        self.call("/api/runs",{},code=415, **{"Content-Type":"text/plain"})
        self.call("/api/runs",{"example":"gitlab","target":"/tmp"},code=422)
        self.call("/api/runs",{},code=400)
        self.call("/api/runs/unknown/task",code=404)
        self.call("/api/runs",{"example":"gitlab","header":"=42"},code=400)

    def test_cli_review_and_publish(self):
        session = json.dumps(self.call('/api/examples/cli/session'), ensure_ascii=False)
        before = self.call('/api/state')
        data = dict(session=session, turns="1:3")
        review = self.call('/api/learning/preview', data)
        self.assertEqual(self.call('/api/state'), before)
        self.assertEqual(review['source']['skipped'], [3])
        self.assertEqual(review['task']['expected']['merged_count'], 4)
        self.call('/api/learning/apply', data, code=422)
        self.call('/api/learning/preview', dict(session="/some/path"), code=400)
        self.call('/api/learning/preview', dict(session=session, path='/tmp'), code=422)
        data['approval'] = review['approval']
        self.call('/api/learning/apply', dict(data, turns='1:2'), code=409)
        self.assertEqual(self.call('/api/learning/apply', data)['version'], 2)
        self.call('/api/learning/apply', data, code=409)
        state = self.call('/api/state')
        self.assertEqual(state['releases'][0]['learning']['adapter'], 'cli/v1')
        self.assertNotIn('synthetic-weekly-report', json.dumps(state))
        rid = self.call('/api/runs', dict(example="s3", mode="auto"))['id']
        run = self.wait(rid, 'done')
        self.assertEqual(run['version'], 2)
        self.assertEqual(run['header'], 'Прошло, ч')
        self.assertEqual(run['metrics'], review['task']['expected'])

    @unittest.skipUnless(shutil.which("node"), "Node.js for view unit tests")
    def test_view_functions(self):
        rid = self.call("/api/runs",dict(example="empty",header="<draft>"))["id"]
        self.wait(rid,"waiting")
        state = self.call("/api/state")
        state['preview'] = self.call('/api/learning/preview',
                                     dict(session=json.dumps(self.call('/api/examples/cli/session'), ensure_ascii=False)))
        subprocess.run(["node", str(ROOT / "test_views.cjs")], input=json.dumps(state),
                       check=True, text=True, timeout=10)

    def test_agent_api(self):
        files = ROOT / 'examples/agents'
        self.assertIn(b'/agents.js', self.call('/agents'))
        self.assertIn(b'href="/agents"', self.call('/'))
        self.assertTrue(self.call('/agents.js'))
        body = dict(name='urgent',session=(files / 'tickets-session.json').read_text())
        preview = self.call('/api/agents/preview',body)
        self.assertEqual(preview['source']['skipped'],[3])
        draft = dict(**body, fingerprint=preview['fingerprint'])
        url = '/api/agents/draft'
        self.call(url,draft,code=400)
        draft['response'] = (files / 'tickets-plan.json').read_text()
        self.call(url,dict(**draft,send=True),code=400)
        self.call(url,dict(**draft,provider={'base':'https://example.test'}),code=422)
        self.call(url,dict(**draft,replies=True),code=409)
        doc = self.call(url,draft)
        pid = doc['id']
        path = '/api/agents/' + pid
        self.assertFalse(self.call(path)['active'])
        self.call(path+'/publish',dict(approval='wrong'),code=409)
        trial = self.call(path+'/trial',{})
        self.call(path+'/publish',dict(approval=trial['approval']))
        self.assertTrue(self.call('/api/agents')[0]['active'])
        args = dict(name='urgent',inputs=json.loads((files/'tickets-input.json').read_text()))
        self.call('/api/agents/invoke',args,code=422)
        result = self.call('/api/agents/invoke',dict(**args, expected=pid))
        self.assertEqual(result['result']['total'],3)
        self.call(url,draft,code=409)

    @unittest.skipUnless(shutil.which("node"), "Node.js for view unit tests")
    def test_agent_view(self):
        subprocess.run(["node", str(ROOT / 'test_agents.cjs'), str(self.port)],
                       check=True, timeout=12)
