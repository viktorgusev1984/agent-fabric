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

    @unittest.skipUnless(shutil.which("node"), "Node.js for view unit tests")
    def test_view_functions(self):
        rid = self.call("/api/runs",dict(example="empty",header="<draft>"))["id"]
        self.wait(rid,"waiting")
        state = self.call("/api/state")
        subprocess.run(["node", str(ROOT / "test_views.cjs")], input=json.dumps(state),
                       check=True, text=True, timeout=10)
