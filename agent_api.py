"""Loopback endpoints for the generated agent catalog."""
from fastapi.responses import FileResponse

from agent_catalog import Catalog
from agent_llm import parse_object
from agent_plan import Strict
from engine import Conflict
from releases import ROOT


class Preview(Strict):
    name: str
    session: str
    turns: str | None = None
    replies: bool = False


class Draft(Preview):
    fingerprint: str
    send: bool = False
    response: str | None = None


class Trial(Strict):
    inputs: dict | None = None
    send: bool = False


class Publish(Strict):
    approval: str


class Invoke(Strict):
    name: str
    expected: str
    inputs: dict
    send: bool = False


def attach(app, factory):
    catalog = Catalog(factory)

    @app.get('/agents')
    def home():
        return FileResponse(ROOT / 'web/agents.html')

    @app.get('/agents.js')
    def script():
        return FileResponse(ROOT / 'web/agents.js', media_type='text/javascript')

    @app.get('/api/agents')
    def agents():
        return catalog.list()

    @app.get('/api/agents/{pid}')
    def show(pid: str):
        return catalog.show(pid)

    @app.post('/api/agents/preview')
    def preview(body: Preview):
        return catalog.preview(body.name, body.session, body.turns, body.replies)

    @app.post('/api/agents/draft')
    def draft(body: Draft):
        review = preview(body)
        if body.fingerprint != review['fingerprint']:
            raise Conflict("Изменились данные, версия или провайдер. Повторите предпросмотр")
        if body.send == (body.response is not None):
            raise ValueError("Выберите один источник плана")
        if body.send:
            return catalog.draft(review, consent=body.fingerprint)
        return catalog.draft(review, response=parse_object(body.response))

    @app.post('/api/agents/{pid}/trial')
    def trial(pid: str, body: Trial):
        return catalog.trial(pid, body.inputs, body.send)

    @app.post('/api/agents/{pid}/publish')
    def publish(pid: str, body: Publish):
        return catalog.publish(pid, body.approval)

    @app.post('/api/agents/invoke')
    def invoke(body: Invoke):
        return catalog.run(body.name, body.inputs, body.send, body.expected)
