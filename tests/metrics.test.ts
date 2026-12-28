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
} from '../dist/metrics.js';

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
