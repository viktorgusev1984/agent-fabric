#!/usr/bin/env python3
"""CLI client and single-worker host for the local Agent Fabric MVP."""
import argparse
import json
import os
import sys
import time
from datetime import datetime, timedelta, timezone
from pathlib import Path

import agent_cli
from engine import Conflict, Factory, LIMIT, load
from releases import compile_task


def previous_week(when):
    return (when.astimezone(timezone.utc) - timedelta(days=7)).strftime("%G-W%V")


def read(path):
    with open(path, "rb") as stream:
        raw = stream.read(LIMIT + 1)
    if len(raw) > LIMIT:
        raise ValueError("Файл превышает лимит 12 МиБ")
    return json.loads(raw)


def options():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--home", default=os.environ.get("FABRIC_HOME", ".fabric"), type=Path)
    sub = p.add_subparsers(dest="command", required=True)
    agent_cli.commands(sub)
    serve = sub.add_parser("serve")
    serve.add_argument("--port", type=int, default=8765)
    serve.add_argument("--demo", action="store_true")
    sub.add_parser("state")
    sub.add_parser("capture", help="Export the task of a completed run").add_argument("id")
    sub.add_parser("drain", help="Process the queue once, without the web UI")
    training = sub.add_parser("learn", help="Preview or approve a weekly-report policy from a CLI session")
    training.add_argument("session", type=Path)
    training.add_argument("--turns", metavar="N:M", help="Inclusive owner turns, numbered from 1")
    training.add_argument("--sample", type=Path, help="Local GitLab or S3 snapshot")
    training.add_argument("--apply", metavar="SHA256", help="Approve the exact preview")
    learn = sub.add_parser("build", help="Validate and activate a recorded weekly-report task")
    learn.add_argument("task")
    learn.add_argument("sample")
    for name in ("run", "gitlab"):
        start = sub.add_parser(name)
        start.add_argument("--mode", choices=["ask","auto"], default="auto")
        start.add_argument("--header")
        start.add_argument("--key", help="Idempotency key for this event")
        if name == "run":
            start.add_argument("file")
        else:
            start.add_argument("--url", required=True)
            start.add_argument("--group", required=True)
            start.add_argument("--bot", action="append", type=int, default=[])
            start.add_argument("--period", default=previous_week(datetime.now(timezone.utc)))
    decide = sub.add_parser("decide")
    decide.add_argument("id")
    decide.add_argument("action", choices=["once","always","stop"])
    for name in ("replay", "retry"):
        sub.add_parser(name).add_argument("id")
    return p.parse_args()


def drain(f):
    with f.worker():
        while f.tick():
            pass


def output(result):
    print(json.dumps(result, ensure_ascii=False, indent=2))


def main(args):
    os.umask(0o077)
    cmd = args.command
    if cmd == "serve":
        import uvicorn
        from server import create_app
        uvicorn.run(create_app(args.home, args.demo), host="127.0.0.1", port=args.port,
                    proxy_headers=False, access_log=False)
        return 0
    f = Factory(args.home)
    if cmd in ("generate", "agents", "trial", "publish", "invoke"):
        output(agent_cli.dispatch(f, args))
        return 0
    if cmd == "state":
        output(f.state())
        return 0
    if cmd == "capture":
        output(f.capture(args.id))
        return 0
    if cmd == "drain":
        drain(f)
        return 0
    if cmd == "learn":
        from learning import learn
        with args.session.open("rb") as stream:
            raw = stream.read(LIMIT + 1)
        if len(raw) > LIMIT:
            raise ValueError("Сессия превышает 12 МиБ")
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError:
            raise ValueError("Нужен файл сессии в UTF-8") from None
        sample = read(args.sample) if args.sample else None
        if args.sample and not isinstance(sample, dict):
            raise ValueError("Нужен контрольный пакет JSON")
        output(learn(f, text, turns=args.turns, sample=sample, approve=args.apply))
        return 0
    if cmd == "build":
        base = f.state()["active"]
        manifest = compile_task(read(args.task), read(args.sample))
        version = f.revise(base, manifest, reason="Проверена запись задачи владельца")
        output(dict(version=version, **manifest))
        return 0
    if cmd in ("run","gitlab"):
        base = f.state()["active"]
        if cmd == "run":
            payload = read(args.file)
            key = args.key
        else:
            from gitlab_reader import fetch
            from releases import digest, encode
            payload = fetch(args.url, args.group, args.period, os.getenv("GITLAB_TOKEN",""), set(args.bot))
            # Cron redelivery after a lost response must not create another report.
            key = args.key or digest(encode([args.url, args.group, args.period, base]))
        rid = f.enqueue(payload, args.mode, args.header, "cli:" + key if key else None, base=base)
    elif cmd == "replay":
        rid = f.enqueue(None, parent=args.id)
    else:
        rid = args.id
        if cmd == "decide":
            f.decide(rid, args.action)
        else:
            f.retry(rid)
    end = time.monotonic() + 90
    while True:
        try:
            drain(f)
        except Conflict:
            # The serving worker already owns the queue.
            time.sleep(.25)
        with f.tx(False) as db:
            run = load(db, rid)
        if run["status"] not in ("queued","running") or time.monotonic() >= end:
            output(run)
            return 0 if run["status"] == "done" else 2
        time.sleep(.2)


if __name__ == "__main__":
    try:
        sys.exit(main(options()))
    except (ValueError, KeyError, OSError) as exc:
        sys.exit(str(exc))
