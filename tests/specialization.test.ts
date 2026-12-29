import { assess, type Trial } from '../dist/specialization.js';
import test from 'node:test';
import assert from 'node:assert/strict';

const row = (over: Partial<Trial> = {}): Trial => ({
  id: 't1',
  training: false,
  inScope: true,
  expected: 'ok',
  baseline: 'ok',
  candidate: 'ok',
  usedCandidate: true,
  ...over,
});

test('valid data on new weeks admits specialization and counts both sides', () => {
  const rows: Trial[] = [
    row({ id: 'w1', expected: 'ok', baseline: 'ok', candidate: 'ok', usedCandidate: true, inScope: true }),
    row({ id: 'w2', expected: 'ok', baseline: 'ok', candidate: 'ok', usedCandidate: true, inScope: true }),
    row({ id: 'w3', expected: 'ok', baseline: 'ok', candidate: 'stale', usedCandidate: false, inScope: false }),
    row({ id: 'w4', expected: 'ok', baseline: 'ok', candidate: 'anything', usedCandidate: false, inScope: false }),
  ];
  assert.deepEqual(assess(rows), { allowed: true, failures: [], inside: 2, outside: 2 });
});

test('empty set or a missing side of the boundary forbids admission', () => {
  assert.deepEqual(assess([]), { allowed: false, failures: [], inside: 0, outside: 0 });
  const insideOnly = assess([row({ id: 'i1' }), row({ id: 'i2' })]);
  assert.equal(insideOnly.allowed, false);
  assert.deepEqual([insideOnly.inside, insideOnly.outside], [2, 0]);
  const outsideOnly = assess([row({ id: 'o1', inScope: false, usedCandidate: false })]);
  assert.equal(outsideOnly.allowed, false);
  assert.deepEqual([outsideOnly.inside, outsideOnly.outside], [0, 1]);
});

test('baseline must match expected on both sides of the boundary', () => {
  const inside = assess([row({ id: 'i1', baseline: 'wrong' }), row({ id: 'o1', inScope: false, usedCandidate: false })]);
  assert.equal(inside.allowed, false);
  assert.deepEqual(inside.failures, ['i1']);
  const outside = assess([row({ id: 'i1' }), row({ id: 'o1', inScope: false, usedCandidate: false, baseline: 'wrong' })]);
  assert.equal(outside.allowed, false);
  assert.deepEqual(outside.failures, ['o1']);
});

test('routing inside requires a called candidate with a correct result', () => {
  const notCalled = assess([row({ id: 'i1', usedCandidate: false }), row({ id: 'o1', inScope: false, usedCandidate: false })]);
  assert.equal(notCalled.allowed, false);
  assert.deepEqual(notCalled.failures, ['i1']);
  const wrongResult = assess([row({ id: 'i1', candidate: 'wrong' }), row({ id: 'o1', inScope: false, usedCandidate: false })]);
  assert.equal(wrongResult.allowed, false);
  assert.deepEqual(wrongResult.failures, ['i1']);
});

test('routing outside forbids a candidate call even with a correct result', () => {
  const called = assess([row({ id: 'i1' }), row({ id: 'o1', inScope: false, usedCandidate: true, candidate: 'ok' })]);
  assert.equal(called.allowed, false);
  assert.deepEqual(called.failures, ['o1']);
  const untouched = assess([row({ id: 'i1' }), row({ id: 'o1', inScope: false, usedCandidate: false, candidate: 'wrong' })]);
  assert.equal(untouched.allowed, true);
  assert.deepEqual(untouched.failures, []);
});

test('training and empty ids are excluded from counts and failures', () => {
  const rows: Trial[] = [
    row({ id: 'x', training: true, inScope: true, usedCandidate: false, baseline: 'bad' }),
    row({ id: 'x', training: false, inScope: false, usedCandidate: true }),
    row({ id: '', inScope: true, usedCandidate: false, baseline: 'bad' }),
    row({ id: 'i1' }),
    row({ id: 'o1', inScope: false, usedCandidate: false }),
  ];
  assert.deepEqual(assess(rows), { allowed: true, failures: [], inside: 1, outside: 1 });
});

test('identical duplicates neither increase counters nor create errors', () => {
  const rows: Trial[] = [
    row({ id: 'i1' }),
    row({ id: 'i1' }),
    row({ id: 'o1', inScope: false, usedCandidate: false }),
    row({ id: 'o1', inScope: false, usedCandidate: false }),
  ];
  assert.deepEqual(assess(rows), { allowed: true, failures: [], inside: 1, outside: 1 });
});

test('outside duplicates differing only in the uncalled candidate result are admitted', () => {
  const rows: Trial[] = [
    row({ id: 'i1' }),
    row({ id: 'o1', inScope: false, usedCandidate: false, candidate: 'first' }),
    row({ id: 'o1', inScope: false, usedCandidate: false, candidate: 'second' }),
  ];
  assert.deepEqual(assess(rows), { allowed: true, failures: [], inside: 1, outside: 1 });
});

test('inside duplicates with different mandatory candidate results are contradictory', () => {
  const rows: Trial[] = [
    row({ id: 'i1', candidate: 'ok' }),
    row({ id: 'i1', candidate: 'wrong' }),
    row({ id: 'o1', inScope: false, usedCandidate: false }),
  ];
  const verdict = assess(rows);
  assert.equal(verdict.allowed, false);
  assert.deepEqual(verdict.failures, ['i1']);
  assert.deepEqual([verdict.inside, verdict.outside], [1, 1]);
});

test('contradictory duplicates forbid admission and list the id once', () => {
  const rows: Trial[] = [
    row({ id: 'i1' }),
    row({ id: 'o1', inScope: false, usedCandidate: false }),
    row({ id: 'i1', usedCandidate: false }),
    row({ id: 'o1', inScope: false, usedCandidate: true }),
  ];
  const verdict = assess(rows);
  assert.equal(verdict.allowed, false);
  assert.deepEqual(verdict.failures, ['i1', 'o1']);
  assert.deepEqual([verdict.inside, verdict.outside], [1, 1]);
});

test('counters count unique independent ids only', () => {
  const rows: Trial[] = [
    row({ id: 'i1' }),
    row({ id: 'i2' }),
    row({ id: 'i2' }),
    row({ id: 'o1', inScope: false, usedCandidate: false }),
    row({ id: 'o1', inScope: false, usedCandidate: false }),
    row({ id: 'o2', inScope: false, usedCandidate: false }),
  ];
  assert.deepEqual(assess(rows), { allowed: true, failures: [], inside: 2, outside: 2 });
});

test('one id with several violations appears once in failures', () => {
  const rows: Trial[] = [
    row({ id: 'i1', baseline: 'bad', usedCandidate: false }),
    row({ id: 'o1', inScope: false, usedCandidate: false }),
  ];
  const verdict = assess(rows);
  assert.equal(verdict.allowed, false);
  assert.deepEqual(verdict.failures, ['i1']);
});