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

test('самая ранняя валидная дата побеждает независимо от позиции задачи и команды', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2026-01-05T10:00:00Z'),
      job('a2', 'Задача 2', 'paused', '2026-01-03T10:00:00Z'),
    ]),
    team('Фабрика B', [job('b1', 'Задача 3', 'paused', '2026-01-01T10:00:00Z')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
  assert.equal(r?.teamTitle, 'Фабрика B');
  assert.equal(r?.jobTitle, 'Задача 3');
});

test('равные моменты с разными смещениями сохраняют порядок API', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2026-01-01T13:00:00+03:00'),
      job('a2', 'Задача 2', 'paused', '2026-01-01T10:00:00Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
});

test('любая валидная дата приоритетнее отсутствующей или невалидной', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', 'не-дата'),
      job('a2', 'Задача 2', 'paused'),
    ]),
    team('Фабрика B', [job('b1', 'Задача 3', 'paused', '2026-02-01T00:00:00Z')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
});

test('невалидные и отсутствующие даты не конкурируют с валидной', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2026-01-01T10:00:00Z'),
      job('a2', 'Задача 2', 'paused'),
      job('a3', 'Задача 3', 'paused', '2026-13-45T99:00:00Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
});

test('без валидных дат сохраняется прежнее поведение и объяснение', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'paused'), job('a2', 'Задача 2', 'paused', 'невалидно')]),
    team('Фабрика B', [job('b1', 'Задача 3', 'paused')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
  assert.equal(r?.reason, 'Задача на паузе. Проверьте причину и решите, как продолжить работу.');
});

test('задачи в других состояниях исключаются независимо от их дат', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'running', '2020-01-01T00:00:00Z'),
      job('a2', 'Задача 2', 'done', '2020-01-01T00:00:00Z'),
    ]),
    team('Фабрика B', [job('b1', 'Задача 3', 'paused', '2026-01-01T00:00:00Z')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b1');
});

test('reason при известном времени паузы называет самое долгое ожидание и дату', () => {
  const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused', '2026-01-01T10:00:00Z')])]);
  assert.ok(r);
  assert.equal(r.jobId, 'x');
  assert.equal(r.teamTitle, 'Фабрика');
  assert.equal(r.jobTitle, 'Задача');
  assert.match(r.reason, /самое долгое/i);
  assert.ok(r.reason.includes('2026-01-01T10:00:00Z'));
  assert.match(r.reason, /пауз/i);
  assert.match(r.reason, /продолжить/i);
});

test('более ранняя пауза внутри миллисекунды выигрывает у первой по порядку', () => {
  // Date.parse усекает дробную часть до миллисекунд, поэтому 123100 и 123900
  // мкс считались бы равными и побеждала бы первая задача; сравнение должно
  // сохранять полную точность.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2026-01-01T00:00:00.123900Z'),
      job('a2', 'Задача 2', 'paused', '2026-01-01T00:00:00.123100Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 2');
  assert.ok(r?.reason.includes('2026-01-01T00:00:00.123100Z'));
});

test('невозможная календарная дата не побеждает валидную', () => {
  // 2026-02-29 не существует; Date.parse нормализовал бы его в 1 марта и он
  // обгонял бы валидное 2026-03-02. Строгая проверка даты исключает его.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2026-02-29T00:00:00Z'),
      job('a2', 'Задача 2', 'paused', '2026-03-02T00:00:00Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 2');
  assert.ok(r?.reason.includes('2026-03-02T00:00:00Z'));
});

test('без валидных дат невозможная дата не заменяет прежнее объяснение', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused'),
      job('a2', 'Задача 2', 'paused', '2026-02-29T00:00:00Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
  assert.equal(r?.reason, 'Задача на паузе. Проверьте причину и решите, как продолжить работу.');
});

test('29 февраля валиден только в високосный год', () => {
  const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused', '2024-02-29T00:00:00Z')])]);
  assert.ok(r);
  assert.equal(r.jobId, 'x');
  assert.match(r.reason, /2024-02-29T00:00:00Z/);
});

test('строчные t и z — валидный RFC3339, reason сохраняет исходную строку', () => {
  // Entry::new передаёт время последнего кадра без преобразования, поэтому
  // парсер обязан принимать и строчные t/z; сравнение идёт по моменту, а в
  // reason попадает строка как она пришла.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2026-01-01t00:00:00z'),
      job('a2', 'Задача 2', 'paused', '2026-01-02T00:00:00Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
  assert.ok(r?.reason.includes('2026-01-01t00:00:00z'));
});

test('дробь длиннее девяти цифр принимается и попадает в reason целиком', () => {
  // Длина дроби не ограничена девятью цифрами; строка сохраняется как есть.
  const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused', '2026-01-01T00:00:00.1234567890Z')])]);
  assert.ok(r);
  assert.equal(r.jobId, 'x');
  assert.match(r.reason, /самое долгое/i);
  assert.ok(r.reason.includes('2026-01-01T00:00:00.1234567890Z'));
});

test('разница в одну наносекунду внутри секунды решает выбор', () => {
  // Date.parse уравнял бы 123456789 и 123456788 до одной миллисекунды и
  // выбрал бы первую; сравнение дробей сохраняет разницу в 1 нс.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2026-01-01T00:00:00.123456789Z'),
      job('a2', 'Задача 2', 'paused', '2026-01-01T00:00:00.123456788Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 2');
  assert.ok(r?.reason.includes('2026-01-01T00:00:00.123456788Z'));
});

test('отсутствие дроби эквивалентно нулевым наносекундам: первая по порядку API', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2026-01-01T10:00:00Z'),
      job('a2', 'Задача 2', 'paused', '2026-01-01T10:00:00.000000000Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
});

test('31 апреля не существует и не нормализуется: остаётся прежнее поведение', () => {
  // Date.parse нормализовал бы 2026-04-31 в 1 мая и подменил бы объяснение;
  // строгая проверка даты отвергает её, и выбор падает на a1.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused'),
      job('a2', 'Задача 2', 'paused', '2026-04-31T00:00:00Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
  assert.equal(r?.reason, 'Задача на паузе. Проверьте причину и решите, как продолжить работу.');
});

test('29 февраля: 1900 не високосный, 2000 високосный', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '1900-02-29T00:00:00Z'),
      job('a2', 'Задача 2', 'paused', '2000-02-29T00:00:00Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 2');
  assert.ok(r?.reason.includes('2000-02-29T00:00:00Z'));
});

test('секунда координации 23:59:60 раньше полуночи следующих суток в обоих порядках', () => {
  // 2016-12-31T23:59:60Z принадлежит последней минуте 2016 года, а не
  // началу следующей минуты: в любом порядке она выигрывает у полуночи.
  for (const [first, second] of [
    ['2016-12-31T23:59:60Z', '2017-01-01T00:00:00Z'],
    ['2017-01-01T00:00:00Z', '2016-12-31T23:59:60Z'],
  ] as const) {
    const r = pausedRecommendation([team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', first),
      job('a2', 'Задача 2', 'paused', second),
    ])]);
    assert.equal(r?.jobId, first === '2016-12-31T23:59:60Z' ? 'a1' : 'a2');
    assert.ok(r?.reason.includes('2016-12-31T23:59:60Z'));
  }
});

test('секунда координации побеждает полуночь и между командами', () => {
  const r = pausedRecommendation([
    team('Фабрика A', [job('a1', 'Задача 1', 'paused', '2017-01-01T00:00:00Z')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'paused', '2016-12-31T23:59:60Z')]),
  ]);
  assert.equal(r?.jobId, 'b1');
  assert.equal(r?.teamTitle, 'Фабрика B');
  assert.ok(r?.reason.includes('2016-12-31T23:59:60Z'));
});

test('единственная задача с секундой координации получает объяснение с исходной датой', () => {
  const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused', '2016-12-31T23:59:60Z')])]);
  assert.ok(r);
  assert.equal(r.jobId, 'x');
  assert.match(r.reason, /самое долгое/i);
  assert.ok(r.reason.includes('2016-12-31T23:59:60Z'));
  assert.match(r.reason, /продолжить/i);
});

test('соседние моменты с дробями упорядочены вокруг секунды координации', () => {
  // 23:59:59.999Z < 23:59:60Z < 23:59:60.999Z < 00:00:00Z: секунда 60
  // сравнивается внутри своей минуты, дробь — внутри своей секунды.
  const moments = ['2016-12-31T23:59:59.999Z', '2016-12-31T23:59:60Z', '2016-12-31T23:59:60.999Z', '2017-01-01T00:00:00Z'];
  for (let i = 0; i < moments.length - 1; i++) {
    const r = pausedRecommendation([team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', moments[i + 1]),
      job('a2', 'Задача 2', 'paused', moments[i]),
    ])]);
    assert.equal(r?.jobId, 'a2', moments[i] + ' раньше ' + moments[i + 1]);
    assert.ok(r?.reason.includes(moments[i]));
  }
});

test('секунда координации с разными смещениями: равные моменты сохраняют порядок API', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2016-12-31T23:59:60Z'),
      job('a2', 'Задача 2', 'paused', '2017-01-01T00:59:60+01:00'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
});

test('секунда 61 невалидна: без валидных дат остаётся прежнее объяснение', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused'),
      job('a2', 'Задача 2', 'paused', '2016-12-31T23:59:61Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.reason, 'Задача на паузе. Проверьте причину и решите, как продолжить работу.');
});

test('секунда 60 в произвольной минуте невалидна: валидная дата побеждает', () => {
  // 2016-12-31T12:34:60Z недопустима по RFC3339 §5.7: секунда координации
  // существует только в последней минуте UTC дня введения, поэтому она не
  // должна обгонять валидную 13:00:00Z.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2016-12-31T12:34:60Z'),
      job('a2', 'Задача 2', 'paused', '2016-12-31T13:00:00Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 2');
  assert.ok(r?.reason.includes('2016-12-31T13:00:00Z'));
});

test('секунда 60 в произвольной минуте не заменяет прежнее объяснение', () => {
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused'),
      job('a2', 'Задача 2', 'paused', '2016-12-31T12:34:60Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
  assert.equal(r?.reason, 'Задача на паузе. Проверьте причину и решите, как продолжить работу.');
});

test('секунда 60 невалидна в предпоследней минуте дня', () => {
  // 23:58:60 — это ещё не последняя минута UTC, секунды 60 там нет.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused'),
      job('a2', 'Задача 2', 'paused', '2016-12-31T23:58:60Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.reason, 'Задача на паузе. Проверьте причину и решите, как продолжить работу.');
});

test('секунда 60 невалидна в день без введения секунды координации', () => {
  // Секунда 60 существовала только в подтверждённые дни введения (последний
  // — 2016-12-31); 2017-06-30 и 2016-06-30 такими днями не являются.
  for (const bad of ['2017-06-30T23:59:60Z', '2016-06-30T23:59:60Z']) {
    const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused', bad)])]);
    assert.ok(r);
    assert.equal(r.jobId, 'x');
    assert.equal(r.reason, 'Задача на паузе. Проверьте причину и решите, как продолжить работу.');
  }
});

test('секунда 60 с положительным смещением: только при попадании в минуту UTC', () => {
  // 2016-12-31T23:59:60+02:00 — это 21:59:60 UTC, секунды 60 там нет.
  // 2017-01-01T00:59:60+01:00 — это 23:59:60 UTC 2016-12-31: валидна.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2016-12-31T23:59:60+02:00'),
      job('a2', 'Задача 2', 'paused', '2017-01-01T00:59:60+01:00'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a2');
  assert.ok(r?.reason.includes('2017-01-01T00:59:60+01:00'));
});

test('секунда 60 с отрицательным смещением: только при попадании в минуту UTC', () => {
  // 2016-12-31T22:59:60-01:00 — это 23:59:60 UTC того же дня: валидна и
  // совпадает с 2016-12-31T23:59:60Z, поэтому первой идёт по порядку API.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused', '2016-12-31T22:59:60-01:00'),
      job('a2', 'Задача 2', 'paused', '2016-12-31T23:59:60Z'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.teamTitle, 'Фабрика A');
  assert.equal(r?.jobTitle, 'Задача 1');
  assert.ok(r?.reason.includes('2016-12-31T22:59:60-01:00'));
});

test('секунда 60 с отрицательным смещением вне минуты UTC невалидна', () => {
  // 2017-01-01T00:59:60-01:00 — это 01:59:60 UTC: секунды 60 там нет.
  const teams = [
    team('Фабрика A', [
      job('a1', 'Задача 1', 'paused'),
      job('a2', 'Задача 2', 'paused', '2017-01-01T00:59:60-01:00'),
    ]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'a1');
  assert.equal(r?.reason, 'Задача на паузе. Проверьте причину и решите, как продолжить работу.');
});