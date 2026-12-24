"""Compile one supported, explicitly approved task into a versioned manifest."""
import hashlib
import json
import re
import sys
import unicodedata
from pathlib import Path

import openpyxl
import pipeline

ROOT = Path(__file__).parent.resolve()
TRACE = ["normalize", "calculate", "summarize", "workbook", "deliver"]
GRAPH = {
    "T": ["V"], "V": ["D", "F"], "D": ["X", "L", "E", "F"],
    "X": ["J", "F"], "L": ["J", "F"], "E": ["J", "F"],
    "J": ["S", "F"], "S": ["A", "F"], "F": [], "A": [],
}
DEFAULT_HEADER = "Длительность, ч"
EMPTY = "За выбранную неделю нет подходящих MR."


def encode(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, allow_nan=False,
                      separators=(",", ":")).encode()


def digest(data):
    return hashlib.sha256(data).hexdigest()


def read_example(name):
    if name not in ("gitlab", "s3", "empty", "task"):
        raise ValueError("Нет такого примера")
    return json.loads((ROOT / "examples" / f"{name}.json").read_bytes())


def clean_header(label):
    if not isinstance(label, str):
        raise ValueError("Укажите текстовый заголовок")
    label = unicodedata.normalize("NFKC", label).strip()
    if not 1 <= len(label) <= 64 or label[0] in "=+-@" or not label.isprintable():
        raise ValueError("Нужен заголовок длиной 1–64 символа без формул и управляющих знаков")
    return label


def check_units(label):
    if re.search(r"рабоч|трудозатрат|чел[. -]|минут|секунд|дн[яеией]|день|сут[оак]|недел|"
                 r"\b(мин|сек|д|с|мс|ms|s|m|work\w*|business|minutes?|min|seconds?|days?)\b",
                 label.casefold()):
        raise ValueError("Расчёт в календарных часах несовместим с единицами колонки")


def describe(exclude_bots, header):
    bots = "Исключаем ботов" if exclude_bots else "Учитываем ботов"
    return (f"{bots}. Убираем черновики и дубли по проекту и номеру MR. "
            f"«{header}» — календарные часы от первого коммита до слияния в UTC. "
            "Пропуски не входят в среднее. Неделя определяется по дате слияния.")


def runtime():
    return {"components": {name: digest((ROOT / name).read_bytes())
                            for name in ("pipeline.py", "releases.py", "engine.py")},
            "python": list(sys.version_info[:2]), "openpyxl": openpyxl.__version__}


def evaluate(payload, exclude_bots):
    return pipeline.calculate(pipeline.normalize(payload), exclude_bots)


def compile_task(task, sample):
    if (not isinstance(task, dict) or set(task) != {"agent","contract","trace","owner","expected"}
            or task["agent"] != "weekly-report" or task["contract"] != "mr_rows/v1"
            or task["trace"] != TRACE):
        raise ValueError("Поддерживается запись задачи weekly-report с контрактом mr_rows/v1")
    owner = task["owner"]
    if not isinstance(owner, dict) or set(owner) != {"exclude_bots", "header"} or type(owner["exclude_bots"]) is not bool:
        raise ValueError("Нужны правила владельца для ботов и колонки")
    header = clean_header(owner["header"])
    check_units(header)
    bots = owner["exclude_bots"]
    rows, metrics = evaluate(sample, bots)
    if metrics != task["expected"]:
        raise ValueError("Результат не совпал с контрольным примером владельца")
    # Independent reference, never derived from the candidate's output.
    expected = {"merged_count": 3 if bots else 4, "missing_duration_count": 1,
                "avg_hours": 6.0 if bots else 16 / 3}
    direct = evaluate(read_example("gitlab"), bots)
    if direct[1] != expected or direct != evaluate(read_example("s3"), bots):
        raise ValueError("Не пройдена сверка расчёта или двух источников")
    if evaluate(read_example("empty"), bots) != ([], {"merged_count": 0, "missing_duration_count": 0, "avg_hours": None}):
        raise ValueError("Неверная обработка пустой выборки")
    summary = pipeline.summarize(metrics) if rows else EMPTY
    pipeline.workbook(rows, metrics, summary, header)
    return dict(agent=task["agent"], contract=task["contract"], exclude_bots=bots,
                header=header, description=describe(bots, header), runtime=runtime(),
                graph=GRAPH, trace=TRACE, sample_hash=digest(encode(sample)),
                checks={"owner": metrics, "control": expected, "sources_equal": True, "empty": True})


def verify(manifest):
    if (manifest["description"] != describe(manifest["exclude_bots"], manifest["header"])
            or manifest["graph"] != GRAPH or manifest["runtime"] != runtime()):
        raise ValueError("Сборка или карточка шага устарела. Требуется повторная проверка выпуска")
    check_units(manifest["header"])


def candidate(bots, header):
    task = read_example("task")
    task["owner"] = dict(exclude_bots=bots, header=header)
    if not bots:
        task["expected"] = dict(merged_count=4, missing_duration_count=1, avg_hours=16 / 3)
    return compile_task(task, read_example("gitlab"))
