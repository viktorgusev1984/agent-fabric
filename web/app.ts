import type { Metrics, Run, Owner, Evidence, Release, State, Review } from './types';

const $ = (id: string) => document.getElementById(id) as HTMLInputElement;
const esc = (value: unknown) =>
  String(value ?? '').replace(
    /[&<>"']/g,
    (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' })[c]!,
  );
const paths: Record<string, string> = {
  design: 'M3 3h7v7H3z M14 14h7v7h-7z M10 6h7v8 M6 10v8h8',
  runs: 'M3 12h4l3-9 4 18 3-9h4',
  files: 'M3 6a2 2 0 0 1 2-2h5l2 3h7a2 2 0 0 1 2 2v10H3z M3 11h18',
  decisions: 'M7 17l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H7z M8 10l3 3 5-6',
  versions: 'M3 11a9 9 0 1 1 2 7 M3 5v6h6 M12 7v5l3 2',
  play: 'M6 4v16l13-8z',
  check: 'M5 12l4 4L19 6',
  x: 'M6 6l12 12M6 18 18 6',
  clock: 'M12 7v5l3 2 M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0',
  warn: 'M12 8v5m0 3v.2 M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0',
  refresh: 'M20 5v6h-6 M4 19v-6h6 M20 11a8 8 0 0 0-15-3 M4 13a8 8 0 0 0 15 3',
  down: 'M12 3v12m-5-5 5 5 5-5 M4 15v5h16v-5',
  arrow: 'M4 12h16m-6-6 6 6-6 6',
  plus: 'M4 12h16M12 4v16',
  right: 'M9 6l6 6-6 6',
  db: 'M4 6a8 3 0 1 0 16 0 8 3 0 1 0-16 0 M4 6v12a8 3 0 0 0 16 0V6M4 12a8 3 0 0 0 16 0',
  calc: 'M20 5h-9l-3 15-3-7H2 M14 12l6 7m0-7-6 7',
  sheet: 'M3 4h18v16H3z M3 9h18M3 14h18M10 9v11',
  text: 'M4 5h16M4 10h10M4 15h16M4 20h8',
  empty: 'M3 13v6h18v-6l-4-8H7zM3 13h5l2 3h4l2-3h5',
  join: 'M4 3v3c0 5 8 2 8 8v7m8-18v3c0 5-8 2-8 8M8 17l4 4 4-4',
  end: 'M5 21V4h14l-3 5 3 5H5',
  doc: 'M5 21V3h9l5 5v13z M14 3v6h5 M9 13h6m-6 4h6',
  edit: 'M15 5l4 4 M4 20l5-1 12-12-4-4L5 15z',
};
function icon(name: string, size = 17) {
  return `<svg width="${size}" height="${size}" viewBox="0 0 24 24" fill="none" stroke="currentColor"
    stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${paths[name]}"/></svg>`;
}

const tabs = {
  design: 'Устройство',
  runs: 'Выполнение',
  files: 'Артефакты',
  decisions: 'Решения',
  versions: 'Изменения',
};
const states: Record<string, string> = {
  queued: 'В очереди',
  running: 'В работе',
  waiting: 'Ждёт решения',
  done: 'Готово',
  failed: 'Ошибка',
  partial: 'Часть доставок не прошла',
  stopped: 'Остановлен',
};
const source = (r: Run) => ({ gitlab: 'GitLab', s3: 'S3' })[r.source] || 'JSON';
const mode = (r: Run) => (r.mode === 'auto' ? 'Автономно' : 'С эскалацией');
const when = (v: string, second = false) =>
  new Date(v).toLocaleString('ru-RU', {
    day: 'numeric',
    month: 'short',
    hour: '2-digit',
    minute: '2-digit',
    ...(second ? { second: '2-digit' } : {}),
  });
const num = (v: number | null) =>
  v == null ? '—' : v.toLocaleString('ru-RU', { maximumFractionDigits: 3 });
const status = (s: string) => `<span class="badge ${s}"><i></i>${states[s]}</span>`;
const key = (r: Run) => '#' + esc(r.id.slice(0, 7));
const rev = (v: number) => `<span class="rev">v${esc(v)}</span>`;
const download = (r: Run) =>
  r.output_hash
    ? `<a class="button" download href="/api/runs/${encodeURIComponent(r.id)}/report">${icon('down')}Скачать XLSX</a>`
    : '';
const button = (action: string, label: string, cls = '', id: string | number = '') =>
  `<button class="${cls}" data-action="${action}" data-id="${esc(id)}">${label}</button>`;
const actionLink = (tab: string, label: string) =>
  `<a href="#${tab}" class="link">${label} ${icon('arrow', 15)}</a>`;
const active = () => state.releases.find((v) => v.version === state.active)!;
const selected = () => state.runs.find((r) => r.id === current);
const release = (r: Run) => state.releases.find((v) => v.version === r.version)!;

let state: State,
  current: string | undefined,
  timer: number,
  toastTimer: number,
  generation = 0,
  writing = false;
let tab: keyof typeof tabs = 'design';
const modal = document.getElementById('modal') as HTMLDialogElement;
$('start').innerHTML = icon('play') + 'Новый запуск';
$('refresh').innerHTML = icon('refresh');

function notice(message: string) {
  clearTimeout(toastTimer);
  $('toast').textContent = message;
  $('toast').hidden = false;
  toastTimer = setTimeout(() => ($('toast').hidden = true), 5000);
}

async function request<T = { id?: string }>(path: string, data?: unknown, key?: string): Promise<T> {
  const response = await fetch(
    '/api/' + path,
    data == null
      ? { cache: 'no-store' }
      : {
          method: 'POST',
          headers: { 'Content-Type': 'application/json', ...(key ? { 'Idempotency-Key': key } : {}) },
          body: JSON.stringify(data),
        },
  );
  const result = await response.json().catch(() => null);
  if (!response.ok || !result)
    throw new Error(typeof result?.detail === 'string' ? result.detail : 'Не удалось выполнить запрос');
  return result;
}

async function refresh(force = false) {
  const seq = ++generation;
  clearTimeout(timer);
  try {
    const next = await request<State>('state');
    if (seq !== generation) return;
    const changed = JSON.stringify(next) !== JSON.stringify(state);
    state = next;
    if (!selected()) current = state.runs[0]?.id;
    if (changed || force) render();
    $('start').disabled = false;
  } catch (e) {
    if (!state)
      $('view').innerHTML =
        `<section class="card pad">Нет связи с фабрикой. ${button('refresh', 'Повторить')}</section>`;
    notice(e instanceof Error ? e.message : 'Ошибка запроса');
  } finally {
    if (seq !== generation) return;
    const fast = state?.runs.some((r) => ['queued', 'running'].includes(r.status));
    timer = setTimeout(refresh, fast ? 750 : 6000);
  }
}

function render() {
  if (!state) return;
  const section = location.hash.slice(1);
  tab = Object.hasOwn(tabs, section) ? (section as keyof typeof tabs) : 'design';
  const waits = state.runs.filter((r) => r.status === 'waiting').length;
  $('tabs').innerHTML = Object.entries(tabs)
    .map(
      ([id, title]) =>
        `<a href="#${id}" ${tab === id ? 'aria-current="page"' : ''}>${icon(id)}${title}${id === 'decisions' && waits ? `<b>${waits}</b>` : ''}</a>`,
    )
    .join('');
  const r = selected();
  const views = { design, runs, files, decisions, versions };
  const empty = `<div class="card pad"><h2>Пока нет запусков</h2><p>Запустите агента на примере GitLab или загрузите свой JSON.</p></div>`;
  $('view').innerHTML = ['design', 'files', 'runs'].includes(tab) && !r ? empty : views[tab](r!);
  watchDiagram();
}

function go(id: string, section: string) {
  current = id;
  if (location.hash === '#' + section) render();
  else location.hash = section;
  window.scrollTo(0, 0);
}

function bar(r: Run) {
  const option = (item: Run) =>
    `<option value="${esc(item.id)}" ${item.id === r.id ? 'selected' : ''}>${key(item)} · ${when(item.created_at)} · ${source(item)} · v${item.version}</option>`;
  return `<div class="runbar row">
    <strong>Запуск</strong><select id="pick" aria-label="Выбрать запуск">${state.runs.map(option).join('')}</select>
    ${status(r.status)}<span class="fill"></span>
    <span class="row meta">${icon('clock', 15)}${esc(r.period)} · ${mode(r)}</span>
    ${r.version !== state.active ? `<span class="muted">Сейчас активна v${state.active}</span>` : ''}
  </div>`;
}

function warning(r: Run) {
  if (r.status === 'waiting')
    return `<div class="callout row">${icon('warn', 20)}<div class="fill">Новый заголовок «${esc(r.header)}» требует решения до ${when(r.deadline!)}.</div>${actionLink('decisions', 'Решить')}</div>`;
  if (['failed', 'stopped', 'partial'].includes(r.status))
    return `<div class="callout error row">${icon('warn', 20)}<div class="fill">${esc(r.error || states[r.status])}</div>
    ${r.status === 'partial' ? button('retry', 'Повторить доставку', '', r.id) : tab !== 'runs' ? actionLink('runs', 'Открыть журнал') : ''}</div>`;
  return '';
}

function steps(r: Run): Record<string, string[]> {
  const v = release(r);
  const filtered = v.exclude_bots
    ? 'Черновики и MR ботов исключены.'
    : 'Черновики исключены. MR ботов участвуют в расчёте.';
  return {
    T: [
      'play',
      'Запуск',
      'Параметры',
      `Неделя ${r.period}, версия v${r.version}. ${mode(r)}. Повтор использует сохранённый вход и правила этого запуска.`,
    ],
    V: [
      'db',
      source(r),
      'Проверка',
      r.source === 's3'
        ? 'Локальная выгрузка S3. Проверка манифеста, контрольных сумм и схемы JSONL. При потере части расчёт останавливается.'
        : 'Локальная выгрузка GitLab. Проверка полноты страниц, курсоров и полей MR. При разрыве расчёт останавливается.',
    ],
    D: [
      'calc',
      'Расчёт',
      'Часы и MR',
      `От первого коммита до слияния в календарных часах. ${filtered} Дубли учитываются один раз, пропуски не входят в среднее.`,
    ],
    X: [
      'sheet',
      'Таблица',
      'Excel',
      `Строки отчёта. Заголовок «${r.header}». При расхождении с «${v.header}» требуется решение владельца или остановка в автономном режиме.`,
    ],
    L: [
      'text',
      'Резюме',
      'Есть MR',
      'Краткий текст по трём агрегатам. Локальный шаблон не получает тексты MR или имена авторов. Вызовов модели нет.',
    ],
    E: [
      'empty',
      'Нет MR',
      'Нет строк',
      'При пустой выборке в отчёт добавляется пояснение. Среднее остаётся пустым.',
    ],
    J: [
      'join',
      'Сборка',
      'Сверка XLSX',
      'Таблица и одно из двух пояснений объединяются в XLSX. Перед публикацией проверяются значения.',
    ],
    S: [
      'files',
      'Доставка',
      'Две папки',
      'Две локальные копии с независимыми квитанциями. При частичном сбое повтор обрабатывает только незавершённую доставку.',
    ],
    A: [
      'end',
      'Готово',
      'Результат',
      'Обе доставки подтверждены. Итоговый файл доступен в разделе «Артефакты».',
    ],
    F: [
      'warn',
      'Остановка',
      'Диагностика',
      'Дальнейшие шаги остановлены. Подробности доступны в журнале выполнения.',
    ],
  };
}

function stepStatus(r: Run, id: string) {
  const here = r.step === id;
  const seen = r.events.some((e) => e.step === id);
  if (
    (here || (r.step === 'F' && r.events.filter((e) => e.step !== 'F').at(-1)?.step === id)) &&
    ['failed', 'stopped', 'partial'].includes(r.status)
  )
    return r.status;
  if (here && r.status !== 'done') return r.status;
  return seen ? 'done' : 'skip';
}

function diagram(r: Run) {
  const positions = {
    T: [1, 2],
    V: [2, 2],
    D: [3, 2],
    X: [4, 1],
    L: [4, 2],
    E: [4, 3],
    J: [5, 2],
    S: [6, 2],
    A: [7, 2],
  };
  const info = steps(r);
  return `<div class="graph-scroll"><div class="graph" id="graph">
    <svg id="edges" width="100%" height="100%" aria-hidden="true"></svg>
    ${Object.entries(positions)
      .map(([id, [x, y]]) => {
        const [glyph, label, subtitle] = info[id];
        const s = stepStatus(r, id);
        const mark =
          s === 'done' ? 'check' : ['queued', 'waiting', 'running'].includes(s) ? 'clock' : 'x';
        return `<button id="node-${id}" data-action="step" data-id="${id}" class="node ${s} col${x} row${y}"
        aria-label="${id} · ${label} · ${states[s] || 'Не выполнялся'}">
        <span class="glyph">${icon(glyph, 20)}</span>
        <span class="caption">${label}<small>${subtitle}</small></span>
        ${s === 'skip' ? '' : `<span class="mark">${icon(mark, 12)}</span>`}
      </button>`;
      })
      .join('')}
  </div></div>`;
}

// Route connections between measured card borders, also when the grid turns vertical.
function graphLinks(r: Run) {
  return Object.entries(release(r).graph).flatMap(([a, targets]) => targets.map((b) => [a, b]));
}
const observer = new ResizeObserver(draw);
function watchDiagram() {
  observer.disconnect();
  if ($('graph')) {
    observer.observe($('graph'));
    draw();
  }
}

function draw() {
  if (!$('graph')) return;
  const box = $('graph').getBoundingClientRect();
  const vertical = matchMedia('(max-width:680px)').matches;
  const point = (id: string, out: boolean) => {
    const n = $('node-' + id).getBoundingClientRect();
    return vertical
      ? [(out ? n.bottom : n.top) - box.top, n.left + n.width / 2 - box.left]
      : [(out ? n.right : n.left) - box.left, n.top + n.height / 2 - box.top];
  };
  const path = graphLinks(selected()!)
    .filter(([a, b]) => $('node-' + a) && $('node-' + b))
    .map(([a, b]) => {
      const [x, y] = point(a, true),
        [end, z] = point(b, false),
        m = (x + end) / 2;
      const skip = [a, b].some((id) => $('node-' + id).classList.contains('skip'));
      const d =
        y === z
          ? `M${x} ${y}H${end}`
          : `M${x} ${y}H${m - 9} Q${m} ${y} ${m} ${y + 9 * Math.sign(z - y)}V${z - 9 * Math.sign(z - y)}Q${m} ${z} ${m + 9} ${z}H${end}`;
      return `<g class="${skip ? 'unused' : 'used'}"><path d="${d}" fill="none" stroke="currentColor" stroke-width="1.65"/>
      <path d="M${end} ${z}l-7 -4v8Z" fill="currentColor"/></g>`;
    })
    .join('');
  $('edges').innerHTML = vertical ? `<g transform="matrix(0 1 1 0 0 0)">${path}</g>` : path;
}

function result(r: Run) {
  if (!r.metrics) return '';
  const { merged_count: count, missing_duration_count: missing, avg_hours: avg } = r.metrics;
  return `<section class="card results row">
    <div class="result-name"><span class="glyph green">${icon('sheet', 22)}</span><div><h2>${r.output_hash ? 'Отчёт за неделю' : 'Расчёт за неделю'}</h2><p>${esc(r.period)} · ${source(r)}</p></div></div>
    <div><small>Слито MR</small><strong>${num(count)}</strong></div>
    <div><small>Среднее время</small><strong>${avg == null ? 'Нет данных' : num(avg) + ' ч'}</strong></div>
    <div><small>Без времени</small><strong>${num(missing)}</strong></div>
    ${download(r)}
  </section>`;
}

function design(r: Run) {
  return `${bar(r)}${warning(r)}
    <section class="card">
      <div class="cardhead row"><h2 class="fill">Схема процесса</h2>
      <span class="legend row"><i></i>Пройдено<span></span>Без выполнения</span></div>
      ${diagram(r)}
      <div class="cardfoot row"><span class="fill">Выберите шаг на схеме, чтобы увидеть его правила и события.</span>${r.step === 'F' ? button('step', 'Причина остановки', 'danger', 'F') : ''}${actionLink('runs', 'Журнал выполнения')}</div>
    </section>
    ${result(r)}${historyTable(r, 5)}`;
}

function historyTable(r: Run, limit?: number) {
  return `<section class="card">
    <div class="cardhead row"><h2 class="fill">${limit ? 'Последние запуски' : 'История запусков'}</h2>
      ${limit ? actionLink('runs', 'Все запуски (' + state.runs.length + ')') : ''}</div>
    <div class="table-wrap"><table><thead><tr><th>Запуск</th><th>Дата и время</th><th>Источник</th><th>Период</th><th>Версия</th><th>Состояние</th><th></th></tr></thead>
    <tbody>${state.runs
      .slice(0, limit || state.runs.length)
      .map(
        (item) =>
          `<tr data-action="show" data-id="${esc(item.id)}" class="${item.id === r.id ? 'chosen' : ''}"><td>${button('show', key(item), 'bare mono', item.id)}</td>
        <td>${when(item.created_at, true)}</td><td>${source(item)}</td><td>${esc(item.period)}</td>
        <td>${rev(item.version)}</td><td>${status(item.status)}</td><td>${icon('right', 16)}</td></tr>`,
      )
      .join('')}</tbody></table></div>
  </section>`;
}

function timeline(r: Run, filter?: string) {
  const info = steps(r);
  const entries = r.events.filter((e) => !filter || e.step === filter);
  return entries.length
    ? `<ol class="timeline">${entries
        .map(
          (e) =>
            `<li><time>${when(e.at, true)}</time><strong>${esc(e.step)} · ${info[e.step]?.[1] || 'Событие'}</strong><span>${esc(e.message)}</span></li>`,
        )
        .join('')}</ol>`
    : '<p class="pad">Для этого шага нет событий в журнале.</p>';
}

function runs(r: Run) {
  return `${bar(r)}${warning(r)}
    <section class="card">
      <div class="cardhead row"><h2 class="fill">Журнал выполнения</h2>
      ${['done', 'failed', 'stopped'].includes(r.status) ? button('replay', icon('refresh') + 'Повторить запуск', '', r.id) : ''}
      ${download(r)}</div>
      ${timeline(r)}
    </section>${historyTable(r)}`;
}

function files(r: Run) {
  const names = { workspace: 'Рабочая папка', archive: 'Архив' };
  const usedBy = state.runs.filter((i) => i.id !== r.id && i.input_hash === r.input_hash);
  return `${bar(r)}${warning(r)}
    ${result(r)}
    <section class="card">
      <div class="cardhead row"><h2 class="fill">Происхождение</h2>
      ${r.status === 'done' ? `<a class="button" download href="/api/runs/${encodeURIComponent(r.id)}/task">${icon('down')}Скачать задачу JSON</a>` : ''}</div>
      <dl>
        <dt>Вход</dt><dd>${source(r)} · ${esc(r.period)} · локальная выгрузка</dd>
        <dt>SHA-256 входа</dt><dd class="mono">${esc(r.input_hash)}</dd>
        <dt>Другие запуски с этим входом</dt><dd>${usedBy.map((i) => button('show', key(i), 'bare mono', i.id)).join(' ') || 'Нет'}</dd>
        <dt>Правила</dt><dd>${rev(r.version)} ${esc(release(r).description)}</dd>
        <dt>Колонка часов</dt><dd>${esc(r.header)}</dd>
        <dt>Резюме</dt><dd>${esc(r.summary || '—')}</dd>
        <dt>Результат</dt><dd>${r.output_hash ? 'XLSX · ' + num(r.size) + ' байт' : 'Файл не собран'}</dd>
        ${r.output_hash ? `<dt>SHA-256 файла</dt><dd class="mono">${esc(r.output_hash)}</dd>` : ''}
      </dl>
    </section>
    <section class="card"><div class="cardhead row"><h2>Доставка на этом компьютере</h2></div>
      ${r.deliveries.map((d) => `<div class="row item"><strong class="fill">${names[d.target]}</strong><time>${when(d.at, true)}</time>${esc(d.error)}${status(d.status)}</div>`).join('') || '<p class="pad">Попыток доставки ещё не было.</p>'}
    </section>`;
}

function decisions(r: Run) {
  const pending = state.runs.filter((i) => i.status === 'waiting');
  const resolved = state.runs.filter((i) => i.status !== 'waiting' && i.header !== release(i).header);
  return `<section class="card">
    <div class="cardhead row"><h2 class="fill">Ждут решения · ${pending.length}</h2>${actionLink('versions', 'Настроить правила')}</div>
    ${
      pending
        .map(
          (i) => `<div class="item">
      <div class="row">${button('show', key(i), 'bare mono', i.id)} ${rev(i.version)}<strong>Новый заголовок колонки</strong><span class="fill"></span>До ${when(i.deadline!)}</div>
      <p>Ожидалось «${esc(release(i).header)}». В запуске указано «${esc(i.header)}». Подтвердите, что это календарные часы. Без ответа запись не продолжится.</p>
      <div class="row">${button('once', 'Только сейчас', 'primary', i.id)}${i.version === state.active ? button('always', 'Принять для будущих запусков', '', i.id) : 'Сменилась версия агента. Доступно только разовое разрешение.'}${button('stop', 'Остановить', 'danger', i.id)}</div>
    </div>`,
        )
        .join('') ||
      '<div class="pad"><h3>Открытых вопросов нет</h3><p>Чтобы проверить эскалацию, начните запуск с другим заголовком колонки и выберите режим «С эскалацией».</p></div>'
    }
  </section>
  <section class="card"><div class="cardhead row"><h2>Запуски с изменённым заголовком</h2></div>
    ${
      resolved
        .map(
          (i) => `<div class="item row">${button('show', key(i), 'bare mono', i.id)}${rev(i.version)}
      <span class="fill">${esc(release(i).header)} → ${esc(i.header)}</span>${status(i.status)}${button('show', 'Журнал', '', i.id)}</div>`,
        )
        .join('') || '<p class="pad">Все запуски соответствуют своим версиям шаблона.</p>'
    }
  </section>`;
}

function rules(v: Owner) {
  return `${v.exclude_bots ? 'Исключать' : 'Учитывать'} MR ботов · Колонка «${esc(v.header)}»`;
}

function learningInfo(source: Evidence) {
  const { first, last, skipped, evidence, verified_reports: count } = source;
  const origin = (k: string) => (evidence[k] ? 'реплика №' + evidence[k] : 'из базовой версии');
  const skip = skipped.length ? ' Пропущено реплик — ' + skipped.length + '.' : '';
  return `<p>Реплики владельца ${first}–${last}.${skip}
    Фильтр ботов — ${origin('exclude_bots')}. Заголовок — ${origin('header')}.</p>
    <p>${count ? 'Сверено результатов MCP — ' + count + '.' : 'Независимого результата MCP для сверки нет.'}</p>`;
}

function learningReview(preview: Review) {
  const { base, source, before, task, baseline, changed } = preview;
  const numbers = (m: Metrics) =>
    `${num(m.merged_count)} MR · ${m.avg_hours == null ? 'нет среднего' : num(m.avg_hours) + ' ч'} · без данных ${m.missing_duration_count}`;
  return `<p>Сравнение на ${source.sample === 'provided' ? 'вашей выборке' : 'встроенном примере GitLab'}.</p>
    <div class="comparison"><h3>Сейчас · v${base}</h3><p>${rules(before)}</p><strong>${numbers(baseline)}</strong></div>
    <div class="comparison proposed"><h3>${changed ? 'После выпуска' : 'Правила совпадают'}</h3>
      <p>${rules(task.owner)}</p><strong>${numbers(task.expected)}</strong></div>
    ${learningInfo(source)}
    <p>Проверены расчёт, оба формата входа, пустая неделя и XLSX. Проверьте смысл колонки и фильтра. Остальные настройки останутся прежними.</p>`;
}

function train() {
  openDialog(
    'Обучение из сессии CLI',
    `
    <p>Для еженедельного отчёта ищем два правила в репликах владельца. Они определяют учёт ботов и название колонки календарных часов.</p>
    <label>Сессия JSON или JSONL<input type="file" name="session" required accept=".json,.jsonl"></label>
    <small>Подойдёт журнал или экспорт. <a class="link" href="/api/examples/cli/session" download>Скачать учебную сессию</a></small>
    <label>Реплики владельца, от и до<input type="text" name="turns" placeholder="Все реплики" pattern="[1-9][0-9]*:[1-9][0-9]*"></label>
    <small>Например, 2:5. Нумерация с единицы, обе границы включены.</small>
    <label>Контрольная выборка JSON, необязательно<input type="file" name="sample" accept=".json"></label>
    <small>Без файла используем встроенный пример. Сессия передаётся локальному серверу и не сохраняется. Лимит запроса 12 МиБ.</small>`,
    'Сравнить правила',
    async (form) => {
      const session = form.elements.session.files?.[0],
        sample = form.elements.sample.files?.[0];
      if (!session || session.size + (sample?.size || 0) > 12 * 1024 * 1024)
        throw new Error('Проверьте размер файлов.');
      const data: { session: string; turns: string | null; sample?: unknown } = {
        session: await session.text(),
        turns: form.elements.turns.value.trim() || null,
      };
      if (sample) {
        try {
          data.sample = JSON.parse(await sample.text());
        } catch {
          throw new Error('Проверьте JSON контрольной выборки.');
        }
        if (!data.sample || typeof data.sample !== 'object' || Array.isArray(data.sample))
          throw new Error('Нужен пакет GitLab или S3.');
      }
      const preview = await request<Review>('learning/preview', data);
      if (!modal.open) return;
      openDialog(
        'Проверка правил',
        learningReview(preview),
        preview.changed ? 'Применить к новым запускам' : null,
        async () => ({
          result: await request('learning/apply', { ...data, approval: preview.approval }),
          section: 'versions',
          message: 'Версия проверена и активирована',
        }),
      );
      return { stayOpen: true };
    },
  );
}

function versions() {
  return `<section class="card">
    <div class="cardhead row"><h2 class="fill">Версии агента</h2>
      ${button('train', icon('doc') + 'Обучить из сессии CLI')}${button('edit', icon('edit') + 'Изменить правила', 'primary')}</div>
    ${state.releases
      .map(
        (v) => `<article class="item">
      <div class="row">${rev(v.version)}<strong>${esc(v.reason)}</strong><span class="fill"></span><span class="muted">${when(v.created_at)}</span>
        ${v.version === state.active ? '<span class="badge done"><i></i>Активна</span>' : button('activate', v.version < state.active ? 'Откатить к этой версии' : 'Активировать', '', v.version)}</div>
      <p>${esc(v.description)}</p>
      ${v.learning ? learningInfo(v.learning) : ''}
      <p>Контрольная выборка · ${num(v.checks.control.merged_count)} MR · ${num(v.checks.control.avg_hours)} ч в среднем · пропусков ${num(v.checks.control.missing_duration_count)}.</p>
      <small>${v.checks.sources_equal ? 'GitLab и S3 совпали.' : 'Источники расходятся.'} ${v.checks.empty ? 'Пустая неделя проверена.' : ''}</small>
    </article>`,
      )
      .join('')}
  </section><p>Смена активной версии применяется к новым запускам. Предыдущие отчёты сохраняют свои правила и результаты.</p>`;
}

interface Outcome {
  stayOpen?: boolean;
  result?: { id?: string };
  section?: string;
  message?: string;
}
type DialogForm = HTMLFormElement & { elements: Record<string, HTMLInputElement> };
function openDialog(
  title: string,
  body: string,
  submitLabel?: string | null,
  onSubmit?: (form: DialogForm) => Promise<Outcome | void>,
) {
  modal.innerHTML = `<form>
    <div class="cardhead row"><h2 class="fill" id="modal-heading">${title}</h2>
      <button type="button" class="square" data-action="close" aria-label="Закрыть">${icon('x', 20)}</button>
    </div>
    <div class="pad fields">${body}<div role="alert" id="form-error" hidden></div></div>
    ${
      submitLabel
        ? `<div class="actions row"><button type="button" data-action="close">Отмена</button>
      <button type="submit" class="primary">${submitLabel}</button></div>`
        : ''
    }
  </form>`;
  modal.querySelector('form')!.onsubmit = (event) => {
    event.preventDefault();
    if (onSubmit) execute(() => onSubmit(event.target as DialogForm));
  };
  if (!modal.open) modal.showModal();
}

function headerInput(v: Owner) {
  return `<label>Заголовок колонки с календарными часами
    <input required maxlength="64" name="header" value="${esc(v.header)}"></label>`;
}

function newRun() {
  const v = active();
  let eventKey = crypto.randomUUID();
  openDialog(
    'Новый запуск · v' + v.version,
    `
    <label>Данные для отчёта
      <select id="example">
        <option value="gitlab">Пример · GitLab, страницы MR</option>
        <option value="s3">Пример · S3, манифест и JSONL</option>
        <option value="empty">Пример · пустая неделя</option>
        <option value="file">Загрузить свой JSON</option>
      </select>
    </label>
    <label id="file-label" hidden>Файл с выгрузкой<input type="file" id="upload" accept=".json,application/json"></label>
    <small>Примеры работают локально. Скачать образец <a class="link" href="/api/examples/gitlab" download="gitlab.json">GitLab</a> или <a class="link" href="/api/examples/s3" download="s3.json">S3</a>.</small>
    ${headerInput(v)}
    <small>Для проверки решения владельца укажите «${v.header === 'Прошло, ч' ? 'Длительность, ч' : 'Прошло, ч'}».</small>
    <label>При изменении заголовка
      <select id="mode">
        <option value="ask">С эскалацией · спросить владельца</option>
        <option value="auto">Автономно · остановить запуск</option>
      </select>
    </label>`,
    'Запустить',
    async (form) => {
      if (v.version !== state.active) throw new Error('Сменилась версия агента. Откройте форму заново.');
      const body: Record<string, unknown> = {
        base: v.version,
        mode: $('mode').value,
        header: form.elements.header.value.trim(),
      };
      if ($('example').value === 'file') {
        const file = $('upload').files?.[0];
        if (!file || file.size > 12 * 1024 * 1024) throw new Error('Выберите JSON размером до 12 МиБ.');
        try {
          body.payload = JSON.parse(await file.text());
        } catch {
          throw new Error('Проверьте синтаксис JSON.');
        }
      } else body.example = $('example').value;
      return { result: await request('runs', body, eventKey), section: 'design' };
    },
  );
  modal.querySelector('form')!.oninput = () => {
    eventKey = crypto.randomUUID();
  };
  $('example').onchange = (e) => {
    $('file-label').hidden = (e.target as HTMLSelectElement).value !== 'file';
    $('upload').required = !$('file-label').hidden;
  };
}

function edit() {
  const v = active();
  openDialog(
    'Новая версия агента',
    `
    <p>Текущая версия v${v.version}. ${rules(v)}.</p>
    ${headerInput(v)}
    <label class="row"><input type="checkbox" name="bots" ${v.exclude_bots ? 'checked' : ''}>Исключать MR ботов</label>
    <p>После проверки новая версия станет активной. Старые отчёты сохранятся.</p>`,
    'Проверить и выпустить',
    async (form) => ({
      result: await request('releases', {
        base: v.version,
        exclude_bots: form.elements.bots.checked,
        header: form.elements.header.value.trim(),
      }),
      section: 'versions',
      message: 'Правила проверены и опубликованы',
    }),
  );
}

function confirmAction(action: string, id: string) {
  const run = state.runs.find((r) => r.id === id);
  const base = state.active;
  const target = state.releases.find((v) => String(v.version) === id);
  const copy: Record<string, (string | undefined)[]> = {
    activate: [
      `Активировать v${id}?`,
      target && rules(target) + '. Меняются только будущие запуски.',
      'Активировать',
    ],
    replay: [
      'Повторить запуск?',
      'Будет создан новый запуск с теми же данными, заголовком и версией. Разовые разрешения не переносятся.',
      'Повторить',
    ],
    always: [
      'Сохранить новый заголовок?',
      `Запуск продолжится с колонкой «${esc(run?.header)}». После проверки новая версия с этим заголовком станет активной.`,
      'Принять и продолжить',
    ],
    stop: [
      'Остановить запуск?',
      'Отчёт не будет создан. Вход и история останутся доступны.',
      'Остановить',
    ],
  };
  const submit = async () => {
    if (action === 'activate')
      return {
        result: await request(`releases/${id}/activate`, { base }),
        section: 'versions',
        message: 'Активирована версия v' + id,
      };
    const endpoint = ['replay', 'retry'].includes(action) ? action : 'decision';
    const result = await request(`runs/${id}/${endpoint}`, endpoint === 'decision' ? { action } : {});
    return { result: { id: result.id || id }, section: action === 'retry' ? 'files' : 'design' };
  };
  if (copy[action]) {
    const [title, body, label] = copy[action];
    openDialog(title!, `<p>${body}</p>`, label, submit);
  } else execute(submit);
}

async function execute(work: () => Promise<Outcome | void>) {
  if (writing) return;
  writing = true;
  const submit = modal.querySelector<HTMLButtonElement>('button[type=submit]');
  if (submit) submit.disabled = true;
  try {
    const outcome = await work();
    if (!outcome || outcome.stayOpen) return;
    const { result, section, message } = outcome;
    if (modal.open) modal.close();
    if (result?.id) current = result.id;
    if (section) location.hash = section;
    await refresh(true);
    if (message) notice(message);
    window.scrollTo(0, 0);
  } catch (e) {
    if (modal.open) {
      $('form-error').textContent = e instanceof Error ? e.message : 'Ошибка запроса';
      $('form-error').hidden = false;
    } else notice(e instanceof Error ? e.message : 'Ошибка запроса');
  } finally {
    writing = false;
    if (submit) submit.disabled = false;
  }
}

// Drop form closures (and the in-memory session) when review ends.
modal.onclose = () => {
  if (!modal.open) modal.replaceChildren();
};

document.addEventListener('change', (event) => {
  if (event.target instanceof HTMLSelectElement && event.target.id === 'pick') {
    current = event.target.value;
    render();
  }
});
document.addEventListener('click', (event) => {
  if (!(event.target instanceof Element)) return;
  const el = event.target.closest<HTMLButtonElement>('[data-action]');
  if (!el || el.disabled || writing) return;
  const { action = '', id = '' } = el.dataset;
  switch (action) {
    case 'refresh':
      refresh(true);
      break;
    case 'new':
      newRun();
      break;
    case 'edit':
      edit();
      break;
    case 'train':
      train();
      break;
    case 'close':
      modal.close();
      break;
    case 'show':
      go(id, 'runs');
      break;
    case 'step': {
      const r = selected()!,
        [, title, , detail] = steps(r)[id];
      const s = stepStatus(r, id);
      const outgoing = graphLinks(r)
        .filter(([a]) => a === id)
        .map(([, b]) => b);
      openDialog(
        id + ' · ' + title,
        `
        <div class="row">${rev(r.version)}${s === 'skip' ? 'Не выполнялся' : status(s)} ${key(r)}</div>
        <p>${esc(detail)}</p>
        ${outgoing.length ? `<h3>Возможные переходы</h3><div class="row">${outgoing.map((b) => button('step', esc(b) + ' · ' + esc(steps(r)[b][1]), '', b)).join('')}</div>` : ''}
        <h3>События шага</h3>${timeline(r, id)}`,
      );
      break;
    }
    default:
      confirmAction(action, id);
  }
});
window.addEventListener('hashchange', render);
refresh();
