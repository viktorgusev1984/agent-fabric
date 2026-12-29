// Cost forecast: manual work against automation. Pure calculation without
// any interface dependency; the UI is wired up separately.
export type Costs = {
  count: number | null;       // runs per month
  labor: number | null;       // cost of one manual run
  setup: number | null;       // one-time setup
  maintenance: number | null; // per month
  run: number | null;         // per task
  review: number | null;      // per task
  risk: number | null;        // per task
  once: boolean;              // one-time work, no payback period
};
export type Payback = {
  manual: number | null;
  monthly: number | null;
  saving: number | null;
  months: number | null;
  reason: 'unknown' | 'once' | 'loss' | 'ok';
};

// Unknown, negative or non-finite inputs and arithmetic overflow make the
// affected results unavailable (null, reason 'unknown'); every result that
// stays computable on its own is kept. Zero inputs are valid.
export function payback(c: Costs): Payback {
  const ok = (n: number | null): n is number => n !== null && Number.isFinite(n) && n >= 0;
  const invalid = [c.count, c.labor, c.setup, c.maintenance, c.run, c.review, c.risk].some((n) => !ok(n));
  const add = (a: number | null, b: number | null): number | null => {
    if (!ok(a) || !ok(b)) return null;
    const r = a + b;
    return Number.isFinite(r) ? r : null;
  };
  const mul = (a: number | null, b: number | null): number | null => {
    if (!ok(a) || !ok(b)) return null;
    const r = a * b;
    return Number.isFinite(r) ? r : null;
  };
  const manual = mul(c.count, c.labor);
  const perTask = add(add(c.run, c.review), c.risk);
  const monthly = add(c.maintenance, mul(c.count, perTask));
  const saving = manual !== null && monthly !== null ? manual - monthly : null;

  let reason: Payback['reason'] = 'unknown';
  let months: number | null = null;
  if (!invalid && manual !== null && monthly !== null && saving !== null) {
    if (c.once) {
      reason = 'once';
    } else if (saving > 0) {
      const m = c.setup! / saving;
      if (Number.isFinite(m)) {
        reason = 'ok';
        months = m;
      }
    } else {
      reason = 'loss';
    }
  }
  return { manual, monthly, saving, months, reason };
}