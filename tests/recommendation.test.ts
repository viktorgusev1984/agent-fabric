import test from 'node:test';
import assert from 'node:assert/strict';
import { pausedRecommendation } from '../dist/timeline.js';

// Обзор «Все фабрики» передаёт обычные задачи в jobs, а фоновые улучшения
// держит отдельно; pausedRecommendation видит только обычные задачи.
const job = (id: string, title: string, state: string, paused_since?: string) =>
  paused_since === undefined ? { id, title, state } : { id, title, state, paused_since };
const team = (title: string, jobs: ReturnType<typeof job>[]) => ({ title, jobs });

test('первый paused выбирается в порядке команд, затем задач', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'done'), job('a2', 'Задача 2', 'paused'), job('a3', 'Задача 3', 'paused')]),
    team('Фабрика B', [job('b1', 'Задача 4', 'paused')]),
  ];
  const r = pausedRecommendation(teams);
  assert.ok(r);
  // Первый тест проверяет только фактические данные выбранной задачи и её
  // фабрики; дословный текст объяснения здесь не закрепляется.
  assert.equal(r.jobId, 'a2');
  assert.equal(r.teamTitle, 'Фабрика A');
  assert.equal(r.jobTitle, 'Задача 2');
});

test('команда без пауз пропускается, берётся первый paused следующей команды', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'merged')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'develop'), job('b2', 'Задача 3', 'paused'), job('b3', 'Задача 4', 'paused')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b2');
  assert.equal(r?.teamTitle, 'Фабрика B');
  assert.equal(r?.jobTitle, 'Задача 3');
});

test('задачи в других состояниях не участвуют в выборе', () => {
  const states = ['ready', 'skipped', 'stopped', 'plan', 'develop', 'check', 'test', 'critic', 'publish', 'merge', 'done'];
  const teams = [team('Фабрика', [
    ...states.map((s, i) => job('s' + i, 'Задача ' + s, s)),
    job('p', 'На паузе', 'paused'),
  ])];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'p');
});

test('результат содержит четыре строковых поля и русское объяснение', () => {
  const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused')])]);
  assert.ok(r);
  for (const key of ['jobId', 'teamTitle', 'jobTitle', 'reason'] as const) {
    assert.equal(typeof r[key], 'string');
  }
  assert.ok(r.reason.length > 0);
  // Смысл объяснения проверяется без привязки к регистру и дословной
  // формулировке: названа пауза, предложено проверить причину и решить,
  // как продолжить работу.
  assert.match(r.reason, /пауз/i);
  assert.match(r.reason, /причин/i);
  assert.match(r.reason, /продолжить/i);
  // Объяснение не обещает автоматического возобновления задачи.
  assert.doesNotMatch(r.reason, /автомат/i);
});

test('undefined при пустом списке команд', () => {
  assert.equal(pausedRecommendation([]), undefined);
});

test('undefined при пустых jobs', () => {
  assert.equal(pausedRecommendation([team('Фабрика', [])]), undefined);
});

test('undefined, если paused нет среди обычных задач', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'done')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'running')]),
  ];
  assert.equal(pausedRecommendation(teams), undefined);
});

test('undefined, если пауза только у фонового улучшения вне jobs', () => {
  // Команда приносит фоновые улучшения отдельным полем; функция видит только
  // обычные задачи из jobs, поэтому пауза улучшения в выбор не попадает.
  const improvements = [job('imp1', 'Улучшение в фоне', 'paused')];
  const teams = [{ ...team('Фабрика', [job('a1', 'Задача 1', 'done')]), improvements }];
  assert.equal(pausedRecommendation(teams), undefined);
  assert.equal(improvements[0].state, 'paused');
});

test('входные данные не изменяются, повторный вызов даёт эквивалентный результат', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'paused'), job('a2', 'Задача 2', 'done')]),
    team('Фабрика B', []),
  ];
  const snapshot = structuredClone(teams);
  const first = pausedRecommendation(teams);
  const second = pausedRecommendation(teams);
  assert.deepEqual(teams, snapshot);
  assert.deepEqual(second, first);
});

test('самая ранняя валидная пауза выбирается между командами', () => {
  // 12:00+03:00 — это 09:00 UTC, раньше 09:30 UTC, несмотря на порядок команд.
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'paused', '2026-12-30T12:00:00+03:00')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'paused', '2026-12-30T09:30:00+00:00')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
});

test('самая ранняя пауза выбирается внутри команды', () => {
  const teams = [team('Фабрика', [
    job('a1', 'Поздняя', 'paused', '2026-12-30T12:00:00+00:00'),
    job('a2', 'Ранняя', 'paused', '2026-12-30T08:00:00+00:00'),
  ])];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
});

test('выбор учитывает часовой пояс: раньше по UTC, хотя строка позже', () => {
  // 08:00+05:00 — это 03:00 UTC; 04:30+00:00 — это 04:30 UTC.
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'paused', '2026-12-30T08:00:00+05:00')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'paused', '2026-12-30T04:30:00+00:00')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
});

test('более ранняя пауза во второй команде вытесняет первую команду', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'paused', '2026-12-30T12:00:00+00:00')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'paused', '2026-12-30T09:00:00+00:00')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
  assert.equal(r?.teamTitle, 'Фабрика B');
});

test('невозможная дата календаря не вытесняет валидную паузу', () => {
  // 2026-02-30 не существует: Date.parse нормализует её в март, поэтому без
  // строгой проверки она выглядела бы валидной и вытесняла настоящую паузу.
  const teams = [
    team('Фабрика A', [job('a1', 'Невозможная', 'paused', '2026-02-30T00:00:00Z')]),
    team('Фабрика B', [job('b1', 'С валидной датой', 'paused', '2026-12-30T10:00:00+00:00')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
  assert.equal(r?.teamTitle, 'Фабрика B');
});

test('29 февраля не високосного года не вытесняет валидную паузу', () => {
  const teams = [
    team('Фабрика A', [job('a1', '2025-02-29', 'paused', '2025-02-29T00:00:00Z')]),
    team('Фабрика B', [job('b1', 'Июнь 2025', 'paused', '2025-06-01T00:00:00+00:00')]),
  ];
  assert.equal(pausedRecommendation(teams)?.jobId, 'b1');
});

test('дата без времени не считается валидной', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Без времени', 'paused', '2026-12-30')]),
    team('Фабрика B', [job('b1', 'С полной датой', 'paused', '2026-12-30T10:00:00+00:00')]),
  ];
  assert.equal(pausedRecommendation(teams)?.jobId, 'b1');
});

test('дата без часового пояса не считается валидной', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Без пояса', 'paused', '2026-12-30T10:00:00')]),
    team('Фабрика B', [job('b1', 'С поясом', 'paused', '2026-12-30T09:00:00+00:00')]),
  ];
  assert.equal(pausedRecommendation(teams)?.jobId, 'b1');
});

test('равные моменты паузы сохраняют порядок команд и задач API', () => {
  // 10:00+03:00 и 07:00+00:00 — один и тот же момент 07:00 UTC.
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'paused', '2026-12-30T10:00:00+03:00')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'paused', '2026-12-30T07:00:00+00:00')]),
  ];
  assert.equal(pausedRecommendation(teams)?.jobId, 'a1');
  const inner = [team('Фабрика', [
    job('b1', 'Первый', 'paused', '2026-12-30T07:00:00+00:00'),
    job('b2', 'Второй', 'paused', '2026-12-30T10:00:00+03:00'),
  ])];
  assert.equal(pausedRecommendation(inner)?.jobId, 'b1');
});

test('валидная дата вытесняет задачи без даты и с некорректной датой', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Без даты', 'paused'), job('a2', 'Некорректная', 'paused', 'не-дата')]),
    team('Фабрика B', [job('b1', 'С датой', 'paused', '2026-12-30T10:00:00+00:00')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
});

test('без валидных дат сохраняется прежний выбор первого paused и объяснение', () => {
  // Невозможные и неполные даты (2026-02-30, без времени, без пояса) не
  // считаются валидными: без валидных дат берётся первый paused в прежнем
  // порядке с прежним объяснением.
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'paused'), job('a2', 'Задача 2', 'paused', '2026-99-99T99:99:99+00:00')]),
    team('Фабрика B', [job('b1', 'Задача 3', 'paused', '2026-02-30T00:00:00Z'), job('b2', 'Задача 4', 'paused', '2026-12-30T10:00:00')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.match(r!.reason, /пауз/i);
  assert.match(r!.reason, /причин/i);
  assert.match(r!.reason, /продолжить/i);
});

test('объяснение с валидной датой называет самое долгое ожидание и время начала', () => {
  const since = '2026-12-30T10:30:00+03:00';
  const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused', since)])]);
  assert.ok(r);
  assert.match(r.reason, /долг/i);
  assert.match(r.reason, /ожидан/i);
  assert.ok(r.reason.includes(since));
  assert.ok(/\d{1,2}:\d{2}/.test(r.reason));
});

test('дробные секунды учитываются: пауза .100Z выбирается раньше .900Z той же секунды', () => {
  // Сервер формирует время с миллисекундами; без их учёта обе строки давали
  // один момент, и порядок API сохранял бы более позднюю паузу .900Z.
  const teams = [team('Фабрика', [
    job('a1', 'Позже на .900', 'paused', '2026-12-30T10:00:00.900Z'),
    job('a2', 'Раньше на .100', 'paused', '2026-12-30T10:00:00.100Z'),
  ])];
  assert.equal(pausedRecommendation(teams)?.jobId, 'a2');
});

test('дробные секунды сравниваются без потери точности: .100100Z раньше .100900Z', () => {
  // Усечение дроби до миллисекунд не различает .100900Z и .100100Z: обе дают
  // .100, и порядок API сохранил бы более позднюю паузу .100900Z. Полная
  // дробь сравнивается без ограничения точности.
  const teams = [team('Фабрика', [
    job('a1', 'Позже на .100900', 'paused', '2026-12-30T10:00:00.100900Z'),
    job('a2', 'Раньше на .100100', 'paused', '2026-12-30T10:00:00.100100Z'),
  ])];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
  // reason хранит исходную строку выбранной паузы без потери точности.
  assert.ok(r!.reason.includes('2026-12-30T10:00:00.100100Z'));
});

test('равные доли разной длины сохраняют первого кандидата', () => {
  // .1Z и .100000Z — один момент: дробь дополняется справа нулями до
  // одинаковой длины, отсутствующая дробь эквивалентна нулю. При равенстве
  // сохраняется порядок команд и задач API.
  const teams = [team('Фабрика', [
    job('a1', 'Первый .1', 'paused', '2026-12-30T10:00:00.1Z'),
    job('a2', 'Второй .100000', 'paused', '2026-12-30T10:00:00.100000Z'),
  ])];
  assert.equal(pausedRecommendation(teams)?.jobId, 'a1');
});

test('доли разной длины сравниваются при эквивалентных смещениях UTC', () => {
  // 10:00:00.9+03:00 — это 07:00:00.9 UTC; для сравнения с 07:00:00.89+00:00
  // дробь .9 дополняется до .90, и .89 оказывается раньше.
  const teams = [
    team('Фабрика A', [job('a1', 'Позже на .9', 'paused', '2026-12-30T10:00:00.9+03:00')]),
    team('Фабрика B', [job('b1', 'Раньше на .89', 'paused', '2026-12-30T07:00:00.89+00:00')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
  assert.equal(r?.teamTitle, 'Фабрика B');
  assert.ok(r!.reason.includes('2026-12-30T07:00:00.89+00:00'));
});

test('смещение +01:60 некорректно и не вытесняет валидную паузу', () => {
  // Минуты смещения проверяются отдельно: +01:60 — не валидный RFC3339,
  // поэтому задача с ним не вытесняет задачу с корректной датой.
  const teams = [
    team('Фабрика A', [job('a1', 'Некорректный пояс', 'paused', '2026-12-30T10:00:00+01:60')]),
    team('Фабрика B', [job('b1', 'С валидной датой', 'paused', '2026-12-30T09:00:00+00:00')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
  assert.equal(r?.teamTitle, 'Фабрика B');
});

test('смещение +01:60 без валидных дат сохраняет прежний выбор и объяснение', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Первый', 'paused'), job('a2', 'С +01:60', 'paused', '2026-12-30T10:00:00+01:60')]),
    team('Фабрика B', [job('b1', 'С +23:60', 'paused', '2026-12-30T10:00:00+23:60')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.match(r!.reason, /пауз/i);
  assert.match(r!.reason, /причин/i);
  assert.match(r!.reason, /продолжить/i);
});

test('строчные t и z принимаются как валидный RFC3339', () => {
  // Сервер сохраняет исходную строку времени кадра, а chrono принимает
  // строчные t и z; разбор не должен отвергать такую паузу. Ранняя пауза в
  // нижнем регистре вытесняет более позднюю, а reason хранит исходную строку.
  const since = '2026-12-30t09:00:00z';
  const teams = [
    team('Фабрика A', [job('a1', 'Поздняя', 'paused', '2026-12-30T12:00:00Z')]),
    team('Фабрика B', [job('b1', 'Ранняя строчными', 'paused', since)]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
  assert.equal(r?.teamTitle, 'Фабрика B');
  assert.ok(r!.reason.includes(since));
});

test('порядок API при равенстве моментов со строчными буквами', () => {
  // Строчная и заглавная формы разделителя и пояса обозначают один момент;
  // при равенстве сохраняется порядок команд и задач API.
  const teams = [team('Фабрика', [
    job('a1', 'Первый', 'paused', '2026-12-30t07:00:00z'),
    job('a2', 'Второй', 'paused', '2026-12-30T07:00:00+00:00'),
  ])];
  assert.equal(pausedRecommendation(teams)?.jobId, 'a1');
});

test('год 0099 в хронологии раньше 0100', () => {
  // Date.UTC трактует годы 0000–0099 как 1900–1999; без исправления 0099
  // оказался бы позже 0100. Раньше должен выбираться год 0099.
  const teams = [team('Фабрика', [
    job('a1', '0100 год', 'paused', '0100-01-01T00:00:00Z'),
    job('a2', '0099 год', 'paused', '0099-01-01T00:00:00Z'),
  ])];
  assert.equal(pausedRecommendation(teams)?.jobId, 'a2');
});

test('год 0000 в хронологии раньше 0099 и 0100', () => {
  const teams = [team('Фабрика', [
    job('a1', '0100 год', 'paused', '0100-01-01T00:00:00Z'),
    job('a2', '0099 год', 'paused', '0099-01-01T00:00:00Z'),
    job('a3', '0000 год', 'paused', '0000-01-01T00:00:00Z'),
  ])];
  assert.equal(pausedRecommendation(teams)?.jobId, 'a3');
});

test('високосная секунда выбирается при обратном порядке кандидатов', () => {
  // 2016-12-31T23:59:60Z — високосная секунда: момент раньше начала следующей
  // минуты 2017-01-01T00:00:00Z. Кандидаты перечислены в обратном порядке
  // (поздняя пауза первой), поэтому без разбора секунды 60 выбор остался бы
  // за более поздней датой.
  const teams = [team('Фабрика', [
    job('a1', 'Позже', 'paused', '2017-01-01T00:00:00Z'),
    job('a2', 'Високосная секунда', 'paused', '2016-12-31T23:59:60Z'),
  ])];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
  assert.equal(r?.jobTitle, 'Високосная секунда');
  assert.ok(r!.reason.includes('2016-12-31T23:59:60Z'));
});

test('объяснение единственной високосной паузы указывает исходное время', () => {
  // Без разбора секунды 60 дата считалась бы некорректной, и объяснение
  // осталось бы без времени начала. С валидной датой reason называет самое
  // долгое из известных ожиданий и хранит исходную строку с секундой 60.
  const since = '2016-12-31T23:59:60Z';
  const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused', since)])]);
  assert.ok(r);
  assert.match(r.reason, /долг/i);
  assert.match(r.reason, /ожидан/i);
  assert.ok(r.reason.includes(since));
  assert.ok(/\d{1,2}:\d{2}/.test(r.reason));
});

test('високосная секунда упорядочена между 59-й секундой и началом следующей минуты', () => {
  // 23:59:60Z позже 23:59:59.999Z, но раньше 2017-01-01T00:00:00Z: разбор
  // держит секунду 60 отдельно от обычных секунд UTC.
  const teams = [team('Фабрика', [
    job('a1', 'Начало минуты', 'paused', '2017-01-01T00:00:00Z'),
    job('a2', 'Конец 59-й секунды', 'paused', '2016-12-31T23:59:59.999Z'),
    job('a3', 'Високосная', 'paused', '2016-12-31T23:59:60Z'),
  ])];
  assert.equal(pausedRecommendation(teams)?.jobId, 'a2');
  // Смещение сдвигает момент: 22:59:60-01:00 — та же високосная секунда UTC
  // и всё равно раньше 2017-01-01T00:00:00Z.
  const offset = [team('Фабрика', [
    job('b1', 'Начало минуты', 'paused', '2017-01-01T00:00:00+00:00'),
    job('b2', 'Високосная со смещением', 'paused', '2016-12-31T22:59:60-01:00'),
  ])];
  assert.equal(pausedRecommendation(offset)?.jobId, 'b2');
});

test('дробные доли внутри високосной секунды сравниваются без потери точности', () => {
  // .100Z раньше .900Z той же високосной секунды: полная дробь сохраняется,
  // а не обрезается до миллисекунд.
  const teams = [team('Фабрика', [
    job('a1', 'Позже .900', 'paused', '2016-12-31T23:59:60.900Z'),
    job('a2', 'Раньше .100', 'paused', '2016-12-31T23:59:60.100Z'),
  ])];
  assert.equal(pausedRecommendation(teams)?.jobId, 'a2');
});
test('секунда 60 допустима только в конце месяца UTC и отображается без округления',()=>{
  for(const time of ['2026-01-01T12:34:60Z','2026-01-01T23:59:60Z','2026-01-31T23:59:60+01:00']){
    const r=pausedRecommendation([team('A',[job('a','A','paused',time),job('b','B','paused','2026-03-01T00:00:00Z')])]);
    assert.equal(r?.jobId,'b');
  }
  const r=pausedRecommendation([team('A',[job('a','A','paused','2017-01-01T01:59:60+02:00')])]);
  assert.match(r!.reason,/01:59:60/);
  assert.doesNotMatch(r!.reason,/:59:59/);
});
