import test from 'node:test';
import assert from 'node:assert/strict';
import { payback } from '../dist/payback.js';

const base = {
  count: 10,
  labor: 8,
  setup: 120,
  maintenance: 10,
  run: 3,
  review: 0,
  risk: 0,
  once: false,
};

test('recurring work with a positive saving pays back the setup', () => {
  assert.deepEqual(payback(base), { manual: 80, monthly: 40, saving: 40, months: 3, reason: 'ok' });
});

test('a loss has no payback period', () => {
  assert.deepEqual(payback({ ...base, count: 1 }), { manual: 8, monthly: 13, saving: -5, months: null, reason: 'loss' });
});

test('review and risk are charged per task', () => {
  assert.deepEqual(payback({ ...base, review: 2, risk: 1 }), { manual: 80, monthly: 70, saving: 10, months: 12, reason: 'ok' });
});

test('one-time work reports no payback period', () => {
  assert.deepEqual(payback({ ...base, once: true }), { manual: 80, monthly: 40, saving: 40, months: null, reason: 'once' });
  const losing = payback({ ...base, count: 1, once: true });
  assert.equal(losing.reason, 'once');
  assert.equal(losing.months, null);
  assert.equal(losing.saving, -5);
});

test('an unknown price leaves the dependent results unknown', () => {
  assert.deepEqual(payback({ ...base, count: null }), { manual: null, monthly: null, saving: null, months: null, reason: 'unknown' });
  assert.deepEqual(payback({ ...base, setup: null }), { manual: 80, monthly: 40, saving: 40, months: null, reason: 'unknown' });
});

test('independently computable results survive an unknown input', () => {
  assert.deepEqual(payback({ ...base, labor: null }), { manual: null, monthly: 40, saving: null, months: null, reason: 'unknown' });
  const missingReview = payback({ ...base, review: null });
  assert.equal(missingReview.manual, 80);
  assert.equal(missingReview.monthly, null);
  assert.equal(missingReview.saving, null);
});

test('zero values are allowed', () => {
  assert.deepEqual(payback({ ...base, setup: 0 }), { manual: 80, monthly: 40, saving: 40, months: 0, reason: 'ok' });
  assert.deepEqual(payback({ ...base, count: 0 }), { manual: 0, monthly: 10, saving: -10, months: null, reason: 'loss' });
  const free = payback({ ...base, labor: 4, maintenance: 40, run: 0, review: 0, risk: 0 });
  assert.equal(free.reason, 'loss');
  assert.equal(free.months, null);
  assert.equal(free.saving, 0);
});

test('negative and non-finite inputs are unknown', () => {
  for (const patch of [
    { count: -1 }, { labor: -8 }, { setup: -1 }, { maintenance: -1 },
    { run: -1 }, { review: -1 }, { risk: -1 },
  ]) {
    const r = payback({ ...base, ...patch });
    assert.equal(r.reason, 'unknown');
    assert.equal(r.months, null);
  }
  assert.equal(payback({ ...base, labor: NaN }).reason, 'unknown');
  assert.equal(payback({ ...base, maintenance: Infinity }).reason, 'unknown');
  assert.equal(payback({ ...base, run: -Infinity }).reason, 'unknown');
});

test('overflow is unknown and never leaks NaN or infinity', () => {
  const product = payback({ ...base, count: 1e308, labor: 1e308 });
  assert.equal(product.reason, 'unknown');
  assert.equal(product.manual, null);
  assert.equal(product.months, null);
  const sum = payback({ ...base, review: 1e308, risk: 1e308 });
  assert.equal(sum.reason, 'unknown');
  assert.equal(sum.monthly, null);
  assert.equal(sum.manual, 80);
  assert.equal(sum.saving, null);
  const period = payback({ ...base, setup: Number.MAX_VALUE, labor: 0.001, maintenance: 0, run: 0, review: 0, risk: 0 });
  assert.equal(period.reason, 'unknown');
  assert.equal(period.months, null);
  assert.ok(period.saving !== null && Number.isFinite(period.saving) && period.saving > 0);
  for (const r of [product, sum, period]) {
    assert.ok(Object.values(r).every((v) => typeof v !== 'number' || Number.isFinite(v)));
  }
});