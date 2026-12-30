import test from 'node:test';
import assert from 'node:assert/strict';
import { shadow, type Shadow, type Variant } from '../dist/shadow.js';

const variant = (over: Partial<Variant> = {}): Variant => ({
  route: 'A',
  step: 's',
  contract: 'c',
  passed: true,
  run: 5,
  queue: 2,
  transfer: 1,
  cost: 10,
  ...over,
});

const sample = (id: string, over: Partial<Shadow['samples'][number]> = {}): Shadow['samples'][number] => ({
  id,
  required: true,
  allowed: true,
  before: variant(),
  after: variant({ route: 'B', run: 2, queue: 1, transfer: 0, cost: 5 }),
  ...over,
});

// Two samples, each: before time 5+2+1=8, after time 2+1+0=3; cost 10 -> 5.
const base = (over: Partial<Shadow> = {}): Shadow => ({
  kind: 'route',
  metric: 'time',
  risk: 'high',
  window: '2w',
  rollback: 'restore route A',
  controls: ['a', 'b'],
  samples: [sample('a'), sample('b')],
  ...over,
});

test('equal large integer totals retain the exact integer value of each component', () => {
  const row = sample('a');
  Object.assign(row.before, {run: 1e18, queue: 208, transfer: 0});
  Object.assign(row.after, {run: 1e18 + 128, queue: 80, transfer: 0});
  const r = shadow(base({controls: ['a'], samples: [row]}));
  assert.equal(r.decision, 'insufficient');
  assert.equal(r.before, r.after);
  assert.equal(r.before, 1e18 + 208);
});

test('overflow is detected before rounding back to the largest finite number', () => {
  for (const extra of [1e292, 1, Number.MIN_VALUE]) {
    const row = sample('a');
    Object.assign(row.before, {run: Number.MAX_VALUE, queue: extra, transfer: 0});
    const r = shadow(base({controls: ['a'], samples: [row]}));
    assert.equal(r.decision, 'insufficient');
    assert.equal(r.before, null);
    assert.equal(r.after, 3);
    row.before.queue = 0;
    assert.equal(shadow(base({controls: ['a'], samples: [row]})).before, Number.MAX_VALUE);
  }
});

test('route mode with a strict time improvement recommends a pilot', () => {
  const r = shadow(base());
  assert.equal(r.decision, 'pilot');
  assert.deepEqual(r.failures, []);
  assert.equal(r.before, 16);
  assert.equal(r.after, 6);
});

test('operation mode replaces only the step and keeps the route', () => {
  const op = (over: Partial<Variant> = {}) => variant({ step: 'op', run: 2, queue: 1, transfer: 0, ...over });
  const r = shadow(
    base({
      kind: 'operation',
      samples: [
        sample('a', { before: variant({ step: 'm' }), after: op() }),
        sample('b', { before: variant({ step: 'm' }), after: op() }),
      ],
    }),
  );
  assert.equal(r.decision, 'pilot');
  assert.deepEqual(r.failures, []);
  assert.equal(r.before, 16);
  assert.equal(r.after, 6);
});

test('cost metric sums the full cost and ignores other components', () => {
  const r = shadow(base({ metric: 'cost', samples: [sample('a'), sample('b', { after: variant({ route: 'B', cost: 7 }) })] }));
  assert.equal(r.decision, 'pilot');
  assert.equal(r.before, 20);
  assert.equal(r.after, 12);
});

test('time metric ignores cost, including unknown cost', () => {
  const r = shadow(
    base({
      samples: [
        sample('a', { before: variant({ cost: null }) }),
        sample('b', { after: variant({ route: 'B', run: 2, queue: 1, transfer: 0, cost: null }) }),
      ],
    }),
  );
  assert.equal(r.decision, 'pilot');
  assert.equal(r.before, 16);
  assert.equal(r.after, 6);
});

test('an equal or increased total never recommends a pilot', () => {
  const equal = shadow(
    base({ samples: [sample('a'), sample('b', { after: variant({ route: 'B', run: 10, queue: 2, transfer: 1 }) })] }),
  );
  assert.equal(equal.decision, 'insufficient');
  assert.deepEqual(equal.failures, []);
  assert.equal(equal.before, 16);
  assert.equal(equal.after, 16);
  const worse = shadow(
    base({ samples: [sample('a'), sample('b', { after: variant({ route: 'B', run: 14, queue: 2, transfer: 1 }) })] }),
  );
  assert.equal(worse.decision, 'insufficient');
  assert.equal(worse.before, 16);
  assert.equal(worse.after, 20);
});

test('permuted fractional components with equal totals are not a pilot', () => {
  const r = shadow(
    base({
      controls: ['a'],
      samples: [
        sample('a', {
          before: variant({ run: 0.1, queue: 0.2, transfer: 0.3 }),
          after: variant({ route: 'B', run: 0.3, queue: 0.2, transfer: 0.1 }),
        }),
      ],
    }),
  );
  assert.equal(r.decision, 'insufficient');
  assert.deepEqual(r.failures, []);
  assert.equal(r.before, r.after);
});

test('a sparse controls array of length 1 admits no pilot without a control id', () => {
  const r = shadow(
    base({
      controls: new Array(1),
      samples: [sample('a')],
    }),
  );
  assert.equal(r.decision, 'insufficient');
  assert.deepEqual(r.failures, []);
  assert.equal(r.before, 8);
  assert.equal(r.after, 3);
});

test('a sparse samples array with one control id is insufficient without metrics', () => {
  const r = shadow(
    base({
      controls: ['a'],
      samples: new Array(1),
    }),
  );
  assert.equal(r.decision, 'insufficient');
  assert.deepEqual(r.failures, []);
  assert.equal(r.before, null);
  assert.equal(r.after, null);
});

test('equal fractional time sums with different components are not a pilot', () => {
  const r = shadow(
    base({
      controls: ['a'],
      samples: [
        sample('a', {
          before: variant({ run: 0.1, queue: 0.2, transfer: 0.3 }),
          after: variant({ route: 'B', run: 0.1, queue: 0.25, transfer: 0.25 }),
        }),
      ],
    }),
  );
  assert.equal(r.decision, 'insufficient');
  assert.deepEqual(r.failures, []);
  assert.equal(r.before, 0.6);
  assert.equal(r.after, 0.6);
});

test('equal fractional cost sums with different terms are not a pilot', () => {
  const r = shadow(
    base({
      metric: 'cost',
      samples: [
        sample('a', { before: variant({ cost: 0.1 }), after: variant({ route: 'B', cost: 0.25 }) }),
        sample('b', { before: variant({ cost: 0.5 }), after: variant({ route: 'B', cost: 0.35 }) }),
      ],
    }),
  );
  assert.equal(r.decision, 'insufficient');
  assert.deepEqual(r.failures, []);
  assert.equal(r.before, 0.6);
  assert.equal(r.after, 0.6);
});

test('a small real time improvement still admits a pilot', () => {
  const r = shadow(
    base({
      controls: ['a'],
      samples: [
        sample('a', {
          before: variant({ run: 0.1, queue: 0.2, transfer: 0.3 }),
          after: variant({ route: 'B', run: 0.1, queue: 0.2, transfer: 0.29 }),
        }),
      ],
    }),
  );
  assert.equal(r.decision, 'pilot');
  assert.deepEqual(r.failures, []);
  assert.ok(r.before !== null && r.after !== null && r.after < r.before);
});

test('a disallowed placement blocks the change regardless of the gain', () => {
  const r = shadow(base({ samples: [sample('a'), sample('b', { allowed: false })] }));
  assert.equal(r.decision, 'blocked');
  assert.deepEqual(r.failures, ['b']);
  assert.equal(r.before, 16);
  assert.equal(r.after, 6);
});

test('route mode requires non-empty placements that change with a preserved step', () => {
  const unchanged = shadow(base({ samples: [sample('a', { after: variant({ run: 2, queue: 1, transfer: 0 }) }), sample('b')] }));
  assert.equal(unchanged.decision, 'blocked');
  assert.deepEqual(unchanged.failures, ['a']);
  const mixed = shadow(
    base({ samples: [sample('a', { after: variant({ route: 'B', step: 'other', run: 2, queue: 1, transfer: 0 }) }), sample('b')] }),
  );
  assert.equal(mixed.decision, 'blocked');
  assert.deepEqual(mixed.failures, ['a']);
  const emptyRoute = shadow(
    base({ samples: [sample('a', { before: variant({ route: '' }), after: variant({ route: 'B', run: 2, queue: 1, transfer: 0 }) }), sample('b')] }),
  );
  assert.equal(emptyRoute.decision, 'blocked');
  assert.deepEqual(emptyRoute.failures, ['a']);
});

test('operation mode requires a step change on an unchanged route', () => {
  const op = (after: Partial<Variant>) =>
    base({
      kind: 'operation',
      samples: [
        sample('a', { before: variant({ step: 'm' }), after: variant({ step: 'op', run: 2, queue: 1, transfer: 0, ...after }) }),
        sample('b', { before: variant({ step: 'm' }), after: variant({ step: 'op', run: 2, queue: 1, transfer: 0 }) }),
      ],
    });
  const routeChanged = shadow(op({ route: 'C' }));
  assert.equal(routeChanged.decision, 'blocked');
  assert.deepEqual(routeChanged.failures, ['a']);
  const stepKept = shadow(op({ step: 'm' }));
  assert.equal(stepKept.decision, 'blocked');
  assert.deepEqual(stepKept.failures, ['a']);
  const emptyStep = shadow(op({ step: '' }));
  assert.equal(emptyStep.decision, 'blocked');
  assert.deepEqual(emptyStep.failures, ['a']);
});

test('an incompatible contract blocks the change', () => {
  const r = shadow(
    base({ samples: [sample('a', { after: variant({ route: 'B', contract: 'other', run: 2, queue: 1, transfer: 0 }) }), sample('b')] }),
  );
  assert.equal(r.decision, 'blocked');
  assert.deepEqual(r.failures, ['a']);
});

test('a drop from a passed result to a failed one blocks the change', () => {
  const r = shadow(
    base({ samples: [sample('a', { after: variant({ route: 'B', passed: false, run: 2, queue: 1, transfer: 0 }) }), sample('b')] }),
  );
  assert.equal(r.decision, 'blocked');
  assert.deepEqual(r.failures, ['a']);
});

test('a required sample must pass in the candidate', () => {
  const failed = shadow(
    base({
      samples: [
        sample('a', { before: variant({ passed: false }), after: variant({ route: 'B', passed: false, run: 2, queue: 1, transfer: 0 }) }),
        sample('b'),
      ],
    }),
  );
  assert.equal(failed.decision, 'blocked');
  assert.deepEqual(failed.failures, ['a']);
  const optional = shadow(
    base({
      samples: [
        sample('a', { required: false, before: variant({ passed: false }), after: variant({ route: 'B', passed: false, run: 2, queue: 1, transfer: 0 }) }),
        sample('b'),
      ],
    }),
  );
  assert.equal(optional.decision, 'pilot');
});

test('a failed before result that passes after does not block', () => {
  const r = shadow(
    base({ samples: [sample('a', { before: variant({ passed: false }), after: variant({ route: 'B', run: 2, queue: 1, transfer: 0 }) }), sample('b')] }),
  );
  assert.equal(r.decision, 'pilot');
  assert.deepEqual(r.failures, []);
});

test('several violations of one sample are reported once', () => {
  const r = shadow(
    base({
      samples: [
        sample('a', {
          allowed: false,
          after: variant({ route: 'A', contract: 'other', passed: false, run: 2, queue: 1, transfer: 0 }),
        }),
        sample('b'),
      ],
    }),
  );
  assert.equal(r.decision, 'blocked');
  assert.deepEqual(r.failures, ['a']);
});

test('missing admission conditions make the comparison insufficient', () => {
  const patches: Partial<Shadow>[] = [
    { risk: '' },
    { window: '' },
    { rollback: '' },
    { risk: '   ' },
    { controls: [] },
    { controls: ['a'] },
    { controls: ['a', 'b', 'c'] },
    { controls: ['a', 'a'] },
    { controls: ['', 'b'] },
    { samples: [] },
    { samples: [sample('a'), sample('a')] },
    { samples: [sample('a', { required: false }), sample('b', { required: false })] },
  ];
  for (const patch of patches) {
    const r = shadow(base(patch));
    assert.equal(r.decision, 'insufficient', JSON.stringify(patch));
    assert.deepEqual(r.failures, [], JSON.stringify(patch));
  }
});

test('invalid measurements and overflow exclude a pilot and yield null', () => {
  const cases: Partial<Shadow>[] = [
    { samples: [sample('a', { after: variant({ route: 'B', run: -1, queue: 1, transfer: 0 }) }), sample('b')] },
    { samples: [sample('a', { after: variant({ route: 'B', run: NaN, queue: 1, transfer: 0 }) }), sample('b')] },
    { samples: [sample('a', { after: variant({ route: 'B', run: 1, queue: Infinity, transfer: 0 }) }), sample('b')] },
    { samples: [sample('a', { before: variant({ run: 1e308, queue: 1e308, transfer: 1e308 }) }), sample('b')] },
    {
      samples: [
        sample('a', { before: variant({ run: 1e308, queue: 0, transfer: 0 }) }),
        sample('b', { before: variant({ run: 1e308, queue: 0, transfer: 0 }) }),
      ],
    },
    { metric: 'cost', samples: [sample('a', { after: variant({ route: 'B', cost: null }) }), sample('b')] },
    { metric: 'cost', samples: [sample('a', { after: variant({ route: 'B', cost: -5 }) }), sample('b')] },
    { metric: 'cost', samples: [sample('a', { after: variant({ route: 'B', cost: Infinity }) }), sample('b')] },
  ];
  for (const patch of cases) {
    const r = shadow(base(patch));
    assert.equal(r.decision, 'insufficient', JSON.stringify(patch));
    assert.ok(r.before === null || r.after === null, JSON.stringify(patch));
    assert.ok(r.before === null || Number.isFinite(r.before), JSON.stringify(patch));
    assert.ok(r.after === null || Number.isFinite(r.after), JSON.stringify(patch));
  }
});

test('shadow does not mutate its input', () => {
  const s = base();
  const snapshot = structuredClone(s);
  shadow(s);
  assert.deepEqual(s, snapshot);
});
