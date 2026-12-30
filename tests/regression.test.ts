import test from 'node:test';
import assert from 'node:assert/strict';
import { regression } from '../dist/regression.js';
import type { Regression, RegressionCase } from '../dist/regression.js';

const cx = (over: Partial<RegressionCase> = {}): RegressionCase => ({
  id: 'c1',
  training: false,
  required: false,
  before: false,
  after: false,
  cost: 1,
  ...over,
});

// Every review prerequisite is met: a fixed training counterexample, an
// independent improvement (c1) and a successful required case (c2).
const ready = (over: Partial<Regression> = {}, extra: RegressionCase[] = []): Regression => ({
  incident: 'counter wrong after retry',
  confirmed: true,
  counterexample: 'c0',
  cases: [
    cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
    cx({ id: 'c1', before: false, after: true, cost: 3 }),
    cx({ id: 'c2', required: true, before: false, after: true, cost: 4 }),
    ...extra,
  ],
  ...over,
});

test('all decisions are reachable: review, proposal and blocked', () => {
  assert.deepEqual(regression(ready()), {
    decision: 'review',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
  assert.equal(regression(ready({ incident: '' })).decision, 'proposal');
  assert.equal(regression(ready({}, [cx({ id: 'c3', before: true, after: false, cost: 5 })])).decision, 'blocked');
});

test('missing incident alone gives proposal', () => {
  assert.deepEqual(regression(ready({ incident: '' })), {
    decision: 'proposal',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
});

test('unconfirmed incident alone gives proposal', () => {
  assert.deepEqual(regression(ready({ confirmed: false })), {
    decision: 'proposal',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
});

test('missing training counterexample alone gives proposal', () => {
  const input = ready({ cases: [cx({ id: 'c1', before: false, after: true, cost: 3 }), cx({ id: 'c2', required: true, before: false, after: true, cost: 4 })] });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
});

test('training counterexample without a fix alone gives proposal', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: true, after: false, cost: 2 }),
      cx({ id: 'c1', before: false, after: true, cost: 3 }),
      cx({ id: 'c2', required: true, before: false, after: true, cost: 4 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
});

test('missing independent improvement alone gives proposal', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 'c1', before: false, after: false, cost: 3 }),
      cx({ id: 'c2', required: true, before: true, after: true, cost: 4 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
});

test('missing successful required independent case alone gives proposal', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 'c1', before: false, after: true, cost: 3 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c1'],
    failures: [],
    cost: 3,
  });
});

test('unknown independent cost alone gives proposal', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 'c1', before: false, after: true, cost: 3 }),
      cx({ id: 'c2', required: true, before: false, after: true, cost: null }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: null,
  });
});

test('one independent case satisfying both improvement and required success gives review', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 'c1', required: true, before: false, after: true, cost: 3 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'review',
    evidence: ['c1'],
    failures: [],
    cost: 3,
  });
});

test('improvement and required success satisfied by separate cases give review', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 'c1', before: false, after: true, cost: 3 }),
      cx({ id: 'c2', required: true, before: true, after: true, cost: 4 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'review',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
});

test('improvement without required success gives proposal', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 'c1', before: false, after: true, cost: 3 }),
    ],
  });
  assert.equal(regression(input).decision, 'proposal');
});

test('required success without improvement gives proposal', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 'c2', required: true, before: true, after: true, cost: 4 }),
    ],
  });
  assert.equal(regression(input).decision, 'proposal');
});

test('a regression blocks regardless of improvements', () => {
  const input = ready({}, [cx({ id: 'c3', before: true, after: false, cost: 5 })]);
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['c1', 'c2', 'c3'],
    failures: ['regression on "c3"'],
    cost: 12,
  });
});

test('a failed required independent case blocks', () => {
  const input = ready({}, [cx({ id: 'c3', required: true, before: false, after: false, cost: 5 })]);
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['c1', 'c2', 'c3'],
    failures: ['required case "c3" failed'],
    cost: 12,
  });
});

test('blocked wins over missing prerequisites and unknown costs', () => {
  const input = ready(
    { incident: '' },
    [cx({ id: 'c3', before: true, after: false, cost: null })],
  );
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['c1', 'c2', 'c3'],
    failures: ['regression on "c3"'],
    cost: null,
  });
});

test('a neutral non-required case does not block', () => {
  const input = ready({}, [cx({ id: 'c3', before: false, after: false, cost: 5 })]);
  assert.deepEqual(regression(input), {
    decision: 'review',
    evidence: ['c1', 'c2', 'c3'],
    failures: [],
    cost: 12,
  });
});

test('training cases are excluded from evidence, violations and cost', () => {
  const input = ready({}, [
    cx({ id: 'c3', training: true, before: true, after: false, cost: 100 }),
    cx({ id: 't1', training: true, before: false, after: true, cost: 50 }),
  ]);
  assert.deepEqual(regression(input), {
    decision: 'review',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
});

test('a training improvement does not count as an independent improvement', () => {
  const input = ready({
    cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 't1', training: true, before: false, after: true, cost: 3 }),
      cx({ id: 'c2', required: true, before: true, after: true, cost: 4 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c2'],
    failures: [],
    cost: 4,
  });
});

test('repeats of the counterexample are excluded, even without training', () => {
  const input = ready({}, [
    cx({ id: 'c0', before: true, after: false, cost: 99 }),
    cx({ id: 'c0', before: false, after: true, cost: 88 }),
  ]);
  assert.deepEqual(regression(input), {
    decision: 'review',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 7,
  });
});

test('an empty id blocks the evaluation', () => {
  const input = ready({}, [cx({ id: '', before: false, after: true, cost: 5 })]);
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['c1', 'c2'],
    failures: ['empty id'],
    cost: 7,
  });
});

test('an ambiguous duplicate id blocks the evaluation', () => {
  const input = ready({}, [cx({ id: 'c1', before: false, after: true, cost: 3 })]);
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['c1', 'c2', 'c1'],
    failures: ['duplicate id "c1"'],
    cost: 10,
  });
});

test('evidence keeps the entry order of independent cases', () => {
  const input = ready({ cases: [
    cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
    cx({ id: 'c3', before: false, after: false, cost: 1 }),
    cx({ id: 't1', training: true, before: false, after: true, cost: 50 }),
    cx({ id: 'c1', before: false, after: true, cost: 3 }),
    cx({ id: 'c0', before: false, after: true, cost: 60 }),
    cx({ id: 'c2', required: true, before: false, after: true, cost: 4 }),
  ] });
  assert.deepEqual(regression(input), {
    decision: 'review',
    evidence: ['c3', 'c1', 'c2'],
    failures: [],
    cost: 8,
  });
});

test('failures keep the entry order of violations', () => {
  const input = ready({}, [
    cx({ id: 'a', before: true, after: false, cost: 1 }),
    cx({ id: 'b', required: true, before: false, after: false, cost: 2 }),
    cx({ id: 'c', required: true, before: true, after: false, cost: 3 }),
  ]);
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['c1', 'c2', 'a', 'b', 'c'],
    failures: [
      'regression on "a"',
      'required case "b" failed',
      'regression on "c"',
      'required case "c" failed',
    ],
    cost: 13,
  });
});

test('failures interleave id and result violations by entry order', () => {
  const input = ready({ cases: [
    cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
    cx({ id: 'x', before: false, after: true, cost: 1 }),
    cx({ id: '', before: false, after: true, cost: 1 }),
    cx({ id: 'a', before: true, after: false, cost: 1 }),
  ] });
  assert.deepEqual(regression(input).failures, ['empty id', 'regression on "a"']);
});

test('cost sums only independent cases and keeps zero costs', () => {
  const input = ready({ cases: [
    cx({ id: 'c0', training: true, before: false, after: true, cost: 100 }),
    cx({ id: 'c1', before: false, after: true, cost: 0 }),
    cx({ id: 'c2', required: true, before: false, after: true, cost: 0 }),
  ] });
  assert.deepEqual(regression(input), {
    decision: 'review',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 0,
  });
});

test('a null independent cost gives null cost', () => {
  const input = ready({}, [cx({ id: 'c3', before: false, after: true, cost: null })]);
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c1', 'c2', 'c3'],
    failures: [],
    cost: null,
  });
});

test('a negative independent cost gives null cost', () => {
  const input = ready({ cases: [
    cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
    cx({ id: 'c1', before: false, after: true, cost: -1 }),
    cx({ id: 'c2', required: true, before: false, after: true, cost: 4 }),
  ] });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: null,
  });
});

test('non-finite costs give null cost', () => {
  for (const bad of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
    const input = ready({ cases: [
      cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
      cx({ id: 'c1', before: false, after: true, cost: bad }),
      cx({ id: 'c2', required: true, before: false, after: true, cost: 4 }),
    ] });
    assert.equal(regression(input).cost, null);
  }
});

test('large but finite summed costs give a known sum and review', () => {
  const input = ready({ cases: [
    cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
    cx({ id: 'c1', before: false, after: true, cost: Number.MAX_SAFE_INTEGER }),
    cx({ id: 'c2', required: true, before: false, after: true, cost: Number.MAX_SAFE_INTEGER }),
  ] });
  assert.deepEqual(regression(input), {
    decision: 'review',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: 18014398509481982,
  });
});

test('overflow while summing costs gives null cost and proposal', () => {
  const input = ready({ cases: [
    cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
    cx({ id: 'c1', before: false, after: true, cost: 1e308 }),
    cx({ id: 'c2', required: true, before: false, after: true, cost: 1e308 }),
  ] });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['c1', 'c2'],
    failures: [],
    cost: null,
  });
});

test('no independent cases gives proposal with a zero cost', () => {
  const input = ready({ cases: [
    cx({ id: 'c0', training: true, before: false, after: true, cost: 2 }),
  ] });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: [],
    failures: [],
    cost: 0,
  });
});