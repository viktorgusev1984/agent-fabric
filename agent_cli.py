"""CLI commands for generated agents."""
from pathlib import Path

from agent_catalog import Catalog
from engine import LIMIT


def commands(sub):
    generate = sub.add_parser('generate', help='Draft an agent from a CLI session')
    generate.add_argument('name')
    generate.add_argument('session', type=Path)
    generate.add_argument('--turns', help='Owner turns N:M inclusive')
    generate.add_argument('--include-replies', action='store_true', help='Include visible assistant text')
    choice = generate.add_mutually_exclusive_group()
    choice.add_argument('--send', action='store_true', help='Send selected context to configured LLM')
    choice.add_argument('--response', type=Path, help='Use a JSON plan returned by your harness')
    sub.add_parser('agents', help='List generated plans').add_argument('id', nargs='?')
    trial = sub.add_parser('trial', help='Try an immutable plan before publishing')
    trial.add_argument('id')
    trial.add_argument('input', type=Path, nargs='?')
    trial.add_argument('--send', action='store_true')
    publish = sub.add_parser('publish', help='Activate the tested plan')
    publish.add_argument('id')
    publish.add_argument('--approve', required=True)
    invoke = sub.add_parser('invoke', help='Execute an active agent on new JSON inputs')
    invoke.add_argument('name')
    invoke.add_argument('input', type=Path)
    invoke.add_argument('--send', action='store_true')
    invoke.add_argument('--expected', help='Require this exact plan ID')


def _text(path):
    with path.open('rb') as f:
        raw = f.read(LIMIT+1)
    if len(raw) > LIMIT:
        raise ValueError("Файл превышает лимит 12 МиБ")
    try:
        return raw.decode('utf-8-sig')
    except UnicodeError:
        raise ValueError("Требуется UTF-8") from None


def dispatch(factory, args):
    from agent_llm import parse_object
    catalog = Catalog(factory)
    cmd = args.command
    if cmd == 'generate':
        review = catalog.preview(args.name, _text(args.session), args.turns, args.include_replies)
        if args.response:
            return catalog.draft(review, response=parse_object(_text(args.response)))
        if args.send:
            return catalog.draft(review, consent=review['fingerprint'])
        return review
    if cmd == 'agents':
        return catalog.show(args.id) if args.id else catalog.list()
    if cmd == 'trial':
        return catalog.trial(args.id, parse_object(_text(args.input)) if args.input else None, args.send)
    if cmd == 'publish':
        return catalog.publish(args.id, args.approve)
    return catalog.run(args.name, parse_object(_text(args.input)), args.send, args.expected)
