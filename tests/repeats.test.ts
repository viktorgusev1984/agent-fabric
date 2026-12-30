import test from 'node:test';
import assert from 'node:assert/strict';
import { repeats } from '../dist/repeats.js';
import type { Example, Filter } from '../dist/repeats.js';

const week = 7 * 24 * 3600 * 1000;
const base = Date.UTC(2026, 0, 5);
const ex = (id: string, project: string, client: string, task: string, at: number): Example => ({
  id,
  project,
  client,
  task,
  at,
});
const filter = (over: Partial<Filter> = {}): Filter => ({
  enabled: true,
  project: 'p1',
  client: 'c1',
  from: base,
  until: base + week,
  exclude: [],
  reject: [],
  ...over,
});

test('one task may recur across explicitly included clients and projects',()=>{
  const rows=[ex('a','p1','c1','report',base),ex('a','p1','c2','report',base),
    ex('b','p2','c2','report',base),ex('c','p2','c3','report',base)];
  assert.deepEqual(repeats(()=>rows,filter({project:['p1','p2'],client:['c1','c2']})),
    [{task:'report',ids:['a','b']}]);
  assert.deepEqual(repeats(()=>assert.fail(),filter({client:[]})),[]);
});

test('three weeks with two retries after failures give three cases of one task', () => {
  const rows = [
    ex('a', 'p1', 'c1', 'deploy', base),
    ex('a', 'p1', 'c1', 'deploy', base + 3600_000),
    ex('b', 'p1', 'c1', 'deploy', base + week),
    ex('b', 'p1', 'c1', 'deploy', base + week + 3600_000),
    ex('c', 'p1', 'c1', 'deploy', base + 2 * week),
    ex('x', 'p1', 'c1', 'docs', base + 500),
  ];
  assert.deepEqual(repeats(() => rows, filter({ until: base + 3 * week })), [
    { task: 'deploy', ids: ['a', 'b', 'c'] },
  ]);
});

test('disabled analysis and invalid parameters return [] without loading', () => {
  let calls = 0;
  const load = () => {
    calls += 1;
    return [];
  };
  const invalid = [
    filter({ enabled: false }),
    filter({ project: '' }),
    filter({ client: '' }),
    filter({ from: Number.NaN }),
    filter({ until: Number.NaN }),
    filter({ from: Infinity }),
    filter({ until: -Infinity }),
    filter({ from: base + week, until: base }),
    filter({ from: base, until: base }),
  ];
  for (const f of invalid) assert.deepEqual(repeats(load, f), []);
  assert.equal(calls, 0);
});

test('only the selected project and client are grouped', () => {
  const rows = [
    ex('a', 'p1', 'c1', 't', base),
    ex('b', 'p1', 'c1', 't', base),
    ex('c', 'p2', 'c1', 't', base),
    ex('d', 'p1', 'c2', 't', base),
    ex('e', 'p2', 'c2', 't', base),
  ];
  assert.deepEqual(repeats(() => rows, filter()), [{ task: 't', ids: ['a', 'b'] }]);
});

test('period is half-open: from included, until excluded', () => {
  const rows = [
    ex('a', 'p1', 'c1', 't', base),
    ex('b', 'p1', 'c1', 't', base + week),
    ex('c', 'p1', 'c1', 't', base + 1),
    ex('d', 'p1', 'c1', 't', base - 1),
  ];
  assert.deepEqual(repeats(() => rows, filter()), [{ task: 't', ids: ['a', 'c'] }]);
});

test('empty ids and tasks are skipped', () => {
  const rows = [
    ex('', 'p1', 'c1', 't', base),
    ex('a', 'p1', 'c1', '', base),
    ex('x', 'p1', 'c1', '', base + 1),
    ex('b', 'p1', 'c1', 't', base),
    ex('c', 'p1', 'c1', 't', base),
  ];
  assert.deepEqual(repeats(() => rows, filter()), [{ task: 't', ids: ['b', 'c'] }]);
});

test('excluded ids do not participate and actual exclusions apply on re-analysis', () => {
  const rows = [
    ex('a', 'p1', 'c1', 't', base),
    ex('b', 'p1', 'c1', 't', base),
    ex('c', 'p1', 'c1', 't', base),
  ];
  assert.deepEqual(repeats(() => rows, filter({ exclude: ['a'] })), [{ task: 't', ids: ['b', 'c'] }]);
  assert.deepEqual(repeats(() => rows, filter({ exclude: ['b'] })), [{ task: 't', ids: ['a', 'c'] }]);
});

test('rejected tasks do not participate', () => {
  const rows = [
    ex('a', 'p1', 'c1', 't1', base),
    ex('b', 'p1', 'c1', 't1', base),
    ex('c', 'p1', 'c1', 't2', base),
    ex('d', 'p1', 'c1', 't2', base),
  ];
  assert.deepEqual(repeats(() => rows, filter({ reject: ['t2'] })), [{ task: 't1', ids: ['a', 'b'] }]);
});

test('repeated attempts with the same id count once and single-case tasks are dropped', () => {
  const rows = [
    ex('a', 'p1', 'c1', 't', base),
    ex('a', 'p1', 'c1', 't', base + 1),
    ex('b', 'p1', 'c1', 't', base + 2),
    ex('c', 'p1', 'c1', 't', base + 3),
    ex('solo', 'p1', 'c1', 'once', base + 4),
    ex('solo', 'p1', 'c1', 'once', base + 5),
  ];
  assert.deepEqual(repeats(() => rows, filter()), [{ task: 't', ids: ['a', 'b', 'c'] }]);
});

test('groups and ids keep the order of first appearance', () => {
  const rows = [
    ex('a2', 'p1', 'c1', 'second', base),
    ex('a1', 'p1', 'c1', 'first', base),
    ex('b2', 'p1', 'c1', 'second', base + 1),
    ex('b1', 'p1', 'c1', 'first', base + 1),
  ];
  assert.deepEqual(repeats(() => rows, filter()), [
    { task: 'second', ids: ['a2', 'b2'] },
    { task: 'first', ids: ['a1', 'b1'] },
  ]);
});

test('records and filter are not mutated', () => {
  const rows = [ex('a', 'p1', 'c1', 't', base), ex('b', 'p1', 'c1', 't', base)];
  const f = filter();
  const snapshot = JSON.stringify({ rows, f });
  repeats(() => rows, f);
  assert.equal(JSON.stringify({ rows, f }), snapshot);
});
