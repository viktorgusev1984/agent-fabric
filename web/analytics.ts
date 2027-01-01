import {
  accepted,
  category,
  closed,
  count,
  cumulative,
  day,
  defaults,
  elapsed,
  estimate,
  flat,
  metrics,
  projection,
  quantities,
  retryRemainder,
  selectPeriod,
  series,
  sum,
  totals,
  units,
  type Count,
  type Interval,
  type Report,
  type Sample,
} from './metrics.js';
import { column, correction, labels, matchesAssignment, type Job, type Operation, type Summary, type TurnEvent, type TurnUsage } from './timeline.js';

const el = (id: string) => document.getElementById(id)!;
const select = (id: string) => el(id) as HTMLSelectElement;
const dialog = (id: string) => el(id) as HTMLDialogElement;
// Interpolated identifiers and all text from the API go through escapeHtml.
const escapeHtml = (s: string) =>
  s
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
const fmt = (n: number | null) => (n == null ? '—' : Math.round(n).toLocaleString('ru-RU'));
const decimal = (n: number, d = 1) => n.toLocaleString('ru-RU', { maximumFractionDigits: d });
const percent = (n: number | null) => (n == null ? '—' : decimal(n) + '%');
const date = (v: number) =>
  new Date(v).toLocaleDateString('ru-RU', {
    day: '2-digit',
    month: '2-digit',
    year: '2-digit',
    timeZone: 'UTC',
  });
const span = (start: number, end: number) => date(start) + (end - start <= day ? '' : ' – ' + date(end - 1));
const time = (ms: number | null) => {
  if (ms == null) return '—';
  if (ms > 0 && ms < 1000) return decimal(ms, 1) + ' мс';
  const s = Math.floor(ms / 1000);
  return [...(s >= 3600 ? [Math.floor(s / 3600)] : []), Math.floor(s / 60) % 60, s % 60]
    .map((n) => String(n).padStart(2, '0'))
    .join(':');
};
const known = (v: Count, divisor = 1) =>
  v.size && v.size === v.missing && !v.value
    ? '—'
    : (v.missing ? '≥ ' : '') + (divisor === 1 ? fmt(v.value) : decimal(v.value / divisor, 6));
const role = (id: string) =>
  (
    ({
      github: 'GitHub',
      lead: 'Руководитель',
      'planner#lead': 'Планировщик',
      planner: 'Планировщик',
      tester: 'Тестировщик',
      developer: 'Разработчик',
      critic: 'Критик',
      reviewer: 'Рецензент',
      'tester#baseline': 'Входная проверка',
      'check#regression': 'Проверка исправления',
      'check#project': 'Проверка проекта',
      'check#diff': 'Проверка патча',
    }) as Record<string, string>
  )[id] ?? id.replace(/^developer#/, 'Разработчик ').replace(/^tester#/, 'Тестировщик ');
type Area = 'task' | 'factory' | 'interval';
const group: Record<Area, string> = { task: 'role', factory: 'role', interval: 'role' };
let jobReport: Report | undefined,
  all: Report[] = [],
  visible: Report[] = [],
  bins: Interval[] = [],
  detail: Report[] = [];
let team = '',
  limit = 10,
  activity = false,
  rates = defaults.slice(),
  cash = false,
  requestId = 0;
let titles = new Map<string, string>(),
  go: (id: string) => void;
const key = (id: string) => 'fabric.formula.v1.' + id;
function loadSettings(id: string) {
  if (team === id) return;
  team = id;
  cash = false;
  rates = defaults.slice();
  try {
    const obj = JSON.parse(localStorage.getItem(key(team)) ?? 'null');
    if (
      Array.isArray(obj?.rates) &&
      obj.rates.length === units.length &&
      obj.rates.every((x: unknown) => typeof x === 'number' && x >= 0 && x <= 1e6)
    ) {
      rates = obj.rates;
      cash = obj.show === true;
    }
  } catch {
    /* disabled browser storage */
  }
}
const rubles = (n: number) =>
  (n / 100).toLocaleString('ru-RU', { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const amountText = (low: number, high?: number) =>
  (high == null ? rubles(low) : high === low ? '≈ ' + rubles(low) : rubles(low) + '–' + rubles(high)) + ' ₽';
const costText = (cost: ReturnType<typeof estimate>) =>
  cost.partial && cost.maxKopecks == null
    ? cost.kopecks > 0 ? '≥ ' + amountText(cost.kopecks) : '—'
    : amountText(cost.kopecks, cost.maxKopecks);
const price = (a: Sample[], r = rates) => costText(estimate(a, r));
export function sessionEstimate(op: Operation) {
  if (!cash || op.name !== 'model') return '';
  return price([{ ...op, time:'', seq:op.seq ?? null, stage:op.stage ?? '', rework:op.rework ?? false }]);
}
export function retryDetail(op: Operation) {
  const remainder = retryRemainder(op);
  if (!remainder) return '';
  const sample = { ...op, ...remainder, time: '', seq: null, stage: '', rework: false };
  const amount = cash ? ' · ' + price([sample], rates.map((r, i) => i < 3 ? r : 0)) : '';
  return 'После повтора в итог сеанса вошли токены без разбивки по ходам · вход ' +
    fmt(remainder.input_tokens) + ' · из кэша ' + fmt(remainder.cached_tokens) +
    ' · выход ' + fmt(remainder.output_tokens) + amount;
}
export function missingUsage(count:number, turns:readonly TurnUsage[] = []) {
  const measured = new Set(turns.map(t=>t.turns));
  const missing = Array.from({length:count}, (_,i)=>i+1).filter(t=>!measured.has(t));
  if (!missing.length) return '';
  const label = missing.length === 1 ? 'Нет замера за ход ' : 'Нет замеров за ходы ';
  return label + missing.join(', ') + '. Расходы учтены только по полученным замерам.';
}

// Compare consecutive requests in this session only. The previous answer is
// a separate measurement, not an estimate of bytes returned by tools.
export function contextGrowth(turns: readonly TurnUsage[]) {
  let peak = 0, message = '';
  for (let i = 1; i < turns.length; i++) {
    const prev = turns[i-1], curr = turns[i];
    if (curr.turns !== prev.turns+1) continue;
    const delta = curr.input_tokens-prev.input_tokens;
    if (delta > peak) {
      peak = delta;
      message = 'Наибольший рост входа среди соседних ходов · ' + prev.turns + ' → ' + curr.turns +
        ' · +' + fmt(delta) + ' токенов. Выход хода ' + prev.turns + ' · ' + fmt(prev.output_tokens) + '.';
    }
  }
  return message;
}

export function turnDetail(turn: TurnUsage) {
  const sample: Sample = { ...turn, name:'model', role:'', stage:'', seq:null,
    elapsed_us:0, cost_micros:null, ok:true, rework:false };
  const one = (i: number) => price([sample], rates.map((rate, j) => j === i ? rate : 0));
  const amount = cash ? price([sample], rates.map((rate, i) => i < 3 ? rate : 0)) : '';
  const parts = cash && turn.cached_tokens != null
    ? ['Вход без кэша ' + one(0), 'Вход из кэша ' + one(1), 'Выход ' + one(2)]
    : [];
  return ['Ход ' + turn.turns, amount, 'вход ' + fmt(turn.input_tokens),
    'из кэша ' + (turn.cached_tokens == null ? '—' : fmt(turn.cached_tokens)),
    'выход ' + fmt(turn.output_tokens), ...parts].filter(Boolean).join(' · ');
}
const rangeNote = 'Доля входных токенов из кэша неизвестна. Границы рассчитаны по обеим ставкам за вход.';
function costNote(ops: Sample[], r: number[]) {
  const cost = estimate(ops, r);
  if (!cost.partial) return '';
  if (cost.maxKopecks != null) return rangeNote;
  const missing = ops.filter(o => o.name === 'model' &&
    ((o.input_tokens == null && (r[0] || r[1])) || (o.output_tokens == null && r[2])));
  const reason = missing.length
    ? 'Нет данных о токенах в ' + missing.length + ' из ' + totals(ops).calls + ' сеансов.'
    : ops.some(o => o.partial_tokens) ? 'В некоторых сеансах измерены только отдельные ходы.'
    : 'Для части платных ресурсов нет измерений.';
  return reason + (cost.kopecks > 0 ? ' Показана нижняя граница стоимости.' : ' Стоимость неизвестна.');
}
const metric = (name: string, value: string, info: string) =>
  '<div class="metric"><small>' +
  name +
  '</small><b>' +
  value +
  '</b><span class="sm">' +
  info +
  '</span></div>';
const strip = (a: Sample[], body: string) =>
  '<div class="stats">' + body + (cash ? metric('По формуле', price(a), 'Оценка') : '') + '</div>';
function coverage(jobs: Report[]) {
  const a = flat(jobs),
    t = totals(a),
    warnings = [];
  if (jobs.some((j) => j.partial)) warnings.push('Есть задачи с неполной историей');
  if (t.total.missing || t.input.missing || t.output.missing || t.cache.missing)
    warnings.push(
      'Покрытие вызовов модели из ' +
        t.calls +
        ' · всего ' +
        (t.calls - t.total.missing) +
        ' · вход ' +
        (t.calls - t.input.missing) +
        ' · выход ' +
        (t.calls - t.output.missing) +
        ' · кэш ' +
        (t.calls - t.cache.missing),
    );
  if (a.some((o) => o.seq == null)) warnings.push('Есть результаты вне сохранённых кадров');
  return warnings.length
    ? '<div class="sm warn foot">' +
        warnings.join('. ') +
        '. Прочерк означает отсутствие данных, ≥ — известную часть.</div>'
    : '';
}
const cols = (values: (string | number)[], tag = 'td') =>
  '<tr>' + values.map((v) => '<' + tag + '>' + v + '</' + tag + '>').join('') + '</tr>';
const table = (heads: string[], rows: string[], total?: string) =>
  '<div class="scroll"><table><thead>' +
  cols(heads, 'th') +
  '</thead><tbody>' +
  rows.join('') +
  '</tbody>' +
  (total ? '<tfoot>' + total + '</tfoot>' : '') +
  '</table></div>';
function groupSamples(ops: Sample[], kind: string) {
  const groups = new Map<string, Sample[]>();
  for (const o of ops) {
    const id =
      kind === 'phase'
        ? o.rework
          ? 'Доработка'
          : (labels[o.stage] ?? o.stage)
        : kind === 'role'
          ? role(o.role.split('#')[0] === 'check' ? 'Проверки' : o.role.split('#')[0])
          : role(o.role);
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id)!.push(o);
  }
  return groups;
}
function breakdown(jobs: Report[], area: Area) {
  const ops = flat(jobs),
    s = totals(ops),
    k = group[area];
  const tabs = [
    ['role', 'По ролям'],
    ['phase', 'По этапам'],
    ['worker', 'По исполнителям'],
    ['resource', 'По ресурсам'],
  ];
  if (area !== 'task') tabs.push(['version', 'По версиям'], ['type', 'По типам задач']);
  const buttons =
    '<div class="tabs">' +
    tabs
      .map(
        ([id, text]) =>
          '<button data-area="' +
          area +
          '" data-tab="' +
          id +
          '" aria-pressed="' +
          (k === id) +
          '">' +
          text +
          '</button>',
      )
      .join('') +
    '</div>';
  const moneyCol = cash ? ['По формуле'] : [];
  const money = (a: Sample[]) => (cash ? [price(a)] : []);
  let body = '';
  if (k === 'resource') {
    const q = quantities(ops),
      r = quantities(ops.filter((x) => x.rework));
    body = table(
      ['Ресурс', 'Единица', 'Всего', 'Из них на доработку', ...moneyCol],
      units.map(([name, unit], i) =>
        cols([
          name,
          unit,
          known(q[i], 1e6),
          known(r[i], 1e6),
          ...(cash
            ? [
                price(
                  ops,
                  rates.map((rate, n) => (n === i ? rate : 0)),
                ),
              ]
            : []),
        ]),
      ),
    );
  } else if (k === 'version' || k === 'type') {
    body = versionTable(jobs, k, activity);
  } else {
    const groups = groupSamples(ops, k);
    const row = (name: string, a: Sample[], total = false) => {
      const t = totals(a);
      const bar = total
        ? ''
        : '<span class="tinyBar"><span style="width:' +
          (100 * t.total.value) / (s.total.value || 1) +
          '%"></span></span>';
      return cols([
        escapeHtml(name),
        t.calls,
        known(t.input),
        known(t.cache),
        known(t.output),
        bar + '<b>' + known(t.total) + '</b>',
        known(t.rework),
        time(t.time / 1000),
        ...money(a),
      ]);
    };
    body = table(
      [
        k === 'phase' ? 'Этап' : k === 'role' ? 'Роль' : 'Исполнитель',
        'Вызовы LLM',
        'Вход',
        'В т. ч. кэш',
        'Выход',
        'Всего токенов',
        'Из них доработка',
        'Σ времени',
        ...moneyCol,
      ],
      [...groups].map(([id, a]) => row(id, a)),
      row('Итого', ops, true),
    );
  }
  return (
    buttons +
    body +
    '<div class="sm foot">Кэш входит во вход. Время операций суммируется с учётом параллельных ветвей. <b class="warn">Доработка · ' +
    known(s.rework) +
    ' ток. · ' +
    time(s.ciFix / 1000) +
    ' проверок' +
    (cash ? ' · ' + price(ops.filter((x) => x.rework)) : '') +
    '</b></div>'
  );
}
function usageText(ops: Sample[]) {
  if (!ops.length) return '—';
  if (cash) return price(ops);
  const m = totals(ops);
  if (!m.calls) return time(m.time / 1000);
  const value = known(m.total);
  return value === '—' ? value : value + ' ток.';
}
function assignedOps(id: string, stage: number) {
  return jobReport?.ops.filter((o) => id === 'system' ? o.stage === 'check' :
    o.role === id && matchesAssignment(id, stage, o.stage)) ?? [];
}
export function roleTokenCosts(id: string, stage: number) {
  if (!cash) return '';
  const ops = assignedOps(id, stage).filter(o => o.name === 'model');
  if (!ops.length) return '';
  const split = ops.every(o => o.cached_tokens != null);
  const part = (...indexes: number[]) => price(ops, rates.map((r, i) => indexes.includes(i) ? r : 0));
  const input = split ? 'Вход без кэша ' + part(0) + ' · Вход из кэша ' + part(1) : 'Вход ' + part(0, 1);
  return 'Токены роли · ' + input + ' · Выход ' + part(2);
}
export function badge(id: string, stage: number) {
  if (!jobReport) return '';
  const ops = assignedOps(id, stage);
  if (id === 'github' && ops.length && !cash) return 'API × ' + ops.length;
  if (ops.some(o => o.liveTurns || o.session)) {
    const { input, cache } = totals(ops);
    if (input.missing || cache.missing) {
      const current = ops.find(o => o.liveTurns);
      if (current?.input_tokens && current.cached_tokens != null) {
        const label = current.partial_tokens ? 'кэш учтённых ходов' : 'кэш сеанса';
        return usageText(ops) + ' · ' + label + ' ' + percent(100 * current.cached_tokens / current.input_tokens);
      }
    }
    const share = input.missing || cache.missing || !input.value ? null : 100 * cache.value / input.value;
    return usageText(ops) + ' · кэш роли ' + percent(share);
  }
  return usageText(ops);
}
export function checksTotal() {
  const ops = jobReport?.ops.filter((o) => [2, 3, 4].includes(column(o.stage)));
  return ops ? usageText(ops) : '';
}

function liveBars(r: Report) {
  const groups = [...groupSamples(r.ops, select('liveGroup').value)];
  const rows = groups.map(([name, ops]) => {
    const cost = cash ? estimate(ops, rates) : undefined;
    const value = cost ? (cost.maxKopecks ?? cost.kopecks) : totals(ops).total.value;
    const solid = cost && value ? 100 * cost.kopecks / value : 100;
    return { name, value, solid, text: cost ? costText(cost) : usageText(ops) };
  });
  const max = Math.max(1, ...rows.map(row => row.value));
  el('liveBars').innerHTML = rows.map(({ name, value, solid, text }) =>
    '<div><span>' + escapeHtml(name) + '</span><i><i style="width:' + (100 * value / max) +
    '%;--solid:' + solid + '%"></i></i><b>' + text + '</b></div>').join('') || '<small>Пока нет операций</small>';
}

function liveChart(r: Report, returned?: string, ms?: number | null) {
  const { points, missing } = cumulative(r, cash ? rates : undefined);
  const plot = el('livePlot');
  el('liveUnit').textContent = cash ? 'Стоимость во времени' : 'Токены во времени';
  el('liveTime').textContent = time(ms === undefined ? elapsed(r) : ms);
  if (!points.length) {
    plot.textContent = 'Нет измерений';
    return;
  }
  const first = points[0].at, last = points.at(-1)!;
  const start = Math.min(Date.parse(r.started ?? '') || first, first);
  const end = Math.max(Date.parse(r.last ?? '') || last.at, last.at);
  const x = (at: number) => 4 + 332 * (at - start) / Math.max(1, end - start);
  const y = (v: number) => 92 - 75 * v / Math.max(1, last.upper ?? last.value);
  const since = Date.parse(returned ?? '');
  const shade = since >= start && since <= end
    ? '<rect x="' + x(since) + '" y="8" width="' + (336 - x(since)) + '" height="84" fill="#ffebd4"/>' +
      '<path d="M' + x(since) + ' 8V92" stroke="#d96a16" stroke-dasharray="3 3"><title>На доработку</title></path>'
    : '';
  const path = (upper: boolean) => 'M4 92' + points.map(p =>
    'H' + x(p.at) + 'V' + y(upper ? p.upper ?? p.value : p.value)).join('') + 'H336';
  const line = path(false);
  const band = last.upper == null ? '' : '<path d="' + path(true) + ' V92Z ' + line +
    ' V92Z" fill="currentColor" fill-rule="evenodd" opacity=".18"/><path d="' + path(true) +
    '" fill="none" stroke="currentColor" stroke-dasharray="4 3"/>';
  const amount = cash ? amountText(last.value, last.upper) : fmt(last.value) + ' ток.';
  plot.innerHTML = '<svg viewBox="0 0 340 100" preserveAspectRatio="none" role="img" aria-label="Накоплено ' +
    (missing ? 'по неполным данным ' : '') + amount + '"><defs><linearGradient id="wash" x2="0" y2="1"><stop stop-color="#4467ff" stop-opacity=".16"/>' +
    '<stop offset="1" stop-color="#4467ff" stop-opacity=".02"/></linearGradient></defs>' +
    shade + '<path d="M4 17H336M4 54H336M4 92H336" stroke="#d7e1f4" stroke-dasharray="4 5"/>' + band +
    '<path d="' + line + ' V92Z" fill="url(#wash)"/><path d="' + line +
    '" stroke="currentColor" stroke-width="2.5" vector-effect="non-scaling-stroke" fill="none"/>' +
    '<circle cx="336" cy="' + y(last.value) + '" r="4.5" fill="currentColor" stroke="white"/></svg>' +
    '<small>' + (r.started ? '00:00' : 'Первый замер') + '</small><small>' +
    (missing ? 'Неполные данные' : amount) + '</small>';
}

function liveStats(r: Report, returned?: string, ms?: number | null) {
  const m = totals(r.ops);
  const part = (title: string, v: Count) => '<div><span>' + title + '</span><b>' +
    (v.size ? known(v) : '—') + '</b></div>';
  const total = m.calls ? known(m.total) : '—';
  const note = cash && costNote(r.ops, rates);
  const recorded = (r.partial ? 'Неполная история' : 'Сеансов модели · ' + m.calls) +
    (r.ops.some(o => o.liveTurns) ? ' · включая текущие ходы' : '');
  el('liveTotal').innerHTML = '<div class="liveHead"><h3>Учтено по задаче</h3><small>' + recorded +
    '</small></div><div class="amount"><strong>' + (cash ? usageText(r.ops) : total) + '</strong> ' +
    (cash ? total + ' ток.' : 'токенов') + '</div>' +
    (note ? '<small class="rangeNote">' + note + '</small>' : '') +
    part('Вход', m.input) + part('Из них из кэша', m.cache) + part('Выход', m.output) +
    part('Доработка · возвратов ' + r.returns, m.rework);
  liveBars(r);
  liveChart(r, returned, ms);
}
function taskStrip(r: Report, ms: number | null) {
  const m = totals(r.ops);
  return (
    strip(
      r.ops,
      metric('Всего токенов', known(m.total), 'Вызовов модели · ' + m.calls) +
        metric('Входные', known(m.input), 'из кэша ' + known(m.cache)) +
        metric('Выходные', known(m.output), 'ошибок операций · ' + m.failed) +
        metric('Длительность', time(ms), 'проверки · ' + time(m.ci / 1000)) +
        metric(
          'На доработку',
          known(m.rework) + ' ток.',
          'Итераций · ' + r.iterations + ' · возвратов ' + r.returns,
        ),
    ) + coverage([r])
  );
}
export function renderTask(j: Job | undefined, id: string, replay = false, signals?: Summary['activity'], pending?: TurnEvent[]) {
  loadSettings(id);
  const r = j ? projection(j, replay, signals, pending) : undefined;
  jobReport = r;

  el('liveStats').hidden = el('taskMetrics').hidden = !r;
  (el('loop') as HTMLButtonElement).disabled = !r?.ops.some((o) => o.rework);
  if (!r) return;
  const ms = elapsed(r, closed(r) || replay ? undefined : Date.now());
  liveStats(r, correction(j?.timeline ?? [])?.time, ms);
  el('taskSummary').innerHTML = taskStrip(r, ms);
  el('taskBreakdown').innerHTML =
    '<div class="between"><h2>Разбивка по задаче</h2><button data-formula>ƒx Формула</button></div><div id="taskTable">' +
    breakdown([r], 'task') +
    '</div>';
  return r;
}
function factoryStrip(jobs: Report[]) {
  const m = metrics(jobs);
  const a = activity
    ? metric('Задачи с расходом', fmt(jobs.length), 'включая активные')
    : metric('Завершено задач', fmt(m.n), 'принято ' + m.ok + ' · ' + percent(m.success));
  return (
    strip(
      flat(jobs),
      a +
        metric(
          'Всего токенов',
          known(m.total),
          activity ? 'По дате операции' : fmt(m.avg.value) + ' на задачу',
        ) +
        metric('Входные', known(m.input), 'из кэша ' + known(m.cache)) +
        metric('Выходные', known(m.output), 'вызовов модели · ' + m.calls) +
        (activity
          ? metric('Время операций', time(m.time / 1000), 'проверки · ' + time(m.ci / 1000))
          : metric('Медиана времени', time(m.median), 'P90 · ' + time(m.p90) + ' · задач ' + m.timed)),
    ) + coverage(jobs)
  );
}

function compare(start: number, end: number) {
  const days = Math.min(28, Math.floor((end - start) / day / 2)),
    width = days * day;
  const left = selectPeriod(visible, start, start + width, activity),
    right = selectPeriod(visible, end - width, end, activity);
  el('cmpWeeks').textContent = days ? 'По ' + days + ' дн.' : '';
  if (!left.length || !right.length) {
    const m = metrics(visible);
    el('cmpWeeks').textContent = 'За период';
    el('cmp').innerHTML =
      table(
        ['Показатель', 'Значение'],
        [
          cols(['Вызовы модели', m.calls]),
          cols(['Время проверок', time(m.ci / 1000)]),
          cols(['Токены на доработку', known(m.rework)]),
          ...(activity
            ? []
            : [
                cols(['С первого раза', percent(m.first)]),
                cols(['С возвратом', percent(m.returned)]),
                cols(['Токены на результат', m.incomplete ? 'Неполно' : fmt(m.perOk)]),
              ]),
        ],
      ) + '<p class="sm foot">Для сравнения нужны данные в начале и конце периода.</p>';
    return;
  }
  const a = metrics(left),
    b = metrics(right);
  type Pair = [string, number | null, number | null, ((n: number) => string)?, boolean?];
  const rows: Pair[] = activity
    ? [
        ['Вход', a.input.missing ? null : a.input.value, b.input.missing ? null : b.input.value],
        ['Выход', a.output.missing ? null : a.output.value, b.output.missing ? null : b.output.value],
        ['Проверки', a.ci / 1000, b.ci / 1000, time],
        ['Вызовы LLM', a.calls, b.calls],
      ]
    : [
        ['Вход / задачу', a.avgIn.value, b.avgIn.value],
        ['Выход / задачу', a.avgOut.value, b.avgOut.value],
        ['Ток. / результат', a.incomplete ? null : a.perOk, b.incomplete ? null : b.perOk],
        ['Медиана', a.median, b.median, time],
        ['P90', a.p90, b.p90, time],
        ['С первого раза', a.first, b.first, percent, true],
        ['С возвратом', a.returned, b.returned, percent],
      ];
  el('cmp').innerHTML =
    table(
      ['Метрика', span(start, start + width), span(end - width, end), 'Изм.'],
      rows.map(([name, x, y, format = fmt, higher]) => {
        const pp = format === percent;
        const d = x == null || y == null || (!pp && !x) ? null : pp ? y - x : (y / x - 1) * 100;
        const css = activity || !d ? '' : (higher ? d > 0 : d < 0) ? 'good' : 'warn';
        return cols([
          name,
          x == null ? '—' : format(x),
          y == null ? '—' : format(y),
          '<b class="' +
            css +
            '">' +
            (d == null ? '—' : (d > 0 ? '+' : '') + decimal(d) + (pp ? ' п. п.' : '%')) +
            '</b>',
        ]);
      }),
    ) +
    '<p class="sm foot">Задач в сравнении · ' +
    left.length +
    ' и ' +
    right.length +
    '. ' +
    (activity
      ? 'Суммы по дате измерения.'
      : 'На результат — токены всех задач / число принятых. Средние только по полным данным. Вход · ' +
        a.avgIn.n +
        ' и ' +
        b.avgIn.n +
        ', выход · ' +
        a.avgOut.n +
        ' и ' +
        b.avgOut.n +
        '. Медиана и P90 · ' +
        a.timed +
        ' и ' +
        b.timed +
        ', С первого раза и с возвратом · ' +
        a.known +
        ' и ' +
        b.known +
        '.') +
    '</p>';
}

// R47: the per-task chart keeps one average per interval for input and output,
// each over its own sample of completed tasks. Coverage is the number of tasks
// that contribute to the average out of all completed tasks in the interval.
export type AvgSample = {
  input: number | null;
  inputN: number;
  output: number | null;
  outputN: number;
  total: number;
};
export function avgSamples(bins: Interval[]): AvgSample[] {
  return bins.map((b) => {
    const m = metrics(b.jobs);
    return {
      input: m.avgIn.value,
      inputN: m.avgIn.n,
      output: m.avgOut.value,
      outputN: m.avgOut.n,
      total: m.n,
    };
  });
}
export function avgLabel(s: AvgSample) {
  return (
    'Входные ' +
    fmt(s.input) +
    ' · ' +
    s.inputN +
    ' из ' +
    s.total +
    ' · Выходные ' +
    fmt(s.output) +
    ' · ' +
    s.outputN +
    ' из ' +
    s.total
  );
}
// Providers sometimes supply just total_tokens, or account for extra units.
// Never present a stack with missing components as a complete sum. Only the
// summed and cumulative modes fall back to the exact total then.
export function lacksBreakdown(jobs: Report[]) {
  return jobs.some((j) =>
    j.ops.some(
      (o) =>
        o.name === 'model' &&
        (o.input_tokens == null ||
          o.output_tokens == null ||
          (o.tokens != null && o.input_tokens + o.output_tokens !== o.tokens)),
    ),
  );
}
// R48: the version and type tabs show the return and first-try shares over one
// known-history sample, reusing metrics.returned, metrics.first and
// metrics.known like the equal-period comparison. Tasks with incomplete
// history stay in the total but out of both denominators. Without known tasks
// the shares render dashes and the sample is zero of the total; a real zero
// share renders 0%. Next to the duration percentiles a «Со временем» column
// counts the timed sample m.timed of the completed total m.n, so the known
// history volume stays independent of duration. Measurement-date mode keeps
// no completion metrics.
export function versionTable(jobs: Report[], kind: 'version' | 'type', byActivity = activity) {
  const label = (r: Report) => (kind === 'type' ? category(r) : (r.version ?? 'Без версии'));
  const moneyCol = cash ? ['По формуле'] : [];
  const money = (a: Sample[]) => (cash ? [price(a)] : []);
  const row = (name: string, rs: Report[]) => {
    const m = metrics(rs);
    return cols([
      escapeHtml(name),
      rs.length,
      ...(!byActivity
        ? [
            m.ok,
            percent(m.first),
            percent(m.returned),
            m.known + ' из ' + m.n,
            time(m.median),
            time(m.p90),
            m.timed + ' из ' + m.n,
            fmt(m.avgIn.value),
            fmt(m.avgOut.value),
            m.incomplete ? 'Неполно' : fmt(m.perOk),
          ]
        : [known(m.input), known(m.output)]),
      known(m.total),
      ...money(flat(rs)),
    ]);
  };
  return table(
    [
      kind === 'type' ? 'Тип' : 'Конфигурация',
      'Задачи',
      ...(!byActivity
        ? ['Принято', 'Сразу', 'С возвратом', 'Известно', 'Медиана', 'P90', 'Со временем', 'Вход / зад.', 'Выход / зад.', 'Ток. / результат']
        : ['Вход', 'Выход']),
      'Токены',
      ...moneyCol,
    ],
    [...new Set(jobs.map(label))].map((l) =>
      row(
        l,
        jobs.filter((x) => label(x) === l),
      ),
    ),
    row('Итого', jobs),
  );
}
function graph() {
  const mode = select('measure').value,
    sp = mode === 'speed',
    ql = mode === 'quality',
    run = mode === 'run',
    avg = mode === 'avg',
    cum = mode === 'cum',
    line = sp || ql || run;
  const monetary = mode === 'price';
  const overall = !line && !monetary && mode !== 'avg' && lacksBreakdown(visible);
  const costs = monetary ? bins.map(b => estimate(flat(b.jobs), rates)) : [];
  const avgData = avg ? avgSamples(bins) : [];
  const ranged = costs.some(c => c.maxKopecks != null);
  const minimum = costs.some(c => c.partial && c.maxKopecks == null && c.kopecks > 0);
  const colors = ['#375de9', monetary ? '#acbffd' : line ? '#c86c1f' : '#16a58c'];
  const labs = monetary
    ? ranged ? ['Минимум · ₽', 'До максимума · ₽'] : minimum ? ['Минимум · ₽'] : ['Оценка · ₽']
    : overall
      ? ['Всего токенов']
      : sp
        ? ['Медиана', 'P90']
        : ql
          ? ['Принято', 'С первой попытки']
          : run
            ? ['Проверки · с', 'CPU · ядро-с']
            : ['Входные', 'Выходные'];
  el('chartTitle').textContent = monetary
    ? 'Оценка по формуле'
    : sp
      ? 'Длительность задач'
      : ql
        ? 'Приёмка задач'
        : run
          ? 'Вычисления'
          : avg
            ? 'Вход и выход на задачу'
            : cum
              ? 'Накопленный расход'
              : 'Расход токенов';
  el('chartLegend').innerHTML = labs
    .map((v, i) => '<span style="--c:' + colors[i] + '">' + v + '</span>')
    .join('');
  let input = 0,
    output = 0,
    total = 0,
    partial = false;
  const data = bins.map((b, i) => {
    if (monetary) {
      const cost = costs[i];
      if (cost.maxKopecks != null) return [cost.kopecks / 100, (cost.maxKopecks - cost.kopecks) / 100];
      partial ||= cost.partial;
      // A known positive minimum is drawn as a column; only a partial interval
      // without any known amount stays a gap. The exact amount still renders.
      return [cost.partial && cost.kopecks === 0 ? null : cost.kopecks / 100];
    }
    if (avg) {
      partial ||= avgData[i].inputN < avgData[i].total || avgData[i].outputN < avgData[i].total;
      return [avgData[i].input, avgData[i].output];
    }
    const m = metrics(b.jobs);
    if (overall) {
      total += m.total.value;
      partial ||= !!m.total.missing;
      return [cum ? total : m.total.value];
    }
    input += m.input.value;
    output += m.output.value;
    partial ||= !!(m.input.missing || m.output.missing);
    if (sp) return [m.median, m.p90];
    if (ql) return [m.success, m.first];
    if (run) return [m.ci / 1e6, m.cpu.missing ? null : m.cpu.value / 1e6];
    if (cum) return [input, output];
    return [m.input.value, m.output.value];
  });
  const plot = el('plot'),
    W = Math.max(210, plot.clientWidth),
    H = 218,
    L = W < 400 ? 51 : 62,
    P = H - 30,
    dx = (W - L - 3) / bins.length;
  const max = data.reduce(
    (n, [x, y]) => Math.max(n, line || avg ? Math.max(x ?? 0, y ?? 0) : (x ?? 0) + (y ?? 0)),
    1,
  );
  const unit = Math.pow(10, Math.floor(Math.log10(max))) / 2;
  const top = ql ? 100 : Math.ceil(max / unit) * unit,
    Y = (n: number) => P - ((P - 12) * n) / top,
    X = (i: number) => L + (i + 0.5) * dx;
  let html = '<svg role="group" aria-label="Динамика за период" viewBox="0 0 ' + W + ' ' + H + '">';
  for (let k = 0; k <= 4; k++) {
    const v = (k / 4) * top,
      label = sp
        ? time(v)
        : ql
          ? v + '%'
          : v >= 1e6
            ? decimal(v / 1e6) + 'М'
            : v >= 1000
              ? decimal(v / 1000) + 'к'
              : decimal(v, 2);
    html +=
      '<path d="M' +
      L +
      ' ' +
      Y(v) +
      'H' +
      (W - 2) +
      '" stroke="#dbe4f3" stroke-dasharray="3 4"/><text x="' +
      (L - 5) +
      '" y="' +
      (Y(v) + 4) +
      '" text-anchor="end">' +
      label +
      '</text>';
  }
  if (line)
    colors.forEach((c, j) => {
      let d = '';
      data.forEach((pair, i) => {
        const v = pair[j];
        if (v != null) d += (i && data[i - 1][j] != null ? 'L' : 'M') + X(i) + ' ' + Y(v);
      });
      if (d) html += '<path stroke="' + c + '" stroke-width="2.6" fill="none" d="' + d + '"/>';
    });
  data.forEach((pair, i) => {
    const b = bins[i],
      x = X(i),
      width = Math.min(dx * 0.62, 78),
      [a, h = 0] = pair.map((n) => n ?? 0);
    const tag =
      span(b.start, b.end) +
      ' · ' +
      (monetary
        ? costText(costs[i])
        : avg
          ? avgLabel(avgData[i])
          : labs
              .map(
                (l, k) =>
                  l +
                  ' ' +
                  (pair[k] == null
                    ? '—'
                    : sp
                      ? time(pair[k])
                      : ql
                        ? percent(pair[k])
                        : run
                          ? decimal(pair[k]!, 3)
                          : fmt(pair[k])),
              )
              .join(' · '));
    html +=
      '<g data-bin="' +
      i +
      '" role="button" tabindex="0" aria-label="' +
      tag +
      '"><title>' +
      tag +
      '</title>';
    if (line)
      pair.forEach((v, k) => {
        if (v != null)
          html +=
            '<circle cx="' +
            x +
            '" cy="' +
            Y(v) +
            '" r="4" fill="' +
            colors[k] +
            '" stroke="white" stroke-width="1.2"/>';
      });
    else if (avg) {
      // Side by side bars: the averages come from different samples and never
      // stack into a total.
      const w = width / 2 - 1;
      html +=
        '<rect x="' +
        (x - w - 0.5) +
        '" y="' +
        Y(a) +
        '" width="' +
        w +
        '" height="' +
        (P - Y(a)) +
        '" rx="3" fill="' +
        colors[0] +
        '"/><rect x="' +
        (x + 0.5) +
        '" y="' +
        Y(h) +
        '" width="' +
        w +
        '" height="' +
        (P - Y(h)) +
        '" rx="3" fill="' +
        colors[1] +
        '"/>';
    } else
      html +=
        '<rect x="' +
        (x - width / 2) +
        '" y="' +
        Y(a + h) +
        '" width="' +
        width +
        '" height="' +
        (P - Y(a + h)) +
        '" rx="3" fill="' +
        colors[1] +
        '"/><rect x="' +
        (x - width / 2) +
        '" y="' +
        Y(a) +
        '" width="' +
        width +
        '" height="' +
        (P - Y(a)) +
        '" fill="' +
        colors[0] +
        '"/>';
    if (i % Math.ceil(56 / dx) === 0)
      html +=
        '<text x="' +
        x +
        '" y="' +
        (P + 19) +
        '" text-anchor="middle">' +
        date(b.start).slice(0, 5) +
        '</text>';
    html +=
      '<rect class="target" x="' +
      (x - dx / 2) +
      '" y="0" width="' +
      dx +
      '" height="' +
      H +
      '" fill="transparent"/></g>';
  });
  plot.innerHTML = html + '</svg>';
  el('trendFoot').textContent =
    'Выберите интервал для разбивки. ' +
    (cum
      ? 'Сумма с начала периода. '
      : avg
        ? 'Среднее на задачу. '
        : run
          ? 'CPU потока вне проверок. '
          : sp
            ? 'P90 — срок завершения 90% задач. '
            : '') +
    (overall ? 'Разбивка входа и выхода неполная. ' : '') +
    (minimum ? '≥ — известный минимум расходов. ' : '') +
    (ranged ? rangeNote + ' ' : '') +
    (partial && !line ? 'По известным измерениям.' : '');
}
export function tasks(jobs: Report[], take: number, byActivity = activity) {
  const sort = select('sort').value;
  const score = (r: Report) =>
    sort === 'time'
      ? (elapsed(r) ?? -1)
      : sort === 'tokens'
        ? totals(r.ops).total.value
        : sort === 'rework'
          ? totals(r.ops).rework.value
          : Date.parse(r.last ?? '') || 0;
  return table(
    [
      'Задача',
      'Тип',
      'Состояние',
      byActivity ? 'Время операций' : 'Время',
      'Вход',
      'В т. ч. кэш',
      'Выход',
      'Токены',
      'Доработка',
      ...(cash ? ['По формуле'] : []),
    ],
    [...jobs]
      .sort((a, b) => score(b) - score(a))
      .slice(0, take)
      .map((r) => {
        const m = totals(r.ops);
        // Only an empty partial history is unmeasured: ops may exist without model calls.
        const unmeasured = r.partial && r.ops.length === 0;
        return cols([
          '<button class="jobLink" data-job="' +
            escapeHtml(r.id) +
            '">#' +
            escapeHtml(r.id.slice(0, 6)) +
            ' · ' +
            escapeHtml(titles.get(r.id) ?? category(r)) +
            '</button>',
          escapeHtml(category(r)),
          escapeHtml(labels[r.state] ?? r.state) +
            (r.partial ? ' <b class="warn">Неполная история</b>' : ''),
          time(byActivity ? (unmeasured ? null : m.time / 1000) : elapsed(r)),
          unmeasured ? '—' : known(m.input),
          unmeasured ? '—' : known(m.cache),
          unmeasured ? '—' : known(m.output),
          unmeasured ? '—' : known(m.total),
          unmeasured ? '—' : known(m.rework),
          ...(cash ? [unmeasured ? '—' : price(r.ops)] : []),
        ]);
      }),
  );
}
function list() {
  el('taskTitle').textContent = 'Задачи · ' + visible.length;
  el('statsTasks').innerHTML =
    tasks(visible, limit) + (visible.length > limit ? '<button id="moreTasks">Показать ещё</button>' : '');
}
function render() {
  activity = select('basis').value === 'activity';
  const k = select('kind').value,
    period = Number(select('period').value);
  const jobs = all.filter(
    (j) => k === 'both' || (k === 'all' ? j.category !== 'improvement' : j.category === k),
  );
  const end = (Math.floor(Date.now() / day) + 1) * day;
  let start = end - day;
  for (const j of jobs) {
    for (const stamp of [j.started, j.last, ...j.ops.map((o) => o.time)]) {
      if (stamp && Number.isFinite(Date.parse(stamp)))
        start = Math.min(start, Math.floor(Date.parse(stamp) / day) * day);
    }
  }
  if (period) start = end - period * day;
  for (const opt of select('measure').options)
    opt.hidden = opt.disabled =
      (!cash && opt.value === 'price') || (activity && ['avg', 'speed', 'quality'].includes(opt.value));
  if (select('measure').selectedOptions[0].disabled) select('measure').value = 'total';
  visible = selectPeriod(jobs, start, end, activity);
  limit = 10;
  bins = series(jobs, start, end, activity);
  const caption = span(start, end) + ' · UTC';
  const days = (end - start) / day;
  el('range').textContent =
    caption +
    ' · ' +
    (days <= 21 ? 'По дням' : days <= 168 ? 'По неделям' : days <= 730 ? 'По месяцам' : 'По кварталам');
  el('factoryDate').textContent = caption;
  const undated = jobs.filter((j) => closed(j) && !j.last).length;
  el('statsNotice').textContent = [
    k === 'all' ? 'Фоновые улучшения доступны отдельно.' : '',
    undated ? 'Без даты завершения · ' + undated + '.' : '',
    activity
      ? 'По времени завершения операций, включая активные задачи.'
      : jobs.some((j) => !closed(j))
        ? 'Активные задачи видны в режиме «По дате операции».'
        : '',
    !visible.length ? 'Нет измерений для выбранного периода.' : '',
  ]
    .filter(Boolean)
    .join(' ');
  el('dashboard').hidden = !visible.length;
  if (!visible.length) return;
  el('factorySummary').innerHTML = factoryStrip(visible);
  graph();
  compare(start, end);
  el('factoryDetail').innerHTML = breakdown(visible, 'factory');
  list();
}
function interval(index: number) {
  const b = bins[index];
  detail = b.jobs;
  const d = dialog('interval');
  d.innerHTML =
    '<div class="between"><h2>' +
    span(b.start, b.end) +
    '</h2><button data-close aria-label="Закрыть">×</button></div>' +
    (detail.length
      ? factoryStrip(detail) +
        '<div id="intervalTable">' +
        breakdown(detail, 'interval') +
        '</div><h3>Задачи за период</h3>' +
        tasks(detail, detail.length)
      : '<p>За этот интервал данных нет.</p>');
  d.showModal();
}
function showRework() {
  if (!jobReport) return;
  const ops = jobReport.ops.filter((o) => o.rework);
  const d = dialog('reworkStats');
  d.innerHTML =
    '<div class="between"><h2>Доработка · ' +
    known(totals(ops).total) +
    ' ток.</h2><button data-close aria-label="Закрыть">×</button></div><p>Исправления и повторные проверки уже включены в итог задачи.</p>' +
    table(
      ['Исполнитель', 'Время', 'Вход', 'Выход', 'Всего токенов', ...(cash ? ['По формуле'] : [])],
      ops.map((o) => {
        const m = totals([o]);
        return cols([
          escapeHtml(role(o.role)),
          time(o.elapsed_us / 1000),
          known(m.input),
          known(m.output),
          known(m.total),
          ...(cash ? [price([o])] : []),
        ]);
      }),
    );
  d.showModal();
}
function formula() {
  const d = dialog('rates');
  d.innerHTML =
    '<div class="between"><h2>Формула оценки</h2><button data-close aria-label="Закрыть">×</button></div><p>Задайте цену единицы. Ноль исключает компонент. Ставки в примере условные. GPU неизвестен без измерений.</p><form>' +
    units
      .map(
        ([name, unit], i) =>
          '<label>' +
          name +
          ' · ₽ / ' +
          unit +
          '<input type="number" step="0.000001" min="0" max="1000000" required value="' +
          rates[i] +
          '"></label>',
      )
      .join('') +
    '<output></output><label><input type="checkbox" ' +
    (cash ? 'checked' : '') +
    '> Показывать оценку в итогах и разбивке</label><div class="between"><button type="button" class="bare">Пример ставок</button><button type="submit" class="primary">Применить</button></div><p>Ставки хранятся в этом браузере для выбранной фабрики. Оценка не меняет лимиты запуска.</p></form>';
  const form = d.querySelector('form')!,
    inputs = [...form.querySelectorAll<HTMLInputElement>('input[type=number]')];
  const read = () => inputs.map((i) => i.valueAsNumber);
  const preview = () => {
    const rr = read(),
      desc = rr
        .map((v, i) => (v ? units[i][0] + ' × ' + decimal(v, 6) + (i < 3 ? ' / 1 млн' : '') : ''))
        .filter(Boolean)
        .join(' + ');
    const a = !el('statsPanel').hidden ? flat(visible) : (jobReport?.ops ?? []);
    const note = form.checkValidity() ? costNote(a, rr) : '';
    form.querySelector('output')!.textContent = form.checkValidity()
      ? (desc || 'Все ставки нулевые') +
        ' = ' +
        price(a, rr) +
        ' · ' +
        (!el('statsPanel').hidden ? 'за выбранный период' : 'по задаче') +
        (note ? '. ' + note : '')
      : 'Проверьте значения коэффициентов';
  };
  form.querySelector<HTMLButtonElement>('.bare')!.onclick = () => {
    inputs.forEach((n, i) => (n.value = String(defaults[i])));
    preview();
  };
  form.oninput = preview;
  form.onsubmit = (e) => {
    e.preventDefault();
    rates = read();
    cash = form.querySelector<HTMLInputElement>('input[type=checkbox]')!.checked;
    try {
      localStorage.setItem(key(team), JSON.stringify({ show: cash, rates }));
    } catch {
      /* in-memory preference */
    }
    d.close();
    if (!el('statsPanel').hidden) render();
    else repaint();
  };
  preview();
  d.showModal();
}
async function reload() {
  const ticket = ++requestId;
  el('dashboard').hidden = true;
  el('statsNotice').textContent = 'Загружаем измерения…';
  try {
    const r = await fetch('/api/factories/' + encodeURIComponent(team) + '/analytics');
    if (!r.ok) throw Error();
    const data = await r.json();
    if (ticket !== requestId || data.team !== team) return;
    all = data.jobs;
    render();
  } catch {
    if (ticket === requestId)
      el('statsNotice').textContent = 'Не удалось загрузить статистику. Попробуйте обновить.';
  }
}
export function openStats(
  t: { id: string; title: string; jobs: Summary[]; improvements?: Summary[] },
  navigate: (id: string) => void,
) {
  loadSettings(t.id);
  go = navigate;
  titles = new Map([...t.jobs, ...(t.improvements ?? [])].map((j) => [j.id, j.title]));
  el('statsName').textContent = t.title;
  all = [];
  visible = [];
  void reload();
}
let repaint: () => void;
export function initAnalytics(refresh: () => void) {
  repaint = refresh;
  select('liveGroup').onchange = () => { if (jobReport) liveBars(jobReport); };
  el('loop').onclick = showRework;
  for (const id of ['period', 'kind', 'basis']) select(id).onchange = render;
  select('sort').onchange = list;
  select('measure').onchange = graph;
  el('reloadStats').onclick = reload;
  new ResizeObserver(() => {
    if (!el('statsPanel').hidden && el('plot').clientWidth && bins.length) graph();
  }).observe(el('plot'));
  el('plot').onkeydown = (e) => {
    if (['Enter', ' '].includes(e.key) && e.target instanceof SVGElement && e.target.dataset.bin) {
      e.preventDefault();
      interval(Number(e.target.dataset.bin));
    }
  };
  document.addEventListener('click', (e) => {
    if (!(e.target instanceof Element)) return;
    const target = e.target.closest<HTMLElement | SVGElement>('.analytics button,.analytics [data-bin]');
    if (!target) return;
    const data = target.dataset;
    if (data.close !== undefined) target.closest('dialog')?.close();
    if (data.formula !== undefined) formula();
    if (data.job) {
      dialog('interval').close();
      go(data.job);
    }
    if (data.bin !== undefined) interval(Number(data.bin));
    if (target.id === 'moreTasks') {
      limit += 15;
      list();
    }
    if (data.area && data.tab) {
      const place = data.area as Area;
      group[place] = data.tab;
      const jobs = place === 'task' ? [jobReport!] : place === 'factory' ? visible : detail;
      el(place === 'factory' ? 'factoryDetail' : place + 'Table').innerHTML = breakdown(jobs, place);
    }
  });
}
