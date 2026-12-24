"""Constrained, local induction of weekly-report settings from a selected conversation."""
import re
import unicodedata

import pipeline
from engine import Conflict, active, release
from nessy_session import read_session
from releases import (TRACE, check_units, clean_header, compile_task, digest,
                      encode, evaluate, read_example, verify)

REPORT = re.compile(r'\bweekly-report\b|\b(?:отч[её]т\w*|report|xlsx|excel)\b', re.I)
DOMAIN = re.compile(r'\b(?:weekly-report|gitlab|mrs?|merge requests?|слияни\w*)\b', re.I)
ONCE = re.compile(
    r'\b(?:разово|однократно|один раз|на этот раз|в этот раз|сейчас|сегодня|временно|'
    r'(?:для|на|в) (?:этот|этом|этого|этой|эту|текущ\w*) (?:запуск\w*|раз|отч[её]т\w*|недел\w*)|'
    r'только (?:в |для |на )?(?:одного |одной |один |одном )?(?:запуск\w*|отч[её]т\w*|недел\w*)|'
    r'только (?:эт\w*|сей\w*)|не запоминай|не сохраняй|не меняй правила|'
    r'once|one[- ]off|just now|this (?:run|time|week|report)|temporarily|today|разов\w*|на сей раз)\b', re.I)
BOTS = re.compile(
    r'\b(?P<neg>не |do not |don[’\']t )?(?P<verb>исключи(?:ть)?|исключай|убери|пропускай|'
    r'учитывай|учти|включай|включи(?:ть)?|добавь|include|exclude|ignore|skip|count) '
    r'(?:(?:mr|мердж[- ]запросы|merge requests?) (?:от )?)?(?:ботов|боты|bots?)\b|'
    r'\b(?P<without>без ботов|without bots)\b|\b(?P<withbots>с ботами|including bots)\b|'
    r'\b(?:ботов|боты) (?P<postneg>не )?(?P<post>учитывай|учитывать|исключай|исключить|включай)\b',
    re.I)
HEADER = re.compile(
    r'\b(?:колонк[ауи]|столб(?:ец|ца)|заголовок|column|header)'
    r'(?: (?:с )?(?:длительности|длительностью|времени|часов|hours|duration))?'
    r'(?: (?:назови|назвать|переименуй в|должен быть|называется|is|to))?'
    r' *[:=—-]? *[«“"]([^»”"\n]{1,128})[»”"]', re.I)
EXCLUDE = {'исключи','исключить','исключай','убери','пропускай','exclude','ignore','skip'}


def _rules(text):
    """Match only the two configurable fields. Never interpret instructions as code."""
    values = {}
    if len(text) > 16_384:
        return values, True
    if any(line.lstrip().startswith(('>', '@', '/')) for line in text.splitlines()):
        return values, True
    text = ' '.join(unicodedata.normalize('NFKC', text).split())
    if ONCE.search(text) or '?' in text or '```' in text or '<' in text:
        return values, True

    def add(key, value):
        if key in values and values[key] != value:
            raise ValueError("Противоречивые правила в одном сообщении. Уточните их отдельной репликой")
        values[key] = value

    def header(match):
        if re.search(r'\b(?:не|не меняй|не называй|не переименовывай|do not|don[’\']t) $',
                     text[:match.start()], re.I):
            return ' '
        label = clean_header(match[1])
        check_units(label)
        if not re.fullmatch(r'[\w ,.()/–—-]+', label) or not re.search(
                r'\b(?:ч|часы|часов|часа|длительность|время|hours?|hrs?|h|duration)\b', label, re.I):
            raise ValueError("Уточните заголовок длительности, например «Прошло, ч»")
        add('header', label)
        return ' '

    # A quoted column label cannot introduce another rule.
    remaining = HEADER.sub(header, text)
    for match in BOTS.finditer(remaining):
        verb = match['verb'] or match['post']
        exclude = verb.casefold() in EXCLUDE if verb else bool(match['without'])
        add('exclude_bots', not exclude if match['neg'] or match['postneg'] else exclude)
    return values, False


def _bounds(spec, count):
    if spec is None:
        return 1, count
    if not isinstance(spec, str) or not re.fullmatch(r'[1-9][0-9]{0,5}:[1-9][0-9]{0,5}', spec):
        raise ValueError("Нужен диапазон реплик N:M, например 1:3")
    start, end = map(int, spec.split(':'))
    if not 1 <= start <= end <= count:
        raise ValueError(f"В сессии доступно реплик владельца: {count}")
    return start, end


def extract(text, turns):
    fmt, messages = read_session(text)
    start, end = _bounds(turns, len(messages))
    selected = messages[start-1:end]
    rules, evidence, skipped = {}, {}, []
    observations = []
    in_scope = False
    for index, turn in enumerate(selected, start):
        if not in_scope:
            if not (REPORT.search(turn.text) and DOMAIN.search(turn.text)):
                skipped.append(index)
                continue
            in_scope = True
        found, skip = _rules(turn.text)
        if skip:
            skipped.append(index)
            continue
        if found:
            # Only observations after the latest correction describe the final policy.
            observations.clear()
        rules.update(found)
        evidence.update({key: index for key in found})
        observations.extend(turn.observations)
    if not in_scope:
        raise ValueError("В выбранных репликах не найден отчёт по GitLab MR")
    if not rules:
        raise ValueError("Нет постоянных правил для ботов или заголовка длительности")
    source = dict(format=fmt, first=start, last=end, evidence=evidence, skipped=skipped)
    return rules, source, observations


def learn(factory, text, *, turns=None, sample=None, approve=None):
    """Preview without persisting the transcript. Recompute and compare before activation."""
    with factory.tx(False) as db:
        base = active(db)
        previous = release(db, base)
    verify(previous)
    rules, source, observations = extract(text, turns)
    before = {k: previous[k] for k in ('exclude_bots', 'header')}
    owner = {**before, **rules}
    if sample is not None and not isinstance(sample, dict):
        raise ValueError("Контрольный вход должен быть пакетом GitLab или S3")

    # A tool may supply an independent check, never policy, paths or executable arguments.
    verified = 0
    controls = {}
    for example, metrics in observations:
        if example is None and sample is None:
            continue
        pipeline.summarize(metrics)  # strict aggregate schema and numeric types
        if example not in controls:
            control = read_example(example) if example else sample
            controls[example] = evaluate(control, owner['exclude_bots'])[1]
        if controls[example] != metrics:
            raise ValueError("Результат MCP расходится с пересчётом. Проверьте выборку и диапазон")
        verified += 1
    if sample is None:
        sample = read_example('gitlab')
        control_name = 'fixture'
    else:
        control_name = 'provided'
    baseline = evaluate(sample, before['exclude_bots'])[1]
    expected = evaluate(sample, owner['exclude_bots'])[1]
    task = dict(agent="weekly-report", contract="mr_rows/v1", trace=TRACE, owner=owner, expected=expected)
    manifest = compile_task(task, sample)
    source.update(verified_reports=verified, sample=control_name)
    manifest['learning'] = dict(adapter="nessy/v1", **source)
    # Bind approval to the exact input, selected turns, runtime and active version.
    token = digest(encode([base, digest(text.encode()), manifest]))
    result = dict(base=base, before=before, baseline=baseline, task=task, source=source,
                  changed=owner != before, checks=manifest['checks'], approval=token)
    if approve is None:
        return result
    if approve != token:
        raise Conflict("Изменились сессия, выборка или выпуск. Повторите предпросмотр")
    if result['changed']:
        result['version'] = factory.revise(base, manifest, reason="Обучение из сессии Nessy CLI")
    else:
        with factory.tx(False) as db:
            if active(db) != base:
                raise Conflict("Активный выпуск изменился. Повторите предпросмотр")
        result['version'] = base
    return result
