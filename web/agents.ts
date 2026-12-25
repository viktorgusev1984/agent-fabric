import type { AgentSummary, Agent, DraftSource, Preview, Provider, Trial } from './types';
const el = (id: string) => document.getElementById(id) as HTMLInputElement;
const pretty = (data: unknown) => JSON.stringify(data, null, 2);
const destination = (p: Provider) => (p.client ? p.client + " · " : "") + p.model + ' · ' + p.base;
let source: DraftSource | null,
  current: Agent | null,
  approval: string | null | undefined,
  busy = false;

async function api<T>(path = '', data?: unknown): Promise<T> {
  const res = await fetch(
    '/api/agents' + path,
    data === undefined
      ? {}
      : {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify(data),
        },
  );
  const result = await res.json();
  if (!res.ok) throw new Error(result.detail || 'Ошибка запроса');
  return result;
}

function notify(text: string, error = false) {
  el('status').className = error ? 'danger' : '';
  el('status').textContent = text;
}

async function action(work: () => Promise<string | void>) {
  if (busy) return;
  busy = true;
  document.querySelector<HTMLElement>('.studio')!.inert = true;
  notify('Выполняется запрос…');
  try {
    notify((await work()) || '');
  } catch (e) {
    notify(e instanceof Error ? e.message : 'Ошибка запроса', true);
  } finally {
    busy = false;
    document.querySelector<HTMLElement>('.studio')!.inert = false;
  }
}

async function read(id: string) {
  const file = el(id).files?.[0];
  if (!file || file.size > 12 * 1024 * 1024) throw new Error('Выберите файл до 12 МиБ');
  return new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
}

function forgetPreview() {
  source = null;
  el('review').hidden = true;
  el('selection').textContent = el('messages').textContent = '';
  el('response').value = '';
}

function clearResult() {
  approval = null;
  el('publish').hidden = el('result').hidden = true;
  el('output').textContent = '';
  el('allow').checked = false;
}

async function list() {
  const versions = await api<AgentSummary[]>();
  el('versions').replaceChildren();
  if (!versions.length) el('versions').textContent = 'Здесь появится первый проверенный план.';
  for (const v of versions) {
    const button = document.createElement('button');
    const state = v.active ? 'Активна · v' + v.revision : 'Неактивна';
    button.textContent = v.title + '\n' + v.name + ' · ' + v.id.slice(0, 8) + '\n' + state;
    button.setAttribute('aria-current', String(v.id === current?.id));
    button.onclick = () => action(async () => openPlan(await api('/' + v.id)));
    el('versions').append(button);
  }
}

function sample() {
  clearResult();
  el('inputs').value = pretty(current!.plan.example);
}

async function openPlan(doc: Agent) {
  forgetPreview();
  el('session').value = '';
  el('create').hidden = true;
  el('editor').hidden = false;
  current = doc;
  sample();
  const { plan, active, runtime } = doc;
  el('title').textContent = plan.name + ' · ' + doc.name;
  el('description').textContent = plan.purpose;
  el('steps').replaceChildren();
  for (const s of plan.steps) {
    const item = document.createElement('li');
    const options = [s.field, s.compare, JSON.stringify(s.value), s.template, s.instruction].filter(
      Boolean,
    );
    item.textContent =
      s.op +
      '(' +
      s.sources.join(', ') +
      ') → ' +
      s.id +
      ' · реплики ' +
      s.evidence.join(', ') +
      (options.length ? ' · ' + options.join(' ') : '');
    el('steps').append(item);
  }
  el('plan').textContent = pretty({ id: doc.id, generator: doc.generator, source: doc.source, plan });
  el('permission').hidden = !runtime;
  el('target').textContent = runtime
    ? 'Разрешаю передачу данных шагов llm в ' + destination(runtime)
    : '';
  el('run').textContent = active ? 'Запустить v' + doc.revision : 'Пробный запуск';
  await list();
  if (!active && doc.revision !== doc.base)
    return 'Версия устарела. Для активации подготовьте новый план.';
  if (!active && doc.trials[0]?.status === 'failed')
    return 'Последняя проба завершилась ошибкой. Для активации повторите пробный запуск.';
  if (!active && doc.trials[0]?.status === 'pending')
    return 'Последняя проба не завершена. Дождитесь результата или запустите новую пробу.';
  if (doc.attempts && doc.attempts > 1)
    return 'Модель исправила план. Попыток генерации — ' + doc.attempts + '. Проверьте результат.';
}

el('new').onclick = () =>
  action(async () => {
    forgetPreview();
    clearResult();
    current = null;
    el('inputs').value = el('turns').value = el('name').value = el('session').value = '';
    el('replies').checked = false;
    el('editor').hidden = true;
    el('create').hidden = false;
    await list();
  });
for (const id of ['name', 'turns', 'session', 'replies', 'client']) el(id).oninput = forgetPreview;

el('preview').onclick = () =>
  action(async () => {
    forgetPreview();
    const request = {
      ...(el("client").value ? { client: el("client").value } : {}),
      name: el('name').value.trim(),
      session: await read('session'),
      turns: el('turns').value.trim() || null,
      replies: el('replies').checked,
    };
    const { fingerprint, provider, generation, messages, source: meta } = await api<Preview>('/preview', request);
    source = { ...request, fingerprint };
    el('context').textContent =
      'Выбраны реплики ' +
      meta.turns.join(', ') +
      (meta.skipped.length ? '. Пропущены как разовые ' + meta.skipped.join(', ') : '');
    el('selection').textContent = pretty(JSON.parse(messages[1].content));
    el('messages').textContent = pretty(messages);
    el('provider').textContent = provider && generation
      ? destination(provider) + (generation.max_attempts > 1
        ? `. До ${generation.max_attempts} запросов. При исправлении модель повторно получит фрагмент, ошибку и, если возможно, предыдущий план.`
        : '. Один запрос без автоматических исправлений.')
      : 'Провайдер LLM не настроен.';
    el('send').hidden = !provider;
    el('review').hidden = false;
  });

el('send').onclick = () => action(async () => openPlan(await api('/draft', { ...source, send: true })));
el('import').onclick = () =>
  action(async () => openPlan(await api('/draft', { ...source, response: await read('response') })));
el('reset').onclick = sample;
el('inputs').oninput = clearResult;
el('run').onclick = () =>
  action(async () => {
    const send = el('allow').checked;
    clearResult();
    const args = { inputs: JSON.parse(el('inputs').value), send };
    if (!args.inputs || Array.isArray(args.inputs) || typeof args.inputs !== 'object') {
      throw new Error('Укажите входные данные в формате объекта JSON');
    }
    if (!current) return;
    const { id, name, active } = current;
    const r = active
      ? await api<Trial>('/invoke', { ...args, name, expected: id })
      : await api<Trial>('/' + id + '/trial', args);
    el('result').hidden = false;
    el('timing').textContent = 'Результат · ' + r.elapsed_ms + ' мс';
    el('output').textContent = pretty(r.result);
    approval = r.approval;
    el('publish').hidden = active || current.revision !== current.base || !approval;
    if (!active && !approval)
      return 'Уже начата более новая проба. Этот результат нельзя использовать для активации.';
  });
el('publish').onclick = () =>
  action(async () => {
    if (!current || !approval) return;
    const { id, name } = current;
    const result = await api<{ revision: number }>('/' + id + '/publish', { approval }).catch(error => {
      approval = null;
      el('publish').hidden = true;
      throw error;
    });
    await openPlan(await api('/' + id));
    return 'Агент ' + name + ' активирован · v' + result.revision;
  });
action(async () => {
  await list();
  const profiles = await api<{ default: string; clients: Provider[] }>('/clients');
  for (const profile of profiles.clients) {
    const option = document.createElement('option');
    option.value = profile.client!;
    option.textContent = option.value + ' · ' + profile.model;
    el('client').append(option);
  }
  if (!profiles.clients.length) {
    const option = document.createElement('option');
    option.textContent = 'Импорт плана из файла';
    option.value = '';
    el('client').append(option);
  } else {
    el('client').value = profiles.default;
  }
});
