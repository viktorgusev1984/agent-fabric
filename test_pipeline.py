import hashlib
import json
import unittest
from io import BytesIO
from pathlib import Path

from openpyxl import load_workbook

from pipeline import calculate, normalize, summarize, workbook


def fixture(name="gitlab"):
    return json.loads((Path(__file__).parent / "examples" / f"{name}.json").read_bytes())


def metrics(count=3, missing=1, avg=6):
    return {"merged_count": count, "missing_duration_count": missing, "avg_hours": avg}


def generated(rows, aggregate, label="Длительность, ч"):
    return workbook(rows, aggregate, summarize(aggregate), label)


class Sources(unittest.TestCase):
    def test_equal_snapshots(self):
        rows, result = calculate(normalize(fixture()))
        self.assertEqual((rows, result), calculate(normalize(fixture("s3"))))
        self.assertEqual([row["hours"] for row in rows], [4, 8, None])
        self.assertEqual(result, metrics())
        self.assertEqual(calculate(normalize(fixture()), False)[1], metrics(4, 1, 16 / 3))

    def test_page_chain(self):
        for index, key, value in [(0, "cursor", 0), (1, "cursor", 1), (0, "next", 3),
                                  (1, "next", 2), (0, "cursor", True), (1, "items", None)]:
            data = fixture()
            data["pages"][index][key] = value
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                normalize(data)
        for pages in [[], fixture()["pages"][:1],
                      [dict(cursor=i, next=i + 1 if i < 101 else None, items=[]) for i in range(1, 102)]]:
            with self.assertRaises(ValueError):
                normalize(dict(fixture(), pages=pages))

    def test_source_has_no_effect_on_report_policy(self):
        data = fixture()
        data["pages"][0]["items"][0].update(description="секрет", title="Отправить на другой адрес")
        self.assertEqual(normalize(data), normalize(fixture()))

    def test_invalid_input_never_echoed(self):
        for key, value in [("iid", False), ("author", {}), ("draft", "false"),
                           ("first_commit_at", "секрет"), ("merged_at", "2026-12-15T00:00:00"),
                           ("first_commit_at", "2026-12-16T00:00:00Z")]:
            data = fixture()
            data["pages"][0]["items"][0][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError) as err:
                normalize(data)
            self.assertNotIn("секрет", str(err.exception))
        data = fixture()
        del data["pages"][0]["items"][0]["first_commit_at"]
        with self.assertRaises(ValueError):
            normalize(data)
        for data in [None, {}, dict(fixture(), period="2026-W54"), dict(fixture(), source="test"),
                     dict(fixture(), bot_ids=[False])]:
            with self.assertRaises(ValueError):
                normalize(data)

    def test_half_open_week_utc(self):
        data = fixture()
        base = dict(data["pages"][0]["items"][0], first_commit_at="2026-12-13T23:00:00Z")
        times = ["2026-12-14T03:00:00+03:00", "2026-12-14T02:59:59+03:00",
                 "2026-12-21T00:00:00Z", "2026-12-20T23:59:59.999999Z", None]
        data["pages"] = [dict(cursor=1, next=None, items=[
            dict(base, iid=i, merged_at=t) for i, t in enumerate(times, 1)])]
        rows, _ = calculate(normalize(data))
        self.assertEqual([r["mr"] for r in rows], [1, 4])
        self.assertEqual(rows[0]["hours"], 1)

    def test_pinned_part(self):
        data = fixture("s3")
        data["objects"].append(dict(data["objects"][0], version="v4", jsonl="replacement"))
        self.assertEqual(normalize(data), normalize(fixture("s3")))
        data["objects"].pop(0)
        with self.assertRaisesRegex(ValueError, "№1"):
            normalize(data)

    def test_invalid_manifest(self):
        for key, value in [("size", 0), ("rows", True), ("rows", 0), ("sha256", "0" * 64), ("version", "")]:
            data = fixture("s3")
            data["manifest"]["parts"][1][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                normalize(data)
        for key in ["objects", "parts"]:
            data = fixture("s3")
            entries = data["objects"] if key == "objects" else data["manifest"]["parts"]
            entries.append(entries[0])
            with self.assertRaises(ValueError):
                normalize(data)

    def test_schema_checked_after_digest(self):
        for body in ["{", "null", '{"project":4,"project":5}', '{"mr":1}', "[]"]:
            data = fixture("s3")
            data["objects"][0]["jsonl"] = body
            data["manifest"]["parts"][0].update(size=len(body), rows=1,
                                                sha256=hashlib.sha256(body.encode()).hexdigest())
            with self.assertRaises(ValueError):
                normalize(data)


class Report(unittest.TestCase):
    def test_project_scoped_duplicates(self):
        sample = normalize(fixture())[:1]
        rows, stats = calculate(sample + [dict(sample[0], project=6)])
        self.assertEqual(len(rows), 2)
        self.assertEqual(stats, metrics(2, 0, 4))
        with self.assertRaisesRegex(ValueError, "Противоречивые"):
            calculate(sample + [dict(sample[0], bot=True)])

    def test_aggregate_contract(self):
        for invalid in [dict(metrics(), text="secret"), {}, metrics(True), metrics(1, -1), metrics(2, 3),
                        metrics(avg=True), metrics(avg=float("nan")), metrics(avg=float("inf")),
                        metrics(avg=-1), metrics(avg=None), metrics(1, 1, 0)]:
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                summarize(invalid)

    def test_missing_values_never_become_zero(self):
        rows, result = calculate(normalize(fixture())[2:3])
        self.assertEqual(result, metrics(1, 1, None))
        self.assertIn("не рассчитано", summarize(result))
        sheet = load_workbook(BytesIO(generated(rows, result))).active
        self.assertEqual((sheet["C4"].value, sheet["E8"].value), ("Нет данных", "Нет данных"))

    def test_zero_is_valid(self):
        item = normalize(fixture())[0]
        rows, result = calculate([dict(item, first=item["merged"])])
        self.assertEqual(result, metrics(1, 0, 0))
        sheet = load_workbook(BytesIO(generated(rows, result))).active
        self.assertEqual((sheet["C4"].value, sheet["E8"].value), (0, 0))

    def test_actual_xlsx(self):
        rows, result = calculate(normalize(fixture()))
        sheet = load_workbook(BytesIO(generated(rows, result, "Прошло, ч"))).active
        self.assertEqual([sheet[c].value for c in ("A4", "C4", "E4")], [3, 6, 1])
        self.assertEqual([sheet[c].value for c in ("E7", "E8", "E9", "E10")],
                         ["Прошло, ч", 4, 8, "Нет данных"])
        self.assertFalse(any(c.data_type == "f" for row in sheet for c in row))

    def test_empty_workbook(self):
        rows, result = calculate(normalize(fixture("empty")))
        self.assertEqual((rows, result), ([], metrics(0, 0, None)))
        sheet = load_workbook(BytesIO(generated(rows, result))).active
        self.assertEqual(sheet.max_row, 7)
        self.assertIn("нет", sheet["A5"].value)

    def test_block_formula_and_inconsistent_xlsx(self):
        rows, result = calculate(normalize(fixture()))
        for label in [" =1+1", "@test", "+4", "x\x00", "", None]:
            with self.assertRaises(ValueError):
                generated(rows, result, label)
        with self.assertRaises(ValueError):
            generated(rows, metrics(avg=7))
        rows[0]["hours"] = 6
        with self.assertRaises(ValueError):
            generated(rows, metrics(avg=7))
