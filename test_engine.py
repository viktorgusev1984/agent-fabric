from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import engine
from engine import Factory, Conflict, load, put
from fabric import previous_week
from releases import candidate, read_example, compile_task, digest


class Integration(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.f = Factory(self.root)

    def start(self, example="gitlab", **kw):
        rid = self.f.enqueue(read_example(example), **kw)
        with self.f.worker():
            self.assertTrue(self.f.tick())
        return rid

    def get(self, rid):
        with self.f.tx(False) as db:
            return load(db, rid)

    def test_event_and_replay_stay_pinned(self):
        value = read_example("gitlab")
        rid = self.start(event_key="weekly")
        self.assertEqual(self.f.enqueue(value, event_key="weekly"), rid)
        value["pages"][0]["items"][0]["draft"] = True
        with self.assertRaises(Conflict):
            self.f.enqueue(value, event_key="weekly")
        data = self.f.report(rid)
        self.f.revise(1, candidate(False,"Прошло, ч"))
        old = self.f.enqueue(None, parent=rid)
        self.f.tick()
        self.assertEqual(self.get(old)["version"], 1)
        self.assertEqual(self.get(old)["metrics"]["avg_hours"], 6)
        self.assertEqual(self.get(self.start())["metrics"]["merged_count"], 4)
        self.assertEqual(self.f.revise(2, version=1), 1)
        self.assertEqual(self.f.report(rid), data)
        self.assertEqual(self.get(rid)["output_hash"], digest(data))

    def test_capture_transfer_and_build_with_new_data(self):
        rid = self.start(header="Прошло, ч")
        with self.assertRaises(Conflict):
            self.f.capture(rid)
        self.f.decide(rid,"once")
        self.f.tick()
        task = self.f.capture(rid)
        self.assertNotEqual(task["owner"]["header"], "Прошло, ч")
        self.assertNotIn("pages", task)
        release = compile_task(task, read_example("gitlab"))
        clean = Factory(self.root / "other")
        self.assertEqual(clean.revise(1, release), 1)
        self.assertEqual(clean.revise(1, release), 1)
        payload = read_example("gitlab")
        payload["pages"][0]["items"][1]["draft"] = True
        clean.enqueue(payload)
        clean.tick()
        self.assertEqual(clean.state()["runs"][0]["metrics"]["avg_hours"], 4)

    def test_stale_rules_and_bad_example(self):
        m = candidate(False,"Прошло, ч")
        m["description"] = "Устаревший текст"
        with self.assertRaises(ValueError):
            self.f.revise(1, m)
        task = read_example("task")
        task["expected"]["avg_hours"] = 0
        with self.assertRaises(ValueError):
            compile_task(task, read_example("gitlab"))
        with self.assertRaises(Conflict):
            self.f.enqueue(read_example("gitlab"), base=2)
        self.assertEqual(self.f.state()["active"], 1)

    def test_onetime_resume_no_extra_calculation(self):
        rid = self.start("s3",header="Прошло, ч")
        self.assertEqual(self.get(rid)["status"], "waiting")
        with self.assertRaises(Conflict):
            self.f.report(rid)
        with patch("pipeline.calculate", side_effect=AssertionError):
            self.f.decide(rid,"once")
            self.f.tick()
        self.assertEqual(self.get(rid)["status"], "done")
        self.assertEqual(self.f.state()["active"], 1)
        copy = self.f.enqueue(None, parent=rid)
        self.f.tick()
        self.assertEqual(self.get(copy)["status"], "waiting")

    def test_concurrent_confirmation(self):
        rid = self.start(header="Прошло, ч")
        with ThreadPoolExecutor(4) as pool:
            responses = list(pool.map(lambda _: self.f.decide(rid,"always"), range(4)))
        self.assertTrue(all(r == responses[0] for r in responses))
        with self.assertRaises(Conflict):
            self.f.decide(rid, "stop")
        self.assertTrue(self.f.tick())
        self.assertFalse(self.f.tick())
        self.assertEqual(self.get(rid)["version"], 1)
        self.assertEqual(self.get(self.start())["version"], 2)
        self.assertEqual(len(self.f.state()["releases"]), 2)

    def test_expired_decision(self):
        rid = self.start(header="Прошло, ч")
        with self.f.tx() as db:
            run = load(db,rid)
            run["deadline"] = "2020-01-01"
            put(db,run)
        with self.assertRaises(Conflict):
            self.f.decide(rid,"once")
        self.assertEqual(self.get(rid)["status"],"stopped")

    def test_changed_input(self):
        rid = self.start(header="Прошло, ч")
        with self.f.tx() as db:
            db.execute("UPDATE runs SET raw=? WHERE id=?", (b"{}",rid))
        with self.assertRaises(Conflict):
            self.f.decide(rid,"once")

    def test_forbidden_units_and_auto_stop(self):
        for label in ("Рабочие часы", "Длительность, мин", "Время, дни"):
            rid = self.start(header=label)
            self.assertEqual(self.get(rid)["status"],"failed")
            with self.assertRaises(Conflict):
                self.f.decide(rid,"once")
        self.assertEqual(self.get(self.start(header="Прошло, ч", mode="auto"))["status"],"stopped")
        self.assertFalse((self.root / "workspace").exists())

    def test_partial_loss_and_retry_no_overwrite(self):
        real = engine.write_once
        def lose(path, data):
            real(path, data)
            if "archive" in path.parts:
                raise TimeoutError
        with patch("engine.write_once", side_effect=lose):
            rid = self.start()
        self.assertEqual(self.get(rid)["status"],"partial")
        file = self.root / "archive" / rid / "weekly.xlsx"
        inode = file.stat().st_ino
        data = self.f.report(rid)
        with patch("engine.write_once", wraps=real) as writer, patch("pipeline.workbook", side_effect=AssertionError):
            self.f.retry(rid)
            self.f.tick()
            self.assertEqual(writer.call_count,1)
        self.assertEqual(self.get(rid)["status"],"done")
        self.assertEqual(file.stat().st_ino,inode)
        self.assertEqual(data, file.read_bytes())
        with self.assertRaises(Conflict):
            real(file, b"wrong")
        self.assertEqual(data, file.read_bytes())

    def test_worker_recovery_after_process_loss(self):
        class Crash(BaseException):
            pass
        with self.f.worker():
            with self.assertRaises(Conflict):
                with self.f.worker():
                    pass
            rid = self.f.enqueue(read_example("empty"))
            with patch("engine.write_once",side_effect=Crash), self.assertRaises(Crash):
                self.f.tick()
        data = self.f.report(rid)
        other = Factory(self.root)
        with other.worker(), patch("pipeline.workbook", side_effect=AssertionError):
            other.tick()
        self.assertEqual(other.report(rid), data)
        self.assertEqual(self.get(rid)["status"], "done")
        self.assertNotIn("L",[e["step"] for e in self.get(rid)["events"]])

    def test_broken_input_no_output(self):
        payload = read_example("s3")
        payload["objects"].pop()
        rid = self.f.enqueue(payload)
        self.f.tick()
        self.assertEqual(self.get(rid)["status"], "failed")
        self.assertTrue(self.get(rid)["error"].startswith("Шаг V"))
        self.assertFalse(self.get(rid)["deliveries"])

    def test_period(self):
        self.assertEqual(previous_week(datetime.fromisoformat("2027-01-01T09:00:00+03:00")), "2026-W52")
