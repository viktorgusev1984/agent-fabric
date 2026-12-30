import { regression, type Regression, type RegressionCase } from '../dist/regression.js';
import test from 'node:test';
import assert from 'node:assert/strict';

const row = (over: Partial<RegressionCase> = {}): RegressionCase => ({
  id: 'c1',
  training: false,
  required: false,
  before: false,
  after: true,
  cost: 10,
  ...over,
});

const base = (over: Partial<Regression> = {}): Regression => ({
  incident: 'INC-1',
  confirmed: true,
  counterexample: 'ce',
  cases: [],
  ...over,
});

test('confirmed incident with an independent improvement alone stays a proposal', () => {
  const input = base({
    cases: [row({ id: 'i1', before: false, after: true, cost: 10 })],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['i1'],
    failures: [],
    cost: 10,
  });
});

test('absence of every admission condition gives only proposal', () => {
  const input = base({
    incident: '',
    confirmed: false,
    cases: [row({ id: 'i1', before: true, after: true, cost: 10 })],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['i1'],
    failures: [],
    cost: 10,
  });
});

test('a training counterexample with the fix stays a proposal without an incident', () => {
  const input = base({
    incident: '',
    confirmed: false,
    cases: [
      row({ id: 'ce', training: true, before: false, after: true, cost: 10 }),
      row({ id: 'i1', before: true, after: true, cost: 5 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['i1'],
    failures: [],
    cost: 5,
  });
});

test('a successful mandatory independent case stays a proposal without improvements', () => {
  const input = base({
    incident: '',
    confirmed: false,
    cases: [row({ id: 'm1', required: true, before: true, after: true, cost: 8 })],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['m1'],
    failures: [],
    cost: 8,
  });
});

test('independent worsening blocks regardless of improvements and incident', () => {
  const input = base({
    cases: [
      row({ id: 'i1', before: false, after: true, cost: 10 }),
      row({ id: 'i2', before: true, after: false, cost: 5 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['i1', 'i2'],
    failures: ['i2'],
    cost: 15,
  });
});

test('mandatory independent failure blocks even with a confirmed incident', () => {
  const input = base({
    cases: [row({ id: 'm1', required: true, before: true, after: false, cost: 7 })],
  });
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['m1'],
    failures: ['m1'],
    cost: 7,
  });
});

test('training cases and counterexample repeats are excluded wherever they appear', () => {
  const input = base({
    cases: [
      row({ id: 't1', training: true, before: true, after: false, cost: 999 }),
      row({ id: 'ce', training: false, before: true, after: false, cost: 999 }),
      row({ id: 'ce', training: false, before: false, after: true, cost: 999 }),
      row({ id: 'i1', before: false, after: true, cost: 10 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['i1'],
    failures: ['ce'],
    cost: 10,
  });
});

test('training ids are excluded regardless of record position', () => {
  const input = base({
    cases: [
      row({ id: 'x', before: true, after: false, cost: 5 }),
      row({ id: 'x', training: true, cost: 5 }),
      row({ id: 'i1', before: false, after: true, cost: 10 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['i1'],
    failures: ['x'],
    cost: 10,
  });
});

test('empty case id blocks the check', () => {
  const input = base({
    cases: [row({ id: '', cost: 10 }), row({ id: 'i1', before: false, after: true, cost: 10 })],
  });
  const result = regression(input);
  assert.equal(result.decision, 'blocked');
  assert.deepEqual(result.failures, ['']);
});

test('identical duplicates are counted once in evidence and cost', () => {
  const input = base({
    cases: [
      row({ id: 'i1', before: false, after: true, cost: 10 }),
      row({ id: 'i1', before: false, after: true, cost: 10 }),
      row({ id: 'i2', before: false, after: true, cost: 5 }),
      row({ id: 'i2', before: false, after: true, cost: 5 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['i1', 'i2'],
    failures: [],
    cost: 15,
  });
});

test('contradictory duplicates block the check', () => {
  const input = base({
    cases: [
      row({ id: 'i1', before: false, after: true, cost: 10 }),
      row({ id: 'i1', before: true, after: false, cost: 10 }),
    ],
  });
  const result = regression(input);
  assert.equal(result.decision, 'blocked');
  assert.deepEqual(result.failures, ['i1']);
});

test('blocking violations take priority over admission conditions', () => {
  const input = base({
    cases: [
      row({ id: 'i1', before: false, after: true, cost: 10 }),
      row({ id: 'i2', required: true, before: false, after: false, cost: 4 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'blocked',
    evidence: ['i1', 'i2'],
    failures: ['i2'],
    cost: 14,
  });
});

test('evidence and failures preserve input order without repeats', () => {
  const input = base({
    cases: [
      row({ id: 'a', before: false, after: true, cost: 1 }),
      row({ id: 'b', before: true, after: false, cost: 2 }),
      row({ id: 'a', before: false, after: true, cost: 1 }),
      row({ id: 'c', required: true, before: true, after: false, cost: 3 }),
      row({ id: 'b', before: true, after: false, cost: 2 }),
    ],
  });
  const result = regression(input);
  assert.equal(result.decision, 'blocked');
  assert.deepEqual(result.evidence, ['a', 'b', 'c']);
  assert.deepEqual(result.failures, ['b', 'c']);
  assert.equal(result.cost, 6);
});

test('cost sums the expenses of unique independent cases', () => {
  const input = base({
    cases: [
      row({ id: 'i1', before: false, after: true, cost: 10 }),
      row({ id: 'i2', before: false, after: true, cost: 0 }),
      row({ id: 'i3', before: false, after: true, cost: 2.5 }),
      row({ id: 'i1', before: false, after: true, cost: 10 }),
    ],
  });
  const result = regression(input);
  assert.equal(result.cost, 12.5);
  assert.equal(result.decision, 'proposal');
});

test('missing cost makes cost null and excludes review', () => {
  const input = base({
    cases: [
      row({ id: 'i1', before: false, after: true, cost: 10 }),
      row({ id: 'i2', before: false, after: true, cost: null }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['i1', 'i2'],
    failures: [],
    cost: null,
  });
});

test('negative, NaN and infinite costs give cost null', () => {
  const neg = regression(base({ cases: [row({ id: 'i1', before: false, after: true, cost: -1 })] }));
  assert.equal(neg.decision, 'proposal');
  assert.equal(neg.cost, null);
  const nan = regression(base({ cases: [row({ id: 'i1', before: false, after: true, cost: NaN })] }));
  assert.equal(nan.cost, null);
  assert.equal(nan.decision, 'proposal');
  const inf = regression(base({ cases: [row({ id: 'i1', before: false, after: true, cost: Infinity })] }));
  assert.equal(inf.cost, null);
});

test('sum overflow gives cost null', () => {
  const input = base({
    cases: [
      row({ id: 'i1', before: false, after: true, cost: Number.MAX_VALUE }),
      row({ id: 'i2', before: false, after: true, cost: Number.MAX_VALUE }),
    ],
  });
  const result = regression(input);
  assert.equal(result.decision, 'proposal');
  assert.equal(result.cost, null);
});

test('costs of excluded cases do not influence the result', () => {
  const input = base({
    cases: [
      row({ id: 't1', training: true, before: false, after: true, cost: -500 }),
      row({ id: 'ce', training: false, before: false, after: true, cost: -300 }),
      row({ id: 'i1', before: false, after: true, cost: 10 }),
    ],
  });
  assert.deepEqual(regression(input), {
    decision: 'proposal',
    evidence: ['i1'],
    failures: [],
    cost: 10,
  });
});

test('regression does not mutate the input', () => {
  const cases: RegressionCase[] = [
    row({ id: 'i1', before: false, after: true, cost: 10 }),
    row({ id: 'i2', before: true, after: false, cost: 5 }),
    row({ id: '', cost: 3 }),
  ];
  const input: Regression = { incident: 'INC-1', confirmed: true, counterexample: 'ce', cases };
  const snapshot = JSON.stringify(input);
  regression(input);
  assert.equal(JSON.stringify(input), snapshot);
});

test('only the conjunction of all admission conditions allows review', () => {
  for (let mask = 0; mask < 32; ++mask) {
    const input = base({
      confirmed: Boolean(mask & 1),
      cases: [
        row({id:'ce',training:true,before:!(mask & 2)}),
        row({before:!(mask & 4)}),
        row({id:'check',before:true,required:Boolean(mask & 8),cost:mask & 16 ? 2 : null}),
      ],
    });
    const result = regression(input);
    assert.equal(result.decision, mask === 31 ? 'review' : 'proposal', String(mask));
    assert.deepEqual(result.evidence, ['c1','check']);
    if (mask === 31) {
      assert.equal(result.cost, 12);
      assert.equal(regression({...input,incident:' '}).decision, 'proposal');
      input.cases.push(row({id:'broken',before:true,after:false}));
      assert.equal(regression(input).decision, 'blocked');
    }
  }
});

test('all duplicate groups are checked before training exclusions and costing', () => {
  const examples = [
    row({id:'ce',training:true}),
    row({id:'ce',training:true,after:false}),
    row({id:'   '})
  ];
  for (const cost of [null,NaN,Infinity,-1,12]) {
    const pair = [row(),row({cost})];
    for (const order of [pair,[...pair].reverse()]) {
      assert.deepEqual(regression(base({cases:[...order,...examples]})), {
        decision:'blocked',evidence:['c1'],failures:['c1','ce',''],cost:null
      });
    }
  }
});
