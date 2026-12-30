// Inputs include cache reads. An unreported counter stays unknown, even if
// another counter for that operation (e.g. total_tokens) was reported.
import type { Job, Operation, Summary, TurnEvent } from './timeline.js';
export type Sample = Operation & {
  liveTurns?: number;
  iteration?: number;
  time: string;
  seq: number | null;
  stage: string;
  rework: boolean;
};
export type Report = {
  id: string;
  state: string;
  rev: number;
  started: string | null;
  last: string | null;
  category: string;
  version: string | null;
  partial: boolean;
  ops: Sample[];
  returns: number;
  retries: number;
  iterations: number;
};
export const closed = (r: Report) => ['stopped', 'merged', 'ready', 'skipped'].includes(r.state);
export const accepted = (r: Report) => r.state === 'merged' || r.state === 'ready';
export const categories: Record<string, string> = {
  general: 'Без категории',
  feature: 'Новая функция',
  fix: 'Исправление',
  test: 'Тесты',
  docs: 'Документация',
  improvement: 'Фоновое улучшение',
};
export const category = (r: Report) => categories[r.category] ?? categories.general;
export function projection(j: Job, replay: boolean, activity?: Summary['activity'], pending: TurnEvent[] = []): Report {
  const frames = j.timeline ?? [],
    report = j.usage;
  const ops: Sample[] = report
    ? report.ops.filter((x) => !replay || (x.seq != null && x.seq <= j.rev))
    : frames.flatMap((f) =>
        (f.operations ?? []).map((o) => ({
          ...o,
          time: f.time,
          iteration: f.iteration,
          seq: f.seq,
          stage: o.stage ?? f.from ?? f.stage,
          rework: o.rework ?? false,
        })),
      );
  // Activity and the ledger are read separately. A committed session wins even
  // when the last signal is still visible. Never append to the stored report.
  if (!replay && j.state === 'running') {
    const samples = Object.entries(activity ?? {}).map(([role,signal]) => ({role,signal}));
    for (const {role,signal} of [...samples, ...pending.filter(e => e.job === j.id)]) {
      const u = signal.usage;
      if (!u || ops.some(o => o.id === u.id)) continue;
      const { turns, ...usage } = u;
      ops.push({
        ...usage, role, name: 'model', liveTurns: turns,
        session: signal.session,
        partial_tokens: !!signal.session?.retries || (signal.session?.usage_by_turn?.at(-1)?.turns ?? turns) > turns,
        seq: null, cost_micros: null, elapsed_us: 0, ok: true,
      });
    }
  }
  return {
    id: j.id,
    state: j.state,
    rev: j.rev,
    started: report?.started ?? (frames[0]?.kind === 'start' ? frames[0].time : null),
    last: frames.at(-1)?.time ?? null,
    category: report?.category ?? '',
    version: report?.version ?? null,
    partial: report?.partial ?? true,
    ops,
    iterations: j.iteration,
    returns: j.history.filter((e) => e.kind === 'rework').length,
    retries: replay ? 0 : (report?.retries ?? 0),
  };
}

export function sum<T>(items: T[], pick: (x: T) => number) {
  return items.reduce((v, x) => v + pick(x), 0);
}
export type Count = { value: number; missing: number; size: number };
export function count<T>(items: T[], pick: (x: T) => number | null | undefined): Count {
  let value = 0,
    missing = 0;
  for (const x of items) {
    const n = pick(x);
    if (n == null || !Number.isFinite(n)) missing++;
    else value += n;
  }
  return { value, missing, size: items.length };
}
export function tokens(x: Sample) {
  if (x.tokens != null) return x.tokens;
  return x.input_tokens != null && x.output_tokens != null ? x.input_tokens + x.output_tokens : null;
}
export function totals(ops: Sample[]) {
  const m = ops.filter((x) => x.name === 'model'),
    fix = ops.filter((x) => x.rework);
  const measured = (pick: (op: Sample) => number | null | undefined, items = m) => {
    const result = count(items, pick);
    result.missing += items.filter(o => o.partial_tokens && pick(o) != null).length;
    return result;
  };
  return {
    calls: m.length,
    input: measured((x) => x.input_tokens),
    cache: measured((x) => x.cached_tokens),
    output: measured((x) => x.output_tokens),
    total: measured(tokens),
    rework: measured(tokens, m.filter((x) => x.rework)),
    ci: sum(
      ops.filter((x) => x.name === 'check'),
      (x) => x.elapsed_us,
    ),
    ciFix: sum(
      fix.filter((x) => x.name === 'check'),
      (x) => x.elapsed_us,
    ),
    time: sum(ops, (x) => x.elapsed_us),
    cpu: count(
      ops.filter((x) => x.name !== 'check'),
      (x) => x.cpu_us,
    ),
    failed: ops.filter((x) => !x.ok).length,
  };
}
export function elapsed(r: Report, end?: number) {
  const a = Date.parse(r.started ?? ''),
    b = end ?? Date.parse(r.last ?? '');
  return Number.isFinite(a) && Number.isFinite(b) && b >= a ? b - a : null;
}
export function percentile(values: number[], q: number) {
  if (!values.length) return null;
  return [...values].sort((a, b) => a - b)[Math.ceil(values.length * q) - 1];
}
export const flat = (jobs: Report[]) => jobs.flatMap((j) => j.ops);
export function metrics(jobs: Report[]) {
  const done = jobs.filter(closed),
    n = done.length,
    ok = done.filter(accepted).length;
  const duration = done.map((j) => elapsed(j)).filter((v): v is number => v != null);
  const known = done.filter((j) => !j.partial),
    calls = known.map((r) => totals(r.ops));
  // A per-job average must not include partially observed jobs as cheap runs.
  function mean(k: 'input' | 'output' | 'total') {
    const complete = calls.filter((t) => !t[k].missing);
    return {
      value: complete.length ? sum(complete, (x) => x[k].value) / complete.length : null,
      n: complete.length,
    };
  }
  const combined = totals(flat(jobs)),
    acceptedUsage = totals(flat(done)).total;
  const first = known.filter(
    (r) => accepted(r) && !r.returns && !r.retries && !r.ops.some((o) => !o.ok),
  ).length;
  return {
    ...combined,
    n,
    ok,
    timed: duration.length,
    known: known.length,
    median: percentile(duration, 0.5),
    p90: percentile(duration, 0.9),
    perOk:
      ok && (acceptedUsage.size === 0 || acceptedUsage.missing < acceptedUsage.size)
        ? acceptedUsage.value / ok
        : null,
    incomplete: !!acceptedUsage.missing || known.length !== n,
    avgIn: mean('input'),
    avgOut: mean('output'),
    avg: mean('total'),
    success: n ? (100 * ok) / n : null,
    first: known.length ? (100 * first) / known.length : null,
    returned: known.length ? (100 * known.filter((x) => x.returns > 0).length) / known.length : null,
  };
}

// A rate is fixed to micro-rubles per unit. Quantities use micro-units too
// (tokens per million, microseconds per second). Round once on display.
export const units = [
  ['Вход без кэша', 'млн токенов', 200],
  ['Чтение из кэша', 'млн токенов', 50],
  ['Выход', 'млн токенов', 500],
  ['Проверка проекта', 'с', 0.02],
  ['CPU потока вне проверки', 'ядро·с', 0],
  ['Вызов модели', 'вызов', 0],
  ['GPU', 'GPU·с', 0],
  ['GitHub API', 'вызов', 0],
] as const;
export const defaults = units.map((u) => Number(u[2]));
export function quantities(ops: Sample[]) {
  const m = ops.filter((o) => o.name === 'model'),
    s = totals(ops);
  const uncached = count(m, (x) =>
    x.input_tokens != null && x.cached_tokens != null ? x.input_tokens - x.cached_tokens : null,
  );
  uncached.missing += m.filter(x => x.partial_tokens && x.input_tokens != null && x.cached_tokens != null).length;
  return [
    uncached,
    s.cache,
    s.output,
    count(
      ops.filter((o) => o.name === 'check'),
      (x) => x.elapsed_us,
    ),
    s.cpu,
    count(m, () => 1_000_000),
    count(m, () => null),
    count(
      ops.filter((o) => o.name === 'github'),
      () => 1_000_000,
    ),
  ];
}
function charge(ops: Sample[], rates: number[]) {
  const q = quantities(ops);
  // Both input counters are missing for the same unsplit tokens. Charge
  // those tokens once at each extreme, keeping any known cache hits fixed.
  let unsplit = 0n;
  for (const op of ops) {
    if (op.name === 'model' && op.input_tokens != null && op.cached_tokens == null) {
      unsplit += BigInt(op.input_tokens);
      q[0].missing--;
      q[1].missing--;
    }
  }
  const rate = (i: number) => BigInt(Math.round(rates[i] * 1_000_000));
  const [low, high] = rates[0] <= rates[1] ? [rate(0), rate(1)] : [rate(1), rate(0)];
  let raw = unsplit * low,
    partial = !!(rates[0] || rates[1]) && ops.some(o => o.partial_tokens);
  q.forEach((v, i) => {
    if (!rates[i]) return;
    partial ||= !!v.missing;
    raw += BigInt(v.value) * rate(i);
  });
  return { raw, spread: unsplit * (high - low), partial };
}
const rounded = (raw: bigint) => Number((raw + 5_000_000_000n) / 10_000_000_000n);
export function estimate(ops: Sample[], rates: number[]): { kopecks: number; maxKopecks?: number; partial: boolean } {
  const { raw, spread, partial } = charge(ops, rates);
  if (!partial && spread > 0n)
    return { kopecks: rounded(raw), maxKopecks: rounded(raw + spread), partial: true };
  return { kopecks: rounded(raw), partial };
}

// A retry may be billed in the session total without a separate turn event.
// Only subtract complete, consistent measurements. Never invent another turn.
export function retryRemainder(op: Operation) {
  const session = op.session, turns = session?.usage_by_turn;
  if (op.name !== 'model' || !session?.retries || op.partial_tokens || !turns?.length ||
      turns.length !== session.turns || op.input_tokens == null || op.cached_tokens == null ||
      op.output_tokens == null || op.tokens !== op.input_tokens + op.output_tokens) return;
  let input = op.input_tokens, cache = op.cached_tokens, output = op.output_tokens;
  for (const [i, t] of turns.entries()) {
    if (t.turns !== i + 1 || t.cached_tokens == null || t.cached_tokens > t.input_tokens ||
        t.tokens !== t.input_tokens + t.output_tokens) return;
    input -= t.input_tokens;
    cache -= t.cached_tokens;
    output -= t.output_tokens;
  }
  if (input < cache || cache < 0 || output < 0 || input + output <= 0) return;
  return { input_tokens: input, cached_tokens: cache, output_tokens: output, tokens: input + output };
}

// Expand only reconciled measurements for the chart. The operation remains
// the sole billing record, including any client retries and per-call fees.
function chartSamples(op: Sample, rates?: number[]): Sample[] {
  const turns = op.session?.usage_by_turn;
  if (op.name !== 'model' || !turns?.length || rates?.slice(4, 7).some(Boolean)) return [op];
  if (turns.some(t => !Number.isFinite(Date.parse(t.time)))) return [op];
  const rows = turns.map(t => ({ ...op, ...t, partial_tokens: false }));
  const remainder = retryRemainder(op);
  if (remainder && turns.every(t => Date.parse(t.time) <= Date.parse(op.time)))
    return [...rows, { ...op, ...remainder }];
  const m = totals(rows);
  if (m.total.value !== tokens(op) || m.input.value !== op.input_tokens ||
      m.output.value !== op.output_tokens || m.cache.missing || m.cache.value !== op.cached_tokens) return [op];
  return rows;
}

// The caller supplies the visible projection, including its own time boundary.
// Accumulate before rounding so the final step agrees with the task total.
export function cumulative(r: Report, rates?: number[]) {
  const points: { at: number; value: number; upper?: number }[] = [];
  let raw = 0n, spread = 0n, total = 0, missing = !!r.partial;
  const samples = r.ops
    .flatMap(op => {
      if (op.partial_tokens) missing = true;
      return chartSamples(op, rates);
    })
    .map((op) => ({ op, at: Date.parse(op.time) }))
    .filter(({ at }) => {
      if (Number.isFinite(at)) return true;
      missing = true;
      return false;
    })
    .sort((a, b) => a.at - b.at);
  for (const { op, at } of samples) {
    if (!rates && op.name !== 'model') continue;
    if (rates) {
      const cost = charge([op], rates);
      if (cost.partial) {
        missing = true;
        if (!cost.raw && !cost.spread) continue;
      }
      raw += cost.raw;
      spread += cost.spread;
      total = rounded(raw);
    } else {
      const value = tokens(op);
      if (value == null) { missing = true; continue; }
      total += value;
    }
    const last = points.at(-1);
    const upper = spread ? rounded(raw + spread) : undefined;
    const point = upper == null ? { at, value: total } : { at, value: total, upper };
    if (last?.at === at) points[points.length - 1] = point;
    else if (last?.value !== total || last.upper !== upper) points.push(point);
  }
  return { points, missing };
}

export const day = 86400000;
export type Interval = { start: number; end: number; jobs: Report[] };
export function selectPeriod(all: Report[], start: number, end: number, activity: boolean) {
  const fits = (v: string | null) => {
    const d = Date.parse(v ?? '');
    return d >= start && d < end;
  };
  if (!activity) return all.filter((j) => closed(j) && fits(j.last));
  return all.map((j) => ({ ...j, ops: j.ops.filter((op) => fits(op.time)) })).filter((j) => j.ops.length > 0);
}
// UTC calendar buckets, including empty intervals. The right edge is exclusive.
export function series(all: Report[], start: number, end: number, activity: boolean): Interval[] {
  const days = (end - start) / day,
    months = days > 168,
    interval = days <= 21 ? day : 7 * day;
  const out: Interval[] = [];
  for (let d = start; d < end; ) {
    const date = new Date(d),
      next = months
        ? Date.UTC(date.getUTCFullYear(), date.getUTCMonth() + (days > 730 ? 3 : 1), 1)
        : d + interval;
    const stop = Math.min(end, next);
    out.push({ start: d, end: stop, jobs: selectPeriod(all, d, stop, activity) });
    d = stop;
  }
  return out;
}
