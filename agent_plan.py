"""A small typed dataflow language. A model can propose data, never Python code."""
import math
import re
from collections import Counter
from typing import Annotated, Literal

from pydantic import BaseModel, ConfigDict, Field, StringConstraints, ValidationError

from releases import encode

MAX_DATA = 128 * 1024
MAX_PLAN = 48 * 1024
Key = Annotated[str, StringConstraints(pattern=r'^[a-z][a-z0-9_]{0,47}$')]
Label = Annotated[str, StringConstraints(strip_whitespace=True, min_length=1, max_length=240)]
Kind = Literal["text", "number", "boolean", "object", "array"]
SLOT = re.compile(r'\{\{([a-z][a-z0-9_]{0,47})\}\}')


class Strict(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True, allow_inf_nan=False)


class Input(Strict):
    name: Key
    type: Kind
    description: Label


class Step(Strict):
    id: Key
    sources: list[Key] = Field(min_length=1, max_length=16)
    evidence: list[int] = Field(min_length=1, max_length=32)


class Transform(Step):
    op: Literal["pick", "pluck", "group_count", "sort"]
    field: Label


class Filter(Step):
    op: Literal["filter"]
    field: Label
    compare: Literal["eq", "ne", "gt", "lt", "ge", "le"]
    value: str | float | int | bool | None


class Reduce(Step):
    op: Literal["count", "sum", "unique", "bundle"]


class Render(Step):
    op: Literal["render"]
    template: str = Field(min_length=1, max_length=4000)


class Inference(Step):
    op: Literal["llm"]
    instruction: str = Field(min_length=1, max_length=4000)
    returns: Literal["text", "object"]


Operation = Annotated[Transform | Filter | Reduce | Render | Inference, Field(discriminator="op")]


class Plan(Strict):
    name: Label
    purpose: str = Field(min_length=1, max_length=800)
    inputs: list[Input] = Field(min_length=1, max_length=12)
    steps: list[Operation] = Field(min_length=1, max_length=16)
    output: Key
    example: dict


def _check_json(value, depth=0):
    if depth > 16:
        raise ValueError("JSON глубже 16 уровней")
    if type(value) is dict:
        for key, child in value.items():
            if not isinstance(key, str):
                raise ValueError("Ключ объекта должен быть строкой")
            _check_json(child, depth + 1)
    elif type(value) is list:
        for child in value:
            _check_json(child, depth + 1)
    elif type(value) is float and not math.isfinite(value):
        raise ValueError("Нужно конечное число")
    elif type(value) not in (str, int, float, bool, type(None)):
        raise ValueError("Нужно значение JSON")


def bounded(data, limit=MAX_DATA):
    _check_json(data)
    if len(encode(data)) > limit:
        raise ValueError("Превышен размер данных агента")
    return data


def _matches(kind, value):
    types = {"text": (str,), "number": (int, float), "boolean": (bool,),
             "object": (dict,), "array": (list,)}
    return type(value) in types[kind]


def check_inputs(plan, data):
    bounded(data)
    if type(data) is not dict or set(data) != {i.name for i in plan.inputs}:
        raise ValueError("Укажите в точности все входы агента")
    for item in plan.inputs:
        if not _matches(item.type, data[item.name]):
            raise ValueError(f"Вход {item.name} должен иметь тип {item.type}")


def validate(raw, turns):
    bounded(raw, MAX_PLAN)
    if isinstance(raw, dict) and 'unsupported' in raw:
        raise ValueError("Для задачи нужны недоступные действия. Выберите другой фрагмент сессии")
    try:
        plan = Plan.model_validate(raw)
    except ValidationError as exc:
        # Never include model responses, untrusted key names or validation inputs in errors.
        known = {'name','purpose','inputs','steps','sources','output','example','evidence','id','op',
                 'field','instruction','template','value','type','description','returns','compare'}
        loc = '.'.join(str(k) for k in exc.errors(include_input=False)[0]['loc']
                       if k in known or isinstance(k,int))
        raise ValueError(f"Неверная схема агента ({loc or 'plan'})") from None
    kinds = {item.name: item.type for item in plan.inputs}
    if len(kinds) != len(plan.inputs):
        raise ValueError("Имена входов должны быть уникальны")
    used = set()
    for step in plan.steps:
        refs = set(step.sources)
        if step.id in kinds or len(refs) != len(step.sources) or not refs <= kinds.keys():
            raise ValueError(f"Шаг {step.id} содержит повтор, цикл или неизвестную ссылку")
        if not set(step.evidence) <= turns:
            raise ValueError(f"Шаг {step.id} ссылается на реплику вне выборки")
        used.update(refs)
        if step.op not in ("llm", "render", "bundle"):
            expected = "object" if step.op == "pick" else "array"
            if len(refs) != 1 or kinds[step.sources[0]] not in (expected, "unknown"):
                raise ValueError(f"Шагу {step.id} нужен один вход {expected}")
        if step.op == "render":
            rest = SLOT.sub("", step.template)
            if set(SLOT.findall(step.template)) != refs or "{{" in rest or "}}" in rest:
                raise ValueError(f"Шаблон {step.id} должен ссылаться ровно на свои входы")
        if step.op == "llm":
            if not step.instruction.strip():
                raise ValueError("Пустая инструкция модели")
            kind = step.returns
        else:
            kind = {"sum":"number", "count":"number", "group_count":"object", "bundle":"object",
                    "render":"text", "pick":"unknown"}.get(step.op, "array")
        kinds[step.id] = kind
    if plan.output != plan.steps[-1].id or set(kinds) - used != {plan.output}:
        raise ValueError("Все входы и шаги должны вести к последнему шагу output")
    if sum(s.op == 'llm' for s in plan.steps) > 4:
        raise ValueError("Допустимо не более четырёх шагов LLM")
    check_inputs(plan, plan.example)
    return plan


def _field(row, name):
    if type(row) is not dict or name not in row:
        raise ValueError("В данных отсутствует обязательное поле")
    return row[name]


def _number(value):
    return type(value) in (int, float)


def _compare(left, op, right):
    if op in ('eq', 'ne'):
        equal = (type(left) == type(right) or (_number(left) and _number(right))) and left == right
        return equal if op == 'eq' else not equal
    if not (_number(left) and _number(right)):
        raise ValueError("Для сравнения по величине нужны числа")
    return {'gt': left > right, 'ge': left >= right, 'lt': left < right, 'le': left <= right}[op]


def _render(step, args):
    # Check expansion before joining, and do not rescan substituted text.
    values = {k: v if type(v) is str else encode(v).decode() for k,v in args.items()}
    sizes = {k:len(v.encode()) for k,v in values.items()}
    if sum(sizes[k] for k in SLOT.findall(step.template)) > MAX_DATA:
        raise ValueError("Результат шаблона слишком велик")
    return SLOT.sub(lambda m: values[m[1]], step.template)


def perform(step, args, model):
    if step.op == 'llm':
        if model is None:
            raise ValueError("Для выполнения нужен настроенный провайдер LLM")
        result = model.infer(step.instruction, args, step.returns)
        if not _matches(step.returns, result):
            raise ValueError("Тип ответа LLM не совпал с планом")
        return result
    if step.op == 'bundle':
        return args
    if step.op == 'render':
        return _render(step, args)
    value = args[step.sources[0]]
    if step.op == 'pick':
        return _field(value, step.field)
    if not isinstance(value, list):
        raise ValueError("Нужен массив")
    if step.op == 'count':
        return len(value)
    if step.op == 'sum':
        if not all(map(_number, value)):
            raise ValueError("Суммировать можно только числа")
        return sum(value)
    if step.op == 'unique':
        return list({encode(item):item for item in value}.values())
    if step.op == 'filter':
        return [r for r in value if _compare(_field(r, step.field), step.compare, step.value)]
    fields = [_field(row, step.field) for row in value]
    if step.op == 'pluck':
        return fields
    if step.op == 'group_count' and all(type(f) is str for f in fields):
        return dict(Counter(fields))
    if step.op == 'sort' and (all(map(_number, fields)) or all(type(f) is str for f in fields)):
        return sorted(value, key=lambda row: row[step.field])
    raise ValueError("Несовместимые типы полей")


def execute(plan, data, model=None):
    check_inputs(plan, data)
    values = dict(data)
    trace = []
    for step in plan.steps:
        args = {name:values[name] for name in step.sources}
        try:
            values[step.id] = bounded(perform(step, bounded(args), model))
        except (ValueError, OverflowError) as exc:
            raise ValueError(f"Шаг {step.id}: {exc}") from None
        trace.append(dict(id=step.id, op=step.op))
    return dict(result=values[plan.output], trace=trace)
