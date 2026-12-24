"""Local snapshots -> mr_rows/v1 -> calendar hours -> validated XLSX.

Source metadata and free-form MR text never enter the reporting contract.
"""
from __future__ import annotations

import hashlib
import json
import math
import re
from datetime import UTC, date, datetime
from io import BytesIO

from openpyxl import Workbook, load_workbook
from openpyxl.styles import Alignment, Font, PatternFill

FIELDS = {"project", "mr", "draft", "bot", "first", "merged"}
METRICS = {"merged_count", "missing_duration_count", "avg_hours"}
NO_DATA = "Нет данных"


def _require(condition, message):
    if not condition:
        raise ValueError(message)


def _count(value):
    return type(value) is int and 0 <= value < 10**15


def _identifier(value):
    return _count(value) and value > 0


def _instant(value):
    if value is None:
        return None
    if isinstance(value, str) and re.fullmatch(
        r"[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}"
        r"(?:\.[0-9]{1,6})?(?:Z|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])", value
    ):
        try:
            return datetime.fromisoformat(value).astimezone(UTC)
        except (ValueError, OverflowError):
            pass
    raise ValueError("Нужна дата ISO 8601 с часовым поясом или null")


def _gitlab(payload):
    bots, pages = payload.get("bot_ids"), payload.get("pages")
    _require(isinstance(bots, list) and all(map(_identifier, bots)), "Проверьте список ID ботов GitLab")
    bots = set(bots)
    _require(isinstance(pages, list) and 1 <= len(pages) <= 100, "GitLab ожидает от 1 до 100 страниц")
    for pos, page in enumerate(pages, start=1):
        error = f"Страница GitLab №{pos}"
        expected = pos + 1 if pos < len(pages) else None
        _require(isinstance(page, dict) and type(page.get("cursor")) is int
                 and page["cursor"] == pos and "next" in page
                 and type(page["next"]) is type(expected) and page["next"] == expected,
                 f"{error} — разрыв или повтор курсора")
        _require(isinstance(page.get("items"), list), f"{error} — нет массива items")
        for entry in page["items"]:
            _require(isinstance(entry, dict)
                     and {"project_id", "iid", "author", "draft", "first_commit_at", "merged_at"} <= entry.keys()
                     and isinstance(entry["author"], dict) and _identifier(entry["author"].get("id")),
                     f"{error} — неполные данные MR")
            yield dict(project=entry["project_id"], mr=entry["iid"], draft=entry["draft"],
                       bot=entry["author"]["id"] in bots, first=entry["first_commit_at"],
                       merged=entry["merged_at"])


def _reference(item):
    _require(isinstance(item, dict) and all(isinstance(item.get(k), str) and item[k].strip()
                                           for k in ("key", "version")), "Нет ключа или версии части выгрузки")
    return item["key"], item["version"]


def _unique_keys(pairs):
    result = dict(pairs)
    _require(len(result) == len(pairs), "Повтор поля JSON")
    return result


def _s3(payload):
    manifest, objects = payload.get("manifest"), payload.get("objects")
    _require(isinstance(manifest, dict) and manifest.get("contract") == "mr_rows/v1"
             and isinstance(manifest.get("version"), str) and manifest["version"].strip()
             and isinstance(manifest.get("parts"), list) and manifest["parts"]
             and isinstance(objects, list), "Неполный манифест S3 или неизвестная схема")
    index = {_reference(obj): obj.get("jsonl") for obj in objects}
    _require(len(index) == len(objects), "Дубликат версии объекта S3")
    seen = set()
    for pos, part in enumerate(manifest["parts"], start=1):
        error = f"Часть S3 №{pos}"
        key, version = _reference(part)
        _require(key not in seen, f"{error} — повтор ключа в манифесте")
        seen.add(key)
        body = index.get((key, version))
        _require(isinstance(body, str), f"{error} — нет закреплённой версии")
        try:
            raw = body.encode("utf-8")
        except UnicodeError:
            raise ValueError(f"{error} — некорректный UTF-8") from None
        _require(_count(part.get("size")) and len(raw) == part["size"], f"{error} — неверный размер")
        _require(hashlib.sha256(raw).hexdigest() == part.get("sha256"), f"{error} — не совпадает SHA-256")
        lines = body.splitlines()
        _require(_count(part.get("rows")) and len(lines) == part["rows"], f"{error} — неверное число строк")
        for number, line in enumerate(lines, start=1):
            try:
                yield json.loads(line, object_pairs_hook=_unique_keys)
            except (ValueError, RecursionError):
                raise ValueError(f"{error} — ошибка JSONL в строке {number}") from None


def _validate_row(row):
    _require(isinstance(row, dict) and row.keys() == FIELDS and _identifier(row["project"])
             and _identifier(row["mr"]) and type(row["draft"]) is bool and type(row["bot"]) is bool,
             "Нарушена схема mr_rows/v1")
    start, end = _instant(row["first"]), _instant(row["merged"])
    _require(not (start and end and start > end), "Первый коммит позже слияния")
    return start, end


def normalize(payload: dict) -> list[dict]:
    """Read the selected, complete snapshot. ISO weeks use the UTC merge date."""
    _require(isinstance(payload, dict) and payload.get("source") in ("gitlab", "s3"),
             "Неизвестный источник MR")
    period = payload.get("period")
    _require(isinstance(period, str) and re.fullmatch(r"[0-9]{4}-W[0-9]{2}", period),
             "Нужна ISO-неделя в формате ГГГГ-WНН")
    try:
        week = date.fromisoformat(period).isocalendar()[:2]
    except ValueError:
        raise ValueError("Такой ISO-недели нет") from None
    source = _gitlab if payload["source"] == "gitlab" else _s3
    rows = []
    for row in source(payload):
        start, end = _validate_row(row)
        if end and end.isocalendar()[:2] == week:
            rows.append(dict(row, first=start.isoformat() if start else None, merged=end.isoformat()))
    return rows


def _metrics(rows):
    hours = [row["hours"] for row in rows if row["hours"] is not None]
    return {"merged_count": len(rows), "missing_duration_count": len(rows) - len(hours),
            "avg_hours": math.fsum(hours) / len(hours) if hours else None}


def calculate(normalized: list, exclude_bots: bool = True) -> tuple[list, dict]:
    _require(isinstance(normalized, list) and type(exclude_bots) is bool, "Ошибка параметров расчёта")
    unique = {}
    for row in normalized:
        start, end = _validate_row(row)
        key = (row["project"], row["mr"])
        _require(key not in unique or unique[key][0] == row, "Противоречивые данные одного MR")
        unique[key] = (row, start, end)
    rows = []
    for (project, mr), (row, start, end) in sorted(unique.items()):
        if not end or row["draft"] or (exclude_bots and row["bot"]):
            continue
        rows.append(dict(project=project, mr=mr, first=row["first"], merged=row["merged"],
                         hours=(end - start).total_seconds() / 3600 if start else None))
    return rows, _metrics(rows)


def _number(value):
    return type(value) in (float, int) and 0 <= value < 10**15


def _validate_metrics(metrics):
    error = "Нарушен контракт агрегатов D → L"
    _require(isinstance(metrics, dict) and metrics.keys() == METRICS, error)
    count, missing, avg = metrics["merged_count"], metrics["missing_duration_count"], metrics["avg_hours"]
    _require(_count(count) and _count(missing) and missing <= count, error)
    _require(avg is None if count == missing else _number(avg), error)
    return count, missing, avg


def summarize(metrics: dict) -> str:
    """Strict D → L boundary. Empty and entirely unknown samples stay distinct."""
    count, missing, avg = _validate_metrics(metrics)
    if count == 0:
        return "За эту неделю подходящих MR нет."
    if count == missing:
        return "Время первого коммита неизвестно для всех MR. Среднее не рассчитано."
    value = f"{avg:.2f}".rstrip("0").rstrip(".").replace(".", ",")
    return f"В среднем до слияния прошло {value} ч. В расчёт вошло {count - missing} из {count} MR."


def _safe_text(value, limit):
    return (isinstance(value, str) and 0 < len(value) <= limit and value.isprintable()
            and value.strip() and not value.lstrip().startswith(("=", "+", "-", "@")))


def _verify(data, rows, metrics, summary, header):
    book = load_workbook(BytesIO(data), read_only=True)
    try:
        sheet = book.active
        values = sheet.iter_rows(values_only=True)
        for _ in range(3):
            next(values)
        total, _, avg, _, missing = next(values)
        expected = metrics["avg_hours"]
        _require(total == len(rows) and missing == metrics["missing_duration_count"]
                 and (avg == NO_DATA if expected is None else math.isclose(avg, expected))
                 and next(values)[0] == summary, "Ошибка сверки итогов XLSX")
        next(values)
        _require(next(values)[4] == header and sheet.max_row == len(rows) + 7, "Ошибка структуры XLSX")
        for source, output in zip(rows, values, strict=True):
            hours = source["hours"]
            _require(output[:4] == _fields(source) and
                     (output[4] == NO_DATA if hours is None else math.isclose(output[4], hours)),
                     "Ошибка сверки строк XLSX")
    finally:
        book.close()


def _fields(row):
    def utc(value):
        return _instant(value).strftime("%Y-%m-%d %H:%M:%S") if value else NO_DATA
    return row["project"], row["mr"], utc(row["first"]), utc(row["merged"])


def workbook(rows: list, metrics: dict, summary: str, header: str) -> bytes:
    """Render a self-contained, formula-free workbook. Check the saved bytes before release."""
    _require(_safe_text(header, 80) and _safe_text(summary, 300), "Недопустимый заголовок или текст XLSX")
    _validate_metrics(metrics)
    _require(isinstance(rows, list) and len(rows) <= 1_048_569, "Недопустимый размер таблицы")
    for row in rows:
        _require(isinstance(row, dict) and row.keys() == {"project", "mr", "first", "merged", "hours"}
                 and _identifier(row["project"]) and _identifier(row["mr"]), "Ошибка структуры строки XLSX")
        start, end = _instant(row["first"]), _instant(row["merged"])
        _require(end and (row["hours"] is None if not start else _number(row["hours"])
                          and row["hours"] == (end - start).total_seconds() / 3600),
                 "Ошибка длительности в строке XLSX")
    _require(_metrics(rows) == metrics, "Строки расходятся с итогами XLSX")

    book = Workbook()
    book.properties.creator = "Agent Factory"
    sheet = book.active
    sheet.title = "Слияния"
    sheet.sheet_view.showGridLines = False
    sheet.freeze_panes = "C8"
    sheet.sheet_properties.pageSetUpPr.fitToPage = True
    sheet.page_setup.orientation = "landscape"
    sheet.page_setup.fitToWidth = 1
    sheet.page_setup.fitToHeight = 0
    sheet.print_title_rows = "1:7"
    for col, width in zip("ABCDE", (15, 14, 26, 26, 29)):
        sheet.column_dimensions[col].width = width

    def put(address, value, bg, fg, size=11, bold=False, align="center"):
        cell = sheet[address]
        cell.value = value
        if isinstance(value, str):
            cell.data_type = "s"
        cell.font = Font(name="Calibri", size=size, bold=bold, color=fg)
        cell.fill = PatternFill("solid", fgColor=bg)
        cell.alignment = Alignment(horizontal=align, vertical="center", wrap_text=True)
        if type(value) is float:
            cell.number_format = '0.00'

    navy, teal, white, pale = "132E45", "006A65", "FFFFFF", "EBF5F4"
    for idx, height in enumerate([38, 24, 25, 32, 42, 8, 39], start=1):
        sheet.row_dimensions[idx].height = height
    if len(header) > 40:
        sheet.row_dimensions[7].height = 84
    for area in ("A1:E1", "A2:E2", "A3:B3", "A4:B4", "C3:D3", "C4:D4", "A5:E5"):
        sheet.merge_cells(area)
    title = "   GitLab   /   Еженедельный отчёт по слияниям"
    if rows:
        year, week, _ = _instant(rows[0]["merged"]).isocalendar()
        title += f"   /   {year}-W{week:02d}"
    put("A1", title, navy, white, 17, True, "left")
    put("A2", "    От первого коммита до слияния · календарные часы · время в UTC", navy, "BCD5DB", 10, False, "left")
    for col, label, key in [("A", "Слито MR", "merged_count"), ("C", "Среднее время, ч", "avg_hours"),
                            ("E", "Без длительности", "missing_duration_count")]:
        put(f"{col}3", label, pale, teal, 10, True)
        put(f"{col}4", NO_DATA if metrics[key] is None else metrics[key], pale, navy, 16, True)
    put("A5", summary, white, navy)
    for col, label in zip("ABCDE", ["ID проекта", "MR", "Первый коммит", "Слияние", header]):
        put(f"{col}7", label, teal, white, 11, True)
    for pos, row in enumerate(rows, start=8):
        sheet.row_dimensions[pos].height = 23
        for col, value in zip("ABCDE", (*_fields(row), row["hours"])):
            if value is None or value == NO_DATA:
                put(f"{col}{pos}", NO_DATA, "FFF2DE", "8A4B0B")
            else:
                put(f"{col}{pos}", value, white if pos % 2 == 0 else "F3F7FA", navy, 11, col == "E")
    if rows:
        sheet.auto_filter.ref = f"A7:E{len(rows) + 7}"
    dest = BytesIO()
    book.save(dest)
    data = dest.getvalue()
    _verify(data, rows, metrics, summary, header)
    return data
