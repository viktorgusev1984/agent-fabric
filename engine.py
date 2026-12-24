"""One local owner, one background worker, many API/CLI clients."""
import json
import logging
import os
import sqlite3
import tempfile
import uuid
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pipeline
from releases import (EMPTY, candidate, check_units, clean_header, digest, encode,
                      read_example, verify)

LIMIT = 12 * 1024 * 1024
TARGETS = ("workspace", "archive")
log = logging.getLogger("fabric")


class Conflict(ValueError):
    pass


def now():
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds")


def event(run, step, message, status=None):
    run["step"] = step
    run["updated_at"] = now()
    run["events"].append(dict(step=step, at=run["updated_at"], message=message))
    if status:
        run["status"] = status


def stop(run, message, status="stopped"):
    run.update(error=message, deadline=None)
    event(run, "F", message, status)


def load(db, rid):
    row = db.execute("SELECT doc FROM runs WHERE id=?", (rid,)).fetchone()
    if not row:
        raise KeyError("Запуск не найден")
    return json.loads(row[0])


def put(db, run):
    db.execute("UPDATE runs SET doc=?,status=? WHERE id=?",
               (encode(run), run["status"], run["id"]))


def active(db):
    return db.execute("SELECT version FROM current").fetchone()[0]


def release(db, version):
    row = db.execute("SELECT manifest,signature FROM releases WHERE version=?", (version,)).fetchone()
    if not row:
        raise KeyError("Выпуск не найден")
    if digest(row[0]) != row[1]:
        raise Conflict("Нарушена целостность выпуска")
    return json.loads(row[0])


def publish(db, manifest, reason):
    verify(manifest)
    signature = digest(encode(manifest))
    db.execute("INSERT OR IGNORE INTO releases(signature,manifest,created,reason) VALUES(?,?,?,?)",
               (signature, encode(manifest), now(), reason))
    version = db.execute("SELECT version FROM releases WHERE signature=?", (signature,)).fetchone()[0]
    db.execute("INSERT OR REPLACE INTO current VALUES(1,?)", (version,))
    return version


def snapshot(db, run):
    raw = db.execute("SELECT raw FROM runs WHERE id=?", (run["id"],)).fetchone()[0]
    if digest(raw) != run["input_hash"]:
        raise Conflict("Изменился закреплённый вход")
    return json.loads(raw)


def content(db, run):
    data = db.execute("SELECT output FROM runs WHERE id=?", (run["id"],)).fetchone()[0]
    if not data or digest(data) != run["output_hash"]:
        raise Conflict("Нет подтверждённой копии отчёта")
    return data


def write_once(path, data):
    """Atomic no-clobber publication. A crash before the receipt is recoverable."""
    path.parent.mkdir(parents=True, exist_ok=True)
    if not path.exists():
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as tmp:
            name = tmp.name
            try:
                tmp.write(data)
                tmp.flush()
                os.fsync(tmp.fileno())
                try:
                    os.link(name, path)
                except FileExistsError:
                    pass
            finally:
                os.unlink(name)
    if path.is_symlink() or path.stat().st_size != len(data) or digest(path.read_bytes()) != digest(data):
        raise Conflict("Конфликт содержимого. Файл не заменён")


class Factory:
    def __init__(self, root):
        self.root = Path(root).resolve()
        self.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.db = self.root / "fabric.db"
        with self.tx() as db:
            db.executescript("""
                PRAGMA journal_mode=WAL;
                CREATE TABLE IF NOT EXISTS releases(
                  version INTEGER PRIMARY KEY, signature TEXT UNIQUE, manifest BLOB, created TEXT, reason TEXT
                );
                CREATE TABLE IF NOT EXISTS current(id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER);
                CREATE TABLE IF NOT EXISTS runs(
                  id TEXT PRIMARY KEY, status TEXT, doc BLOB, raw BLOB, output BLOB,
                  checkpoint BLOB, event_key TEXT UNIQUE, request_hash TEXT
                );
                CREATE INDEX IF NOT EXISTS run_status ON runs(status);
            """)
        with self.tx() as db:
            if not db.execute("SELECT 1 FROM current").fetchone():
                publish(db, candidate(True, read_example("task")["owner"]["header"]), "Контрольная задача владельца")

    @contextmanager
    def tx(self, write=True):
        db = sqlite3.connect(self.db, timeout=15, isolation_level=None)
        try:
            db.execute("BEGIN IMMEDIATE" if write else "BEGIN")
            yield db
            db.commit()
        finally:
            db.close()

    def state(self):
        with self.tx(False) as db:
            releases = [dict(json.loads(m), version=v, reason=r, created_at=t)
                        for v, m, r, t in db.execute("SELECT version,manifest,reason,created FROM releases ORDER BY version DESC")]
            runs = [json.loads(row[0]) for row in db.execute("SELECT doc FROM runs ORDER BY rowid DESC")]
            return dict(active=active(db), releases=releases, runs=runs)

    def capture(self, rid):
        """Export a task without promoting one-time corrections or copying private inputs."""
        with self.tx(False) as db:
            run = load(db, rid)
            if run["status"] != "done":
                raise Conflict("Только завершённый запуск можно использовать для сборки")
            m = release(db, run["version"])
            verify(m)
            content(db, run)
            return dict(agent=m["agent"], contract=m["contract"], trace=m["trace"],
                        owner=dict(header=m["header"], exclude_bots=m["exclude_bots"]),
                        expected=run["metrics"])

    def revise(self, base, manifest=None, version=None, reason="Правила владельца"):
        with self.tx() as db:
            if base != active(db):
                raise Conflict("Активный выпуск изменился. Обновите страницу")
            if version is not None:
                verify(release(db, version))
                db.execute("UPDATE current SET version=?", (version,))
                return version
            return publish(db, manifest, reason)

    def enqueue(self, payload, mode="ask", header=None, event_key=None, parent=None, base=None):
        if mode not in ("auto", "ask"):
            raise ValueError("Неизвестный режим")
        with self.tx() as db:
            version = active(db)
            if base is not None and version != base:
                raise Conflict("Выпуск изменился. Обновите параметры запуска")
            if parent:
                old = load(db, parent)
                payload, version, header, mode = snapshot(db, old), old["version"], old["header"], old["mode"]
            if not isinstance(payload, dict) or payload.get("source") not in ("s3", "gitlab"):
                raise ValueError("Выберите пакет gitlab или s3")
            if not isinstance(payload.get("period"), str) or len(payload["period"]) > 12:
                raise ValueError("Ожидается период в формате 2026-W51")
            raw = encode(payload)
            if len(raw) > LIMIT:
                raise ValueError("Пакет превышает лимит 12 МиБ")
            request = digest(encode([digest(raw), header, mode]))
            if event_key is not None:
                if not 1 <= len(event_key) <= 128:
                    raise ValueError("Неверная длина ключа события")
                prev = db.execute("SELECT id,request_hash FROM runs WHERE event_key=?", (event_key,)).fetchone()
                if prev:
                    if prev[1] != request:
                        raise Conflict("Ключ события уже занят другим запросом")
                    return prev[0]
            manifest = release(db, version)
            verify(manifest)
            rid = uuid.uuid4().hex[:12]
            run = dict(id=rid, parent=parent, version=version, mode=mode,
                       header=clean_header(header if header is not None else manifest["header"]),
                       input_hash=digest(raw), output_hash=None, size=None, created_at=now(),
                       source=payload["source"], period=payload["period"], metrics=None,
                       summary=None, error=None, deadline=None, deliveries=[], events=[], decision=None)
            event(run, "T", "Закреплены вход и выпуск" + (f" • повтор {parent}" if parent else ""), "queued")
            db.execute("INSERT INTO runs(id,status,doc,raw,event_key,request_hash) VALUES(?,?,?,?,?,?)",
                       (rid, "queued", encode(run), raw, event_key, request))
            return rid

    def decide(self, rid, action):
        if action not in ("once", "always", "stop"):
            raise ValueError("Неизвестное действие")
        with self.tx() as db:
            run = load(db, rid)
            if run["decision"]:
                if run["decision"]["action"] == action:
                    return run["decision"]
                raise Conflict("Решение уже принято")
            if run["status"] != "waiting":
                raise Conflict("Нет ожидающего решения")
            if now() >= run["deadline"]:
                stop(run, "Срок решения истёк")
                put(db, run)
            else:
                manifest = release(db, run["version"])
                decision = dict(action=action, at=now(), input_hash=run["input_hash"],
                                version=run["version"], header=run["header"])
                if action == "stop":
                    stop(run, "Владелец остановил выпуск отчёта")
                else:
                    verify(manifest)
                    snapshot(db, run)
                    check_units(run["header"])
                    message = "Владелец разрешил эту колонку для текущего запуска"
                    if action == "always":
                        if active(db) != run["version"]:
                            raise Conflict("Выпуск изменился. Доступно только разовое разрешение")
                        next_manifest = candidate(manifest["exclude_bots"], run["header"])
                        decision["published"] = publish(db, next_manifest, "Владелец подтвердил колонку в " + rid)
                        message += f". Для будущих запусков активирован выпуск {decision['published']}"
                    run["deadline"] = None
                    event(run, "X", message, "queued")
                run["decision"] = decision
                put(db, run)
                return decision
        raise Conflict("Срок решения истёк")

    def retry(self, rid):
        with self.tx() as db:
            run = load(db, rid)
            if run["status"] != "partial":
                raise Conflict("Нет незавершённых доставок")
            content(db, run)
            run["error"] = None
            event(run, "S", "Повтор только незавершённых доставок", "queued")
            put(db, run)

    def report(self, rid):
        with self.tx(False) as db:
            return content(db, load(db, rid))

    @contextmanager
    def worker(self):
        # The OS releases this lock even when the process dies during delivery.
        import fcntl
        with (self.root / "worker.lock").open("a") as lock:
            try:
                fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                raise Conflict("Исполнитель уже запущен для этой рабочей папки") from None
            with self.tx() as db:
                for doc, in db.execute("SELECT doc FROM runs WHERE status='running'").fetchall():
                    run = json.loads(doc)
                    event(run, run["step"], "Восстановление с последней контрольной точки", "queued")
                    put(db, run)
            yield self

    def tick(self):
        with self.tx() as db:
            for doc, in db.execute("SELECT doc FROM runs WHERE status='waiting'").fetchall():
                waiting = json.loads(doc)
                if waiting["deadline"] <= now():
                    stop(waiting, "Срок решения истёк")
                    put(db, waiting)
            row = db.execute("SELECT doc FROM runs WHERE status='queued' ORDER BY rowid LIMIT 1").fetchone()
            if not row:
                return False
            run = json.loads(row[0])
            run["status"] = "running"
            put(db, run)
        try:
            if not run["output_hash"] and not self.build(run):
                return True
            self.deliver(run)
        except Exception as exc:
            public = str(exc) if isinstance(exc, ValueError) else "Внутренняя ошибка обработки"
            log.warning("run=%s step=%s error=%s", run["id"], run["step"], type(exc).__name__)
            with self.tx() as db:
                stop(run, f"Шаг {run['step']}. {public}", "failed")
                put(db, run)
        return True

    def build(self, run):
        rid = run["id"]
        with self.tx() as db:
            manifest = release(db, run["version"])
            verify(manifest)
            payload = snapshot(db, run)
            saved = db.execute("SELECT checkpoint FROM runs WHERE id=?", (rid,)).fetchone()[0]
            if not saved:
                event(run, "V", "Проверка схемы и полноты входа")
                put(db, run)
        if not saved:
            normalized = pipeline.normalize(payload)
            event(run, "D", "Строк до отбора • " + str(len(normalized)))
            rows, metrics = pipeline.calculate(normalized, manifest["exclude_bots"])
            run["metrics"] = metrics
            event(run, "L" if rows else "E", "Локальное резюме по агрегатам" if rows else EMPTY)
            run["summary"] = pipeline.summarize(metrics) if rows else EMPTY
            event(run, "X", "Проверка колонки до записи")
            with self.tx() as db:
                db.execute("UPDATE runs SET checkpoint=? WHERE id=?", (encode(rows), rid))
                if run["header"] != manifest["header"]:
                    check_units(run["header"])
                    if run["mode"] == "auto":
                        stop(run, "Незнакомая колонка. Автономный режим запрещает запись")
                    else:
                        run["deadline"] = (datetime.now(timezone.utc) + timedelta(hours=24)).isoformat(timespec="milliseconds")
                        event(run, "X", "Требуется подтверждение календарных часов", "waiting")
                put(db, run)
            if run["status"] != "running":
                return False
        else:
            rows = json.loads(saved)
        check_units(run["header"])
        if manifest["header"] != run["header"]:
            decision = run["decision"]
            if (not decision or decision["action"] not in ("once","always")
                    or any(decision[k] != run[k] for k in ("input_hash","version","header"))):
                raise Conflict("Нет действующего подтверждения для этой колонки")
        event(run, "J", "Сборка и проверка XLSX")
        data = pipeline.workbook(rows, run["metrics"], run["summary"], run["header"])
        run.update(output_hash=digest(data), size=len(data))
        event(run, "S", "Сохранён проверенный отчёт")
        with self.tx() as db:
            db.execute("UPDATE runs SET output=?,checkpoint=NULL WHERE id=?", (data, rid))
            put(db, run)
        return True

    def deliver(self, run):
        data = self.report(run["id"])
        receipts = {item["target"]: item for item in run["deliveries"]}
        for target in TARGETS:
            if receipts.get(target, {}).get("status") == "done":
                continue
            try:
                write_once(self.root / target / run["id"] / "weekly.xlsx", data)
                status, error = "done", None
            except (Conflict, OSError) as exc:
                status = "failed"
                error = str(exc) if isinstance(exc, Conflict) else "Не удалось подтвердить запись"
            receipts[target] = dict(target=target, status=status, error=error, at=now())
            run["deliveries"] = list(receipts.values())
            event(run, "S", target + " • " + (error or "контрольная сумма совпала"))
            with self.tx() as db:
                put(db, run)
        if any(r["status"] != "done" for r in run["deliveries"]):
            run["error"] = "Часть доставок не подтверждена"
            event(run, "S", run["error"], "partial")
        else:
            event(run, "A", "Обе копии подтверждены", "done")
        with self.tx() as db:
            put(db, run)
