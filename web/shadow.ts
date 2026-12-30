// Теневое сравнение маршрута и замены шага (R28). Чистая функция без
// запуска моделей и обращения к сети: только формирует рекомендацию.
export type Variant = {
  route: string;
  step: string;
  contract: string;
  passed: boolean;
  run: number;
  queue: number;
  transfer: number;
  cost: number | null;
};

export type Shadow = {
  kind: 'route' | 'operation';
  metric: 'cost' | 'time';
  risk: string;
  window: string;
  rollback: string;
  controls: string[];
  samples: {
    id: string;
    required: boolean;
    allowed: boolean;
    before: Variant;
    after: Variant;
  }[];
};

export type ShadowResult = {
  decision: 'insufficient' | 'blocked' | 'pilot';
  failures: string[];
  before: number | null;
  after: number | null;
};

const nonEmpty = (v: string): boolean => typeof v === 'string' && v.trim() !== '';

// Разбор конечного неотрицательного числа на целочисленный коэффициент и
// десятичный порядок; toString может давать экспоненциальную запись.
const toDecimal = (n: number): { coeff: bigint; exp: number } | null => {
  // Краткая десятичная запись больших целых может изменить младшие цифры.
  if (Number.isInteger(n)) return { coeff: BigInt(n), exp: 0 };
  const m = /^(\d+)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/.exec(n.toString());
  if (!m) return null;
  const frac = m[2] ?? '';
  const exp = m[3] ? Number(m[3]) : 0;
  return { coeff: BigInt(m[1] + frac), exp: exp - frac.length };
};

// Итог выбранной метрики по всей выборке. Неизвестные, отрицательные,
// нечисловые и неконечные измерения недоступны (null). Для time суммируются
// run, queue и transfer всех вариантов; для cost — полная стоимость без других
// составляющих. Десятичные представления суммируются точно через общий
// десятичный масштаб и коэффициенты BigInt, поэтому итог не зависит от
// состава и порядка слагаемых; в number он преобразуется один раз, а
// переполнение даёт null.
const total = (metric: Shadow['metric'], samples: Shadow['samples'], after: boolean): number | null => {
  const parts: { coeff: bigint; exp: number }[] = [];
  for (const x of samples) {
    const v = after ? x.after : x.before;
    if (metric === 'time') {
      if (!Number.isFinite(v.run) || v.run < 0 || !Number.isFinite(v.queue) || v.queue < 0 || !Number.isFinite(v.transfer) || v.transfer < 0) return null;
      for (const n of [v.run, v.queue, v.transfer]) {
        const p = toDecimal(n);
        if (!p) return null;
        parts.push(p);
      }
    } else {
      if (v.cost === null || !Number.isFinite(v.cost) || v.cost < 0) return null;
      const p = toDecimal(v.cost);
      if (!p) return null;
      parts.push(p);
    }
  }
  if (parts.length === 0) return 0;
  let scale = 0;
  for (const p of parts) scale = Math.min(scale, p.exp);
  let sum = 0n;
  for (const p of parts) sum += p.coeff * 10n ** BigInt(p.exp - scale);
  // Сравниваем в том же масштабе до округления результата в number.
  if (sum > BigInt(Number.MAX_VALUE) * 10n ** BigInt(-scale)) return null;
  return Number(sum.toString() + 'e' + scale);
};

export function shadow(s: Shadow): ShadowResult {
  // Заполненность выборки по индексам: пропуски разреженного массива означают
  // недостаточность данных, расчёт неполных сумм исключается.
  const rows = s.samples.filter(x => x != null);
  const samplesFull = rows.length === s.samples.length;
  const uniqueIds = new Set(rows.map(x => x.id));
  // Независимый контрольный набор: непустые уникальные id, взаимно
  // однозначно совпадающие с выборкой (порядок не важен). Обход по индексам
  // учитывает и пропуски разреженного массива, которые every игнорирует.
  let controlsOk = s.controls.length > 0 && s.controls.length === rows.length;
  if (controlsOk) {
    const seen = new Set<string>();
    for (let i = 0; i < s.controls.length; i++) {
      const c = s.controls[i];
      if (typeof c !== 'string' || c.trim() === '' || seen.has(c) || !uniqueIds.has(c)) {
        controlsOk = false;
        break;
      }
      seen.add(c);
    }
  }

  const violations = new Set<string>();
  const fail = (id: string) => violations.add(id);
  for (const x of rows) {
    if (!x.allowed) fail(x.id);
    if (x.before.contract !== x.after.contract) fail(x.id);
    if (x.before.passed && !x.after.passed) fail(x.id);
    if (x.required && !x.after.passed) fail(x.id);
    if (s.kind === 'route') {
      // Меняется только размещение: непустые и различающиеся, шаг сохраняется.
      if (!nonEmpty(x.before.route) || !nonEmpty(x.after.route)) fail(x.id);
      else if (x.before.route === x.after.route) fail(x.id);
      if (x.before.step !== x.after.step) fail(x.id);
    } else {
      // Меняется только шаг при неизменном размещении.
      if (x.before.route !== x.after.route) fail(x.id);
      if (!nonEmpty(x.before.step) || !nonEmpty(x.after.step)) fail(x.id);
      else if (x.before.step === x.after.step) fail(x.id);
    }
  }

  const before = samplesFull ? total(s.metric, s.samples, false) : null;
  const after = samplesFull ? total(s.metric, s.samples, true) : null;

  const failures = [...violations];
  if (failures.length > 0) return { decision: 'blocked', failures, before, after };

  const admission =
    nonEmpty(s.risk) &&
    nonEmpty(s.window) &&
    nonEmpty(s.rollback) &&
    controlsOk &&
    samplesFull &&
    s.samples.some((x) => x.required);
  if (!admission) return { decision: 'insufficient', failures, before, after };

  if (before === null || after === null) return { decision: 'insufficient', failures, before, after };

  if (after < before) return { decision: 'pilot', failures, before, after };
  return { decision: 'insufficient', failures, before, after };
}