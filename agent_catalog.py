"""Generated agents have their own revisions and never replace weekly-report."""
import json
import re
from time import monotonic

from agent_llm import Provider, check_secrets, prepare
from agent_plan import validate, execute
from engine import Conflict, now
from releases import digest, encode

SCHEMA = """
CREATE TABLE IF NOT EXISTS agent_plans (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, doc BLOB NOT NULL, created TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_heads (
  name TEXT PRIMARY KEY, revision INTEGER NOT NULL, plan_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_runs (
  id INTEGER PRIMARY KEY, plan_id TEXT NOT NULL, trial INTEGER NOT NULL,
  input_hash TEXT NOT NULL, result_hash TEXT NOT NULL, created TEXT NOT NULL,
  elapsed_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_run_plan ON agent_runs(plan_id, trial, id);
"""


def _name(name):
    if (not isinstance(name, str) or name == 'weekly-report'
            or not re.fullmatch('[a-z][a-z0-9-]{0,47}', name)):
        raise ValueError("Нужно уникальное имя агента из строчных латинских букв, цифр и дефиса")
    return name


def _head(db, name):
    return db.execute('SELECT revision,plan_id FROM agent_heads WHERE name=?',
                      (name,)).fetchone() or (0, None)


def _load(db, plan_id):
    row = db.execute('SELECT doc FROM agent_plans WHERE id=?', (plan_id,)).fetchone()
    if not row:
        raise KeyError("План не найден")
    if digest(row[0]) != plan_id:
        raise Conflict("Нарушена целостность плана")
    return json.loads(row[0])


def _provider():
    provider = Provider.configured()
    return provider.identity() if provider else None


class Catalog:
    def __init__(self, factory):
        self.factory = factory
        with factory.tx() as db:
            db.executescript(SCHEMA)

    def list(self):
        with self.factory.tx(False) as db:
            plans = db.execute("""SELECT p.id,p.name,p.doc,p.created,h.plan_id,h.revision
                                    FROM agent_plans p LEFT JOIN agent_heads h ON h.name=p.name
                                    ORDER BY p.rowid DESC""").fetchall()
            return [dict(id=pid, name=name, title=json.loads(raw)['plan']['name'],
                         active=pid == head, revision=revision or 0, created=created)
                    for pid,name,raw,created,head,revision in plans]

    def show(self, pid):
        with self.factory.tx(False) as db:
            doc = _load(db, pid)
            revision, head = _head(db, doc['name'])
            runs = db.execute("""SELECT id,trial,created,elapsed_ms,input_hash,result_hash
                                 FROM agent_runs WHERE plan_id=? ORDER BY id DESC LIMIT 10""",
                              (pid,)).fetchall()
        return dict(id=pid, **doc, active=pid == head, revision=revision,
                    runs=[dict(id=i, trial=bool(t), created=at, elapsed_ms=ms,
                               input_hash=ih, result_hash=rh) for i,t,at,ms,ih,rh in runs])

    def preview(self, name, session, turns=None, replies=False):
        _name(name)
        source, messages = prepare(session, turns, replies)
        with self.factory.tx(False) as db:
            revision, _ = _head(db, name)
        preview = dict(name=name, base=revision, source=source, messages=messages,
                       provider=_provider())
        return dict(**preview, fingerprint=digest(encode(preview)))

    def draft(self, preview, *, response=None, consent=None):
        """The caller constructs preview from the session; HTTP never accepts a model URL."""
        provider = Provider.configured()
        if response is None:
            if not provider:
                raise ValueError("Задайте FABRIC_LLM_BASE_URL и FABRIC_LLM_MODEL или импортируйте ответ модели")
            if consent != preview['fingerprint'] or provider.identity() != preview['provider']:
                raise Conflict("Проверьте фрагмент и адрес модели перед передачей")
            response = provider.generate(preview['messages'])
        elif consent is not None:
            raise ValueError("Выберите либо вызов LLM, либо готовый ответ")
        else:
            provider = None
        plan = validate(response, set(preview['source']['turns']))
        check_secrets(plan.model_dump())
        runtime = None
        if any(s.op == 'llm' for s in plan.steps):
            runtime = _provider()
            if not runtime:
                raise ValueError("Шагам llm нужен провайдер. Настройте его до импорта плана")
        name, base = preview['name'], preview['base']
        doc = dict(schema=1, name=name, base=base, source=preview['source'],
                   generator=provider.identity() if provider else 'harness',
                   runtime=runtime, plan=plan.model_dump())
        raw = encode(doc)
        pid = digest(raw)
        with self.factory.tx() as db:
            if _head(db, name)[0] != base:
                raise Conflict("Пока готовился план, изменилась активная версия")
            db.execute("INSERT OR IGNORE INTO agent_plans VALUES (?,?,?,?)", (pid, name, raw, now()))
        return self.show(pid)

    def _execute(self, pid, doc, inputs, send, trial):
        plan = validate(doc['plan'], set(doc['source']['turns']))
        model = None
        if doc['runtime']:
            if not send:
                raise ValueError("Подтвердите отправку данных шагов llm провайдеру")
            model = Provider.configured()
            if not model or model.identity() != doc['runtime']:
                raise Conflict("Изменился провайдер. Нужна повторная проверка плана")
        started = monotonic()
        result = execute(plan, inputs, model)
        elapsed = round((monotonic()-started)*1000)
        info = (pid, int(trial), digest(encode(inputs)), digest(encode(result['result'])))
        with self.factory.tx() as db:
            rid = db.execute("""INSERT INTO agent_runs
                (plan_id,trial,input_hash,result_hash,created,elapsed_ms)
                VALUES (?,?,?,?,?,?)""", (*info,now(),elapsed)).lastrowid
        if trial:
            result['approval'] = digest(encode([rid,*info]))
        return dict(id=pid, run=rid, elapsed_ms=elapsed, **result)

    def trial(self, pid, inputs=None, send=False):
        with self.factory.tx(False) as db:
            doc = _load(db, pid)
        if inputs is None:
            inputs = doc['plan']['example']
        return self._execute(pid, doc, inputs, send, True)

    def publish(self, pid, approval):
        with self.factory.tx() as db:
            doc = _load(db, pid)
            name = doc['name']
            revision, head = _head(db, name)
            last = db.execute("""SELECT id,plan_id,trial,input_hash,result_hash FROM agent_runs
                                 WHERE plan_id=? AND trial=1 ORDER BY id DESC LIMIT 1""", (pid,)).fetchone()
            if not last or digest(encode(last)) != approval:
                raise Conflict("Сначала проверьте результат последнего пробного запуска")
            if head == pid:
                return dict(id=pid, name=name, revision=revision)
            if revision != doc['base']:
                raise Conflict("Черновик устарел. Подготовьте новый план")
            if doc['runtime'] and _provider() != doc['runtime']:
                raise Conflict("Изменился провайдер LLM")
            db.execute("INSERT OR REPLACE INTO agent_heads VALUES(?,?,?)",(name, revision+1, pid))
        return dict(id=pid, name=name, revision=revision+1)

    def run(self, name, inputs, send=False, expected=None):
        with self.factory.tx(False) as db:
            revision, pid = _head(db, _name(name))
            if not pid:
                raise KeyError("У агента нет активной версии")
            if expected is not None and pid != expected:
                raise Conflict("Активная версия изменилась")
            doc = _load(db, pid)
        return dict(revision=revision, **self._execute(pid, doc, inputs, send, False))
