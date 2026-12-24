"""Loopback-only UI and JSON API. No endpoint accepts credentials or paths."""
import logging
import threading
from contextlib import asynccontextmanager
from typing import Literal

from fastapi import FastAPI, Header, Request
from fastapi.exceptions import RequestValidationError
from fastapi.responses import FileResponse, JSONResponse, Response
from pydantic import BaseModel, ConfigDict
from starlette.middleware.trustedhost import TrustedHostMiddleware

import agent_api
from engine import Conflict, Factory, LIMIT
from learning import learn
from releases import ROOT, candidate, read_example


class Body(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)


class Submission(Body):
    base: int | None = None
    example: Literal["gitlab", "s3", "empty"] | None = None
    payload: dict | None = None
    mode: Literal["ask", "auto"] = "ask"
    header: str | None = None


class Training(Body):
    session: str
    turns: str | None = None
    sample: dict | None = None


class Approval(Training):
    approval: str


class Decision(Body):
    action: Literal["once", "always", "stop"]


class Base(Body):
    base: int


class Revision(Base):
    header: str
    exclude_bots: bool


def error(status, msg):
    return JSONResponse({"detail": msg}, status_code=status)


def create_app(root, demo=False):
    factory = Factory(root)
    stopping = threading.Event()

    def loop():
        while not stopping.is_set():
            try:
                if not factory.tick():
                    stopping.wait(0.4)
            except Exception:
                logging.exception("Ошибка исполнителя")
                stopping.wait(2)

    @asynccontextmanager
    async def lifespan(app):
        with factory.worker():
            if demo and not factory.state()["runs"]:
                factory.enqueue(read_example("gitlab"), event_key="demo")
                factory.tick()
            thread = threading.Thread(target=loop, name="fabric-worker")
            thread.start()
            try:
                yield
            finally:
                stopping.set()
                thread.join()

    app = FastAPI(title="Agent Fabric", lifespan=lifespan, docs_url=None, redoc_url=None)
    app.add_middleware(TrustedHostMiddleware, allowed_hosts=["127.0.0.1", "localhost"])

    @app.middleware("http")
    async def local_only(request: Request, call_next):
        origin = request.headers.get("origin")
        if origin and origin != "http://" + request.headers.get("host", ""):
            return error(403, "Только запросы из локальной консоли")
        if request.method == "POST":
            if request.headers.get("content-type","").split(";")[0].lower() != "application/json":
                return error(415, "Ожидается application/json")
            size = request.headers.get("content-length", "")
            if not size.isdecimal() or len(size) > 9 or int(size) > LIMIT + 2048:
                return error(413, "Максимальный размер запроса 12 МиБ")
        response = await call_next(request)
        response.headers["Cache-Control"] = "no-store"
        response.headers["X-Content-Type-Options"] = "nosniff"
        response.headers["Content-Security-Policy"] = (
            "default-src 'self'; style-src 'self' 'unsafe-inline'; "
            "img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'")
        return response

    @app.exception_handler(ValueError)
    async def invalid(request, exc):
        return error(409 if isinstance(exc, Conflict) else 400, str(exc))

    @app.exception_handler(KeyError)
    async def absent(request, exc):
        return error(404, exc.args[0])

    @app.exception_handler(RequestValidationError)
    async def invalid_body(request, exc):
        return error(422, "Проверьте поля и формат JSON")

    @app.get("/api/state")
    def state():
        return factory.state()

    @app.get("/api/examples/{name}")
    def example(name: Literal["gitlab", "s3", "empty"]):
        return JSONResponse(read_example(name), headers={"Content-Disposition": f'attachment; filename="{name}.json"'})

    @app.post("/api/runs")
    def enqueue(body: Submission, idempotency_key: str | None = Header(None)):
        if (body.payload is None) == (body.example is None):
            raise ValueError("Укажите один источник данных")
        payload = read_example(body.example) if body.example else body.payload
        key = "api:" + idempotency_key if idempotency_key else None
        return {"id": factory.enqueue(payload, body.mode, body.header, key, base=body.base)}

    @app.post("/api/runs/{rid}/decision")
    def decide(rid: str, body: Decision):
        return factory.decide(rid, body.action)

    @app.post("/api/runs/{rid}/retry")
    def retry(rid: str):
        factory.retry(rid)
        return {"id": rid}

    @app.post("/api/runs/{rid}/replay")
    def replay(rid: str):
        return {"id": factory.enqueue(None, parent=rid)}

    @app.post("/api/learning/preview")
    def preview(body: Training):
        return learn(factory, body.session, turns=body.turns, sample=body.sample)

    @app.post("/api/learning/apply")
    def apply_training(body: Approval):
        return learn(factory, body.session, turns=body.turns, sample=body.sample,
                     approve=body.approval)

    @app.get("/api/examples/cli/session")
    def demo_session():
        return FileResponse(ROOT / "examples/cli-session.json", filename="cli-session.json")

    @app.post("/api/releases")
    def revise(body: Revision):
        manifest = candidate(body.exclude_bots, body.header)
        return {"version": factory.revise(body.base, manifest)}

    @app.post("/api/releases/{version}/activate")
    def activate(version: int, body: Base):
        return {"version": factory.revise(body.base, version=version)}

    @app.get("/api/runs/{rid}/task")
    def capture(rid: str):
        return JSONResponse(factory.capture(rid),
                            headers={"Content-Disposition": f'attachment; filename="task-{rid}.json"'})

    @app.get("/api/runs/{rid}/report")
    def report(rid: str):
        return Response(factory.report(rid),
                        media_type="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                        headers={"Content-Disposition": f'attachment; filename="weekly-{rid}.xlsx"'})

    @app.get("/")
    def home():
        return FileResponse(ROOT / "web/index.html")

    @app.get("/app.js")
    def script():
        return FileResponse(ROOT / "web/app.js", media_type="text/javascript")

    @app.get("/app.css")
    def style():
        return FileResponse(ROOT / "web/app.css")

    agent_api.attach(app, factory)
    return app
