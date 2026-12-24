"""Read local CLI transcripts without executing recorded actions."""
from dataclasses import dataclass, field
import json

from engine import LIMIT

MAX_RECORDS = 100_000
REPORT_TOOLS = {"mcp__agent-fabric__start_report", "mcp__agent_fabric__start_report"}


@dataclass
class Turn:
    text: str
    observations: list = field(default_factory=list)
    tools: list[str] = field(default_factory=list)
    replies: list[str] = field(default_factory=list)


def _unique(items):
    result = dict(items)
    if len(result) != len(items):
        raise ValueError("Повтор поля JSON в сессии")
    return result


def _invalid_constant(_):
    raise ValueError("Недопустимое число JSON")


def _parse(text):
    return json.loads(text, object_pairs_hook=_unique, parse_constant=_invalid_constant)


def _read(text):
    """Distinguish an exported JSON object, an export stream and a native journal."""
    try:
        doc = _parse(text)
    except json.JSONDecodeError:
        records = []
        for n, line in enumerate(text.split('\n'), 1):
            if line.strip():
                try:
                    records.append(_parse(line))
                except ValueError:
                    raise ValueError(f"Ошибка JSONL в строке {n}") from None
                if len(records) > MAX_RECORDS:
                    raise ValueError("Слишком много записей в сессии")
    else:
        if isinstance(doc, dict) and 'messages' in doc:
            return 'json', doc.get('sessionId'), doc['messages']
        records = [doc]
    if not records or not isinstance(records[0], dict):
        raise ValueError("Нужен экспорт JSON, JSONL или журнал ChatRecord")
    if records[0].get('type') == 'session_metadata':
        return 'jsonl', records[0].get('sessionId'), records[1:]
    return 'journal', records[0].get('sessionId'), records


def _identifier(value):
    return isinstance(value, str) and 0 < len(value) <= 256


def _external(r):
    return any(r.get(k) is not None for k in (
        'agentId', 'agentRunId', 'externalInputKind', 'author', 'backgroundTurn',
    )) or r.get('isSidechain', False) is not False


def _chain(records):
    # A resumed recording can append to an earlier turn. Never merge siblings.
    nodes = {}
    tip = None
    for i, r in enumerate(records, 1):
        key = r.get('uuid')
        parent = r.get('parentUuid')
        if (not _identifier(key) or key in nodes or 'parentUuid' not in r
                or (parent is not None and (not _identifier(parent) or parent not in nodes))):
            raise ValueError(f"Нарушена цепочка uuid/parentUuid в записи {i}")
        nodes[key] = r
        if not _external(r):
            tip = key
    result = []
    while tip is not None:
        r = nodes[tip]
        if r.get('subtype') == 'session_clear':
            break
        result.append(r)
        tip = r['parentUuid']
    return result[::-1]


def _parts(r):
    message = r.get('message', {})
    if not isinstance(message, dict) or not isinstance(message.get('parts', []), list):
        raise ValueError("Неверная структура message.parts")
    return [p for p in message.get('parts', []) if isinstance(p, dict) and not p.get('thought')]


def _prompt(r):
    message = r.get('message')
    if not isinstance(message, dict) or message.get('role', 'user') != 'user':
        raise ValueError("Ожидается сообщение пользователя")
    payload = r.get('systemPayload')
    if payload is not None:
        if not isinstance(payload, dict) or 'mod' in payload:
            return ''
        # Do not fall back to expanded hook text if a projection exists.
        return payload.get('displayText') if isinstance(payload.get('displayText'), str) else ''
    if 'parts' in message:
        return '\n'.join(p['text'] for p in _parts(r)
                         if isinstance(p.get('text'), str) and not any(
                             k in p for k in ('functionCall', 'functionResponse', 'inlineData', 'fileData')))
    return message.get('content') if isinstance(message.get('content'), str) else ''


def _observe(turn, raw, args):
    """Only numeric checks from a successful Fabric call, never rules or input data."""
    if isinstance(raw, str) and len(raw) < 8192:
        try:
            raw = _parse(raw)
        except (ValueError, RecursionError):
            return
    if not isinstance(raw, dict) or raw.get('status') != 'done':
        return
    example = args.get('example') if isinstance(args, dict) else None
    if example not in ('gitlab', 's3', 'empty'):
        example = None
    metrics = raw.get('metrics')
    if isinstance(metrics, dict) and set(metrics) == {'merged_count','missing_duration_count','avg_hours'}:
        turn.observations.append((example, metrics))


def _export_tool(r, turn):
    tool = r.get('toolCall')
    if not isinstance(tool, dict) or tool.get('status') != 'completed':
        return
    title = tool.get('title')
    if not isinstance(title, str) or title.partition(':')[0] not in REPORT_TOOLS:
        return
    pieces = tool.get('content')
    if isinstance(pieces, list):
        for part in pieces:
            body = part.get('content') if isinstance(part, dict) else None
            if isinstance(body, dict) and body.get('type') == 'text':
                _observe(turn, body.get('text'), tool.get('rawInput'))


def _turns(records):
    turns = []
    current = None
    calls = {}
    rejected = {r['promptId'] for r in records if r.get('subtype') == 'input_rejected'
                and _identifier(r.get('promptId'))}
    for r in records:
        if r['type'] == 'user':
            current, calls = None, {}
            if (_external(r) or r.get('subtype') or r.get('provenance', 'real_user') != 'real_user'
                    or (_identifier(r.get('promptId')) and r['promptId'] in rejected)):
                continue
            text = _prompt(r)
            if text.strip():
                current = Turn(text)
                turns.append(current)
            continue
        if current is None or _external(r):
            continue
        if r['type'] == 'assistant':
            if r.get('provenance', 'assistant_output') != 'assistant_output':
                continue
            message = r.get('message')
            if not isinstance(message, dict) or message.get('role') == 'thinking':
                continue
            if 'parts' not in message and isinstance(message.get('content'), str):
                current.replies.append(message['content'])
            for p in _parts(r):
                call = p.get('functionCall')
                if isinstance(call, dict) and isinstance(call.get('name'), str):
                    current.tools.append(call['name'])
                elif set(p) == {'text'} and isinstance(p['text'], str):
                    current.replies.append(p['text'])
                if (isinstance(call, dict) and _identifier(call.get('id'))
                        and isinstance(call.get('name'), str) and call['name'] in REPORT_TOOLS):
                    calls[call['id']] = (call['name'], call.get('args'))
        elif r['type'] == 'tool_result':
            meta = r.get('toolCallResult', {})
            if not isinstance(meta, dict) or meta.get('error') or meta.get('status','success') != 'success':
                continue
            for p in _parts(r):
                fn = p.get('functionResponse')
                if not isinstance(fn, dict) or not _identifier(fn.get('id')):
                    continue
                call = calls.pop(fn['id'], None)
                response = fn.get('response')
                if call and call[0] == fn.get('name') and isinstance(response, dict) and 'error' not in response:
                    _observe(current, response.get('output', response), call[1])
        elif r['type'] == 'tool_call':
            tool = r.get('toolCall')
            if isinstance(tool, dict) and isinstance(tool.get('kind'), str):
                current.tools.append(tool['kind'])
            _export_tool(r, current)
    if not turns:
        raise ValueError("В сессии нет доступных сообщений владельца")
    return turns


def read_session(text):
    """Return user turns from one local session. Error messages never echo input."""
    try:
        if not isinstance(text, str) or len(text.encode()) > LIMIT:
            raise ValueError("Нужна текстовая сессия до 12 МиБ")
        fmt, session, records = _read(text.removeprefix('\ufeff'))
        if (not _identifier(session) or not isinstance(records, list)
                or not 1 <= len(records) <= MAX_RECORDS):
            raise ValueError("Нужна одна непустая сессия с sessionId")
        for r in records:
            if (not isinstance(r, dict) or r.get('type') not in
                    ('user','assistant','system','tool_call','tool_result')
                    or r.get('sessionId', None if fmt == 'journal' else session) != session):
                raise ValueError("Смешаны сессии или неизвестен тип записи")
        return fmt, _turns(_chain(records) if fmt == 'journal' else records)
    except (RecursionError, UnicodeError, OverflowError):
        raise ValueError("Повреждённая или слишком глубокая сессия") from None
