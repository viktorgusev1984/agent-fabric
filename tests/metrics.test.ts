import test from 'node:test';
import assert from 'node:assert/strict';
import {
  metrics,
  cumulative,
  projection,
  totals,
  defaults,
  estimate,
  series,
  day,
  selectPeriod,
  elapsed,
  closed,
} from '../dist/metrics.js';
import { renderTask, tasks } from '../dist/analytics.js';

const start = Date.UTC(2026, 0, 1);
const iso = (ms: number) => new Date(start + ms).toISOString();
const sample = {
  role: 'lead',
  name: 'model',
  tokens: 12000,
  input_tokens: 11000,
  cached_tokens: 2000,
  output_tokens: 1000,
  elapsed_us: 8000000,
  seq: 1,
  time: iso(1),
  ok: true,
};
const task = {
  id: 'a',
  state: 'merged',
  started: iso(0),
  last: iso(9000),
  returns: 0,
  retries: 0,
  ops: [sample],
};

test('a cache hit is not charged twice and missing counters are not free', () => {
  assert.deepEqual(estimate(task.ops, defaults), { kopecks: 240, partial: false });
  const unknown = { ...sample, cached_tokens: null };
  assert.equal(estimate([unknown], defaults).partial, true);
  assert.equal(estimate([unknown], [200, 200, 500, 0, 0, 0, 0, 0]).kopecks, 270);
  assert.equal(estimate([sample], [0, 0, 0, 0, 0, 0, 1, 0]).partial, true);
  assert.equal(estimate([{ ...sample, name: 'github' }], [0, 0, 0, 0, 0, 0, 0, 3]).kopecks, 300);
  assert.equal(
    estimate(Array(100).fill({ ...sample, input_tokens: 100, cached_tokens: 0, output_tokens: 0 }), defaults)
      .kopecks,
    200,
  );
});

test('only unsplit input varies, including reversed, zero and equal cache rates', () => {
  const unknown = { ...sample, cached_tokens: null };
  const range = { kopecks: 105, maxKopecks: 270, partial: true };
  assert.deepEqual(estimate([unknown], defaults), range);
  assert.deepEqual(estimate([unknown], [50, 200, ...defaults.slice(2)]), range);
  assert.deepEqual(estimate([unknown], [0, 200, ...defaults.slice(2)]),
    { kopecks: 50, maxKopecks: 270, partial: true });
  assert.deepEqual(estimate([unknown], [200, 200, ...defaults.slice(2)]), { kopecks: 270, partial: false });
  assert.deepEqual(estimate([{ ...sample, cached_tokens: 0 }], defaults), { kopecks: 270, partial: false });
  assert.deepEqual(estimate([sample, unknown], defaults), { kopecks: 345, maxKopecks: 510, partial: true });
  for (const op of [{ ...unknown, input_tokens: null }, { ...unknown, output_tokens: null }]) {
    const cost = estimate([op], defaults);
    assert.ok(cost.partial);
    assert.equal(cost.maxKopecks, undefined);
  }
});

test('R43 includes checks in both bounds and keeps the cumulative chart aligned with the total', () => {
  const ops = [
    ...[[7488, 250, 0], [24156, 9813, null], [7708, 3478, null], [6654, 355, 0]]
      .map(([input_tokens, output_tokens, cached_tokens], i) =>
        ({ ...sample, time: iso(i), input_tokens, output_tokens, cached_tokens })),
    { ...sample, time: iso(2), name: 'check', elapsed_us: 76144332 },
  ];
  assert.deepEqual(estimate(ops, defaults), { kopecks: 1289, maxKopecks: 1767, partial: true });
  const chart = cumulative({ ...task, ops }, defaults);
  assert.equal(chart.missing, false);
  assert.equal(chart.points.length, 4);
  assert.deepEqual(chart.points.at(-1), { at: start + 3, value: 1289, upper: 1767 });
  assert.equal(chart.points[0].upper, undefined);
});

test('the upper bound can grow alone and both endpoints round once after accumulation', () => {
  const ops = Array.from({ length: 100 }, (_, i) =>
    ({ ...sample, time: iso(i), input_tokens: 1, cached_tokens: null, output_tokens: 0 }));
  const rates = [200, 0, ...defaults.slice(2)];
  assert.deepEqual(estimate(ops, rates), { kopecks: 0, maxKopecks: 2, partial: true });
  const last = cumulative({ ...task, ops }, rates).points.at(-1);
  assert.equal(last?.value, 0);
  assert.equal(last?.upper, 2);
});

test('one accepted result absorbs retries and cancellations while wall time stays independent', () => {
  const jobs = [
    task,
    {
      ...task,
      id: 'b',
      state: 'stopped',
      returns: 1,
      last: iso(31000),
      ops: [sample, { ...sample, rework: true, ok: false }],
    },
  ];
  const s = metrics(jobs);
  assert.deepEqual(
    [s.n, s.ok, s.first, s.returned, s.perOk, s.median, s.p90],
    [2, 1, 50, 50, 36000, 9000, 31000],
  );
  assert.equal(s.rework.value, 12000);
  assert.equal(s.time, 24000000);
  assert.equal(metrics(jobs.slice(1)).perOk, null);
  assert.equal(metrics([]).median, null);
});

test('a legacy total survives missing breakdown, incomplete averages and missing CPU', () => {
  const m = metrics([
    task,
    {
      ...task,
      ops: [{ ...sample, input_tokens: null, output_tokens: null, cached_tokens: null, tokens: 3000 }],
    },
  ]);
  assert.equal(m.total.value, 15000);
  assert.deepEqual(m.avgIn, { value: 11000, n: 1 });
  assert.equal(m.input.missing, 1);
  assert.equal(m.cpu.missing, 2);
  assert.equal(totals([{ ...sample, tokens: null }]).total.value, 12000);
  assert.equal(metrics([{ ...task, partial: true }]).avg.value, null);
  assert.equal(
    metrics([{ ...task, ops: [{ ...sample, tokens: null, input_tokens: null }] }]).incomplete,
    true,
  );
});

test('UTC period boundaries separate operation time from completion and retain empty days', () => {
  const jobs = [
    { ...task, last: iso(day), ops: [sample, { ...sample, time: iso(day) }] },
    { ...task, state: 'running', ops: [sample] },
  ];
  const bins = series(jobs, start, start + 3 * day, false);
  assert.deepEqual(
    bins.map((b) => b.jobs.length),
    [0, 1, 0],
  );
  assert.equal(bins[1].jobs[0].ops.length, 2);
  assert.deepEqual(
    selectPeriod(jobs, start, start + day, true).map((x) => x.ops.length),
    [1, 1],
  );
  assert.equal(selectPeriod(jobs, start + day, start + day * 2, true)[0].ops.length, 1);
  assert.equal(jobs[0].ops.length, 2);
});
test('replay has no future or detached charges, live includes both', () => {
  const j = {
    ...task,
    rev: 1,
    history: [],
    usage: { ...task, ops: [sample, { ...sample, seq: 2 }, { ...sample, seq: null }] },
  };
  assert.deepEqual(projection(j, true).ops, [sample]);
  assert.equal(projection(j, false).ops.length, 3);
  assert.equal(cumulative(projection(j, true)).points.at(-1)?.value, 12000);
  assert.equal(cumulative(projection(j, false)).points.at(-1)?.value, 36000);
});

test('the chart groups simultaneous measurements and flags gaps without inventing zeroes', () => {
  const ops = [
    { ...sample, time: iso(3) },
    { ...sample, time: iso(2), tokens: null, input_tokens: null },
    sample, sample,
  ];
  assert.deepEqual(cumulative({ ...task, ops }), {
    points: [{ at: start + 1, value: 24000 }, { at: start + 3, value: 36000 }],
    missing: true,
  });
  assert.equal(cumulative({ ...task, ops }, defaults).missing, true);
  assert.equal(ops[0].time, iso(3));
});

test('the last cost step uses the same rounding as the task total', () => {
  const ops = Array.from({ length: 100 }, (_, i) => ({
    ...sample, time: iso(i), input_tokens: 1, cached_tokens: 0, output_tokens: 0,
  }));
  const chart = cumulative({ ...task, ops, partial: false }, defaults);
  assert.equal(chart.missing, false);
  assert.equal(chart.points.at(-1)?.value, 2);
  assert.equal(chart.points.at(-1)?.value, estimate(ops, defaults).kopecks);
});

test('projection keeps the frame boundary in history and includes every op live', () => {
  const who = (ops: { role?: string }[]) => ops.map((op) => op.role).sort();
  const first = {
    ...sample,
    role: 'developer#1',
    seq: 1,
    time: iso(100),
    tokens: 1000,
    input_tokens: 800,
    cached_tokens: 100,
    output_tokens: 200,
  };
  const second = {
    ...sample,
    role: 'developer#2',
    seq: 1,
    time: iso(200),
    tokens: 2000,
    input_tokens: 1500,
    cached_tokens: 300,
    output_tokens: 500,
  };
  const later = {
    ...sample,
    role: 'critic',
    seq: 2,
    time: iso(300),
    tokens: 3000,
    input_tokens: 2500,
    cached_tokens: 500,
    output_tokens: 500,
  };
  const j = {
    ...task,
    rev: 1,
    history: [],
    usage: { ...task, ops: [first, second, later] },
  };
  const before = j.usage.ops.map((op) => ({ ...op }));

  const historical = projection(j, true);
  assert.equal(historical.ops.length, 2);
  assert.deepEqual(who(historical.ops), ['developer#1', 'developer#2']);
  assert.equal(totals(historical.ops).total.value, 3000);

  const live = projection(j, false);
  assert.equal(live.ops.length, 3);
  assert.deepEqual(who(live.ops), ['critic', 'developer#1', 'developer#2']);
  assert.equal(totals(live.ops).total.value, 6000);

  assert.equal(j.rev, 1);
  assert.deepEqual(j.usage.ops, before);
});

test('R45 an active task lasts to the fixed current time in live and to the last event in replay', () => {
  const now = start + 12000;
  const running = { ...task, state: 'running', started: iso(0), last: iso(5000) };
  // Live: both areas measure a running task to one and the same current moment.
  assert.equal(elapsed(running, now), 12000);
  // Replay: the same task is measured strictly to its last event, even while it still runs.
  assert.equal(elapsed(running), 5000);
  assert.notEqual(elapsed(running, now), elapsed(running));
});

test('R45 a finished task keeps its duration at completion under a later fixed current time', () => {
  const now = start + 99999;
  const done = { ...task, started: iso(1000), last: iso(9000) };
  assert.equal(closed(done), true);
  // Live and replay both use the completion boundary, so the later moment never extends it.
  assert.equal(elapsed(done, closed(done) ? undefined : now), 8000);
  assert.equal(elapsed(done, closed(done) ? undefined : now), elapsed(done));
  assert.equal(elapsed(done, now), 98999); // only an explicit end would reach the fixed now
});

test('R45 missing or invalid boundaries yield no duration in either area', () => {
  assert.equal(elapsed({ ...task, started: null }), null);
  assert.equal(elapsed({ ...task, last: null }), null);
  assert.equal(elapsed({ ...task, started: iso(9000), last: iso(1000) }), null);
  assert.equal(elapsed(task, start - 1000), null);
  assert.equal(elapsed({ ...task, started: null }, start + 1000), null);
});

test('R45 duration is the boundary difference, not the sum of parallel operations', () => {
  const busy = {
    ...task,
    started: iso(0),
    last: iso(9000),
    ops: [
      { ...sample, time: iso(100) },
      { ...sample, time: iso(200) },
      { ...sample, time: iso(300) },
    ],
  };
  assert.equal(totals(busy.ops).time, 24000000); // 3 × 8 s of overlapping work
  assert.equal(elapsed(busy), 9000);
  assert.equal(elapsed(busy, start + 20000), 20000);
});

test('R45 renderTask draws one shared duration above the chart and in the summary', () => {
  const now = start + 12000;
  const realNow = Date.now;
  const global = globalThis as { document?: unknown };
  const realDocument = global.document;
  const element = () => ({
    hidden: false,
    disabled: false,
    value: 'role',
    textContent: '',
    innerHTML: '',
  });
  const nodes = new Map(
    [
      'liveStats',
      'taskMetrics',
      'loop',
      'liveUnit',
      'liveTime',
      'livePlot',
      'liveTotal',
      'liveBars',
      'liveGroup',
      'taskSummary',
      'taskBreakdown',
    ].map((id) => [id, element()]),
  );
  Date.now = () => now;
  global.document = {
    getElementById: (id: string) => nodes.get(id) ?? element(),
  };
  const chart = () => nodes.get('liveTime')!.textContent;
  const summary = () => nodes.get('taskSummary')!.innerHTML;
  const job = (state: string, started: string | null, last: string | null, ops: object[] = [sample]) => ({
    id: 'a',
    state,
    rev: 1,
    iteration: 1,
    history: [],
    timeline:
      last == null
        ? []
        : [{ kind: 'frame', time: last, seq: 1, iteration: 1, from: 'lead', stage: 'lead', operations: [] }],
    usage: { started, last, ops, partial: false, retries: 0, category: 'general', version: null },
  });
  const both = (
    state: string,
    started: string | null,
    last: string | null,
    replay: boolean,
    expected: string,
    ops: object[] = [sample],
  ) => {
    renderTask(job(state, started, last, ops), 'a', replay);
    assert.equal(chart(), expected, state + ' liveTime at now=' + (now - start) / 1000 + 's');
    assert.ok(
      summary().includes('Длительность</small><b>' + expected + '</b>'),
      state + ' Длительность in taskSummary: ' + summary(),
    );
  };
  try {
    // Live: a running task lasts from its start to the fixed current moment (12 s) in both areas.
    both('running', iso(0), iso(5000), false, '00:12');
    // Replay: the same running task stops strictly at the selected event (5 s).
    both('running', iso(0), iso(5000), true, '00:05');
    // A finished task keeps its completion duration (5 s) under a later fixed now.
    both('merged', iso(0), iso(5000), false, '00:05');
    both('merged', iso(0), iso(5000), true, '00:05');
    // Missing or invalid boundaries leave '—' in both areas.
    both('running', null, iso(5000), false, '—'); // no start, live
    both('running', null, iso(5000), true, '—'); // no start, replay
    both('merged', iso(0), null, false, '—'); // no end, closed task
    both('running', iso(0), null, true, '—'); // no end, replay
    both('merged', iso(9000), iso(1000), false, '—'); // end before start, closed
    both('running', iso(9000), iso(1000), true, '—'); // end before start, replay
    both('running', iso(15000), iso(15000), false, '—'); // now before start, live
    // Parallel operations never sum up: 3 × 8 s of overlapping work stay a boundary difference.
    const busy = [
      { ...sample, time: iso(100) },
      { ...sample, time: iso(200) },
      { ...sample, time: iso(300) },
    ];
    assert.equal(totals(busy).time, 24000000);
    both('running', iso(0), iso(9000), false, '00:12', busy);
    assert.ok(!summary().includes('00:24'), 'summary must not sum parallel operations: ' + summary());
    both('running', iso(0), iso(9000), true, '00:09', busy);
    assert.ok(!summary().includes('00:24'), 'replay summary must not sum parallel operations: ' + summary());
  } finally {
    Date.now = realNow;
    if (realDocument === undefined) delete global.document;
    else global.document = realDocument;
  }
});

test('R46 tasks rows mark incomplete history and keep unmeasured cells distinct from zero', () => {
  const global = globalThis as { document?: unknown };
  const realDocument = global.document;
  global.document = { getElementById: () => ({ value: 'date' }) };
  const withOp = (over: object) => ({ ...sample, ...over });
  const jobs = [
    // Stopped partial task with known tokens.
    { id: 'stop', state: 'stopped', partial: true, ops: [withOp({ tokens: 120, input_tokens: 110, cached_tokens: 20, output_tokens: 10 })] },
    // Background improvement with a known cache hit of zero.
    { id: 'imp', state: 'ready', category: 'improvement', partial: true, ops: [withOp({ tokens: 300, input_tokens: 200, cached_tokens: 0, output_tokens: 100 })] },
    // Partial task with known rework tokens.
    { id: 'part', state: 'merged', partial: true, ops: [withOp({ tokens: 500, input_tokens: 400, cached_tokens: 100, output_tokens: 100, rework: true })] },
    // Partial report without any recorded operation.
    { id: 'empty', state: 'stopped', partial: true, ops: [] },
    // Full report whose measured consumption is a real zero.
    { id: 'zero', state: 'merged', partial: false, ops: [withOp({ tokens: 0, input_tokens: 0, cached_tokens: 0, output_tokens: 0 })] },
    // Full report with an unknown cache share for a single call.
    { id: 'cach', state: 'merged', partial: false, ops: [withOp({ tokens: 700, input_tokens: 700, cached_tokens: null, output_tokens: 0 })] },
  ].map((j) => ({
    id: 'a', state: 'merged', rev: 1, started: iso(0), last: iso(9000), category: 'feature',
    version: null, partial: false, ops: [], returns: 0, retries: 0, iterations: 1, ...j,
  }));
  const mark = ' <b class="warn">Неполная история</b>';
  const link = (id: string, title: string) =>
    '<button class="jobLink" data-job="' + id + '">#' + id + ' · ' + title + '</button>';
  const row = (...v: string[]) => '<tr>' + v.map((x) => '<td>' + x + '</td>').join('') + '</tr>';
  const tableHtml = (timeCol: string, rows: string[]) =>
    '<div class="scroll"><table><thead>' +
    '<tr>' + ['Задача', 'Тип', 'Состояние', timeCol, 'Вход', 'Выход', 'Токены', 'Доработка']
      .map((x) => '<th>' + x + '</th>').join('') + '</tr>' +
    '</thead><tbody>' + rows.join('') + '</tbody></table></div>';
  const closedRows = [
    row(link('stop', 'Новая функция'), 'Новая функция', 'Остановлено' + mark, '00:09', '110', '10', '120', '0'),
    row(link('imp', 'Фоновое улучшение'), 'Фоновое улучшение', 'Локальный коммит' + mark, '00:09', '200', '100', '300', '0'),
    row(link('part', 'Новая функция'), 'Новая функция', 'Слито' + mark, '00:09', '400', '100', '500', '500'),
    row(link('empty', 'Новая функция'), 'Новая функция', 'Остановлено' + mark, '00:09', '—', '—', '—', '—'),
    row(link('zero', 'Новая функция'), 'Новая функция', 'Слито', '00:09', '0', '0', '0', '0'),
    row(link('cach', 'Новая функция'), 'Новая функция', 'Слито', '00:09', '700', '0', '700', '0'),
  ];
  try {
    // The interval list shows every row; the factory table slices to its limit.
    assert.equal(tasks(jobs, jobs.length), tableHtml('Время', closedRows));
    assert.equal(tasks(jobs, 4), tableHtml('Время', closedRows.slice(0, 4)));
    // By operation date the same rows carry operation time instead of duration.
    const live = tasks(jobs, jobs.length, true);
    assert.ok(live.includes('<th>Время операций</th>'));
    assert.ok(live.includes(row(
      link('empty', 'Новая функция'), 'Новая функция', 'Остановлено' + mark,
      '—', '—', '—', '—', '—',
    )));
    assert.ok(live.includes(row(
      link('zero', 'Новая функция'), 'Новая функция', 'Слито', '00:08', '0', '0', '0', '0',
    )));
    assert.ok(live.includes(row(
      link('cach', 'Новая функция'), 'Новая функция', 'Слито', '00:08', '700', '0', '700', '0',
    )));
  } finally {
    if (realDocument === undefined) delete global.document;
    else global.document = realDocument;
  }
});
