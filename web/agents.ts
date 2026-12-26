import type { AgentSummary, Agent, DraftSource, Preview, Provider, Trial, CheckReport, Assessment } from './types';
import {graph, interactions, type TeamEvent} from './graph.js';
const el = (id: string) => document.getElementById(id) as HTMLInputElement;
const pretty = (data: unknown) => JSON.stringify(data, null, 2);
const destination = (p: Provider) => (p.client ? p.client + " · " : "") + p.model + ' · ' + p.base;
let source: DraftSource | null,
  current: Agent | null,
  approval: string | null | undefined,
  rollback = false,
  busy = false;

type Progress = {kind:string;detail:string;at:string};
const eventLabels:Record<string,string> = {
  decision:'Решение CLI',read_tool:'Чтение MCP',audit:'Сверка плана с диалогом', semantic:'Смысловая проверка',
  start:'Запуск',generate:'Попытка генерации',invalid:'План отклонён',repair:'Исправление',case:'Проверка',
  step:'Шаг',failed:'Ошибка шага',mismatch:'Расхождение',goal:'Цель',error:'Ошибка',done:'Запрос завершён',model:'Профиль'
};
function monitor(){
  const id=crypto.randomUUID();
  const panel=el('activity') as unknown as HTMLDetailsElement;
  panel.hidden=false;
  el('activityTitle').textContent='Ход выполнения…';
  el('events').replaceChildren();
  let stopped=false;
  let timer:number;
  async function refresh(final=false){
    try{
      const events=await api<Progress[]>('/progress/'+id);
      if((stopped && !final)||!events.length)return;
      const lines=events.map(e=>[new Date(e.at).toLocaleTimeString(),eventLabels[e.kind]||e.kind,
        e.kind==='goal'?goalLabels[e.detail]||e.detail:e.detail].join(' · ').replace(/ · $/,''));
      el('activityTitle').textContent=lines.at(-1)+' · Журнал ('+events.length+')';
      el('events').replaceChildren(...events.map((e,i)=>{
        const line=document.createElement('span');
        line.textContent=lines[i];
        if(['error','failed','invalid','mismatch'].includes(e.kind))line.className='danger';
        return line;
      }));
      el('events').scrollTop=el('events').scrollHeight;
      if(!final)notify(lines.at(-1)!);
    }catch{el('activityTitle').textContent='Журнал временно недоступен';}
    finally{if(!stopped)timer=window.setTimeout(refresh,600);}
  }
  timer=window.setTimeout(refresh,300);
  return {id,finish:async()=>{stopped=true;window.clearTimeout(timer);await refresh(true);}};
}

async function api<T>(path = '', data?: unknown, eventKey?: string): Promise<T> {
  const watch = typeof window!=='undefined' && data!==undefined && /\/(draft|invoke|trial|verify|goals|recover|benchmark)$/.test(path) ? monitor() : null;
  try {
  const res = await fetch(
    '/api/agents' + path,
    data === undefined
      ? {}
      : {
          method: 'POST',
          headers: { 'Content-Type': 'application/json', ...(watch ? {'X-Fabric-Watch': watch.id} : {}), ...(eventKey ? {'Idempotency-Key': eventKey} : {}) },
          body: typeof data === 'string' ? data : JSON.stringify(data),
        },
  );
  const result = await res.json();
  if (!res.ok) throw new Error(result.detail || 'Ошибка запроса');
  return result;
  } finally {await watch?.finish();}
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

type SessionRow = {id:string;client:string;project:string;modified:string;bytes:number};
let sessions: SessionRow[] = [], selectedSession = '';
function resetSession(){
  selectedSession = '';
  el('chosen').hidden = true;
  el('chosenTitle').textContent = '';
  el('turnList').replaceChildren();
  el('teamGraph').replaceChildren();
  forgetPreview();
}
function renderHistory(page=0){
  const start=page*100;
  const query = el('searchHistory').value.trim().toLowerCase();
  const matches = sessions.filter(row => [row.client,row.modified,row.project].join(' ').toLowerCase().includes(query));
  el('historyCount').textContent = sessions.length
    ? 'Показано ' + (matches.length ? (start+1)+'–'+Math.min(start+100,matches.length) : '0') + ' из ' + matches.length + '. Для поиска по дате используйте ГГГГ-ММ-ДД (UTC).'
    : 'История пуста. Укажите профили в FABRIC_HISTORY через запятую перед запуском сервера или выберите файл ниже.';
  el('sessions').replaceChildren();
  el('previousSessions').disabled=page===0;
  el('nextSessions').disabled=start+100>=matches.length;
  el('previousSessions').onclick=()=>renderHistory(page-1);
  el('nextSessions').onclick=()=>renderHistory(page+1);
  el('sessions').scrollTop=0;
  for(const row of matches.slice(start,start+100)){
    const title = [new Date(row.modified).toLocaleString(),row.client,row.project, Math.ceil(row.bytes/1024)+' КиБ'].join(' · ');
    goalButton(el('sessions'),title,async()=>{
      resetSession();
      el('session').value = el('turns').value = '';
      const info = await api<{count:number;team:TeamEvent[];turns:{turn:number;label:string}[]}>('/history/'+row.id);
      selectedSession = row.id;
      interactions(el('teamGraph'),info.team);
      el('chosen').hidden = false;
      el('chosenTitle').textContent = title;
      el('turnList').textContent = 'Реплик — '+info.count+'. Нажмите для выбора одной или задайте диапазон выше. Показаны первые '+info.turns.length+'.';
      for(const item of info.turns) goalButton(el('turnList'),item.turn+' · '+item.label,async()=>{
        el('turns').value = item.turn+':'+item.turn;
        forgetPreview();
        return 'Выбрана реплика '+item.turn;
      });
    });
  }
}
el('removeSession').onclick = () => {resetSession();el('turns').value='';};
el('searchHistory').oninput = ()=>renderHistory();
el('loadHistory').onclick = () => action(async()=>{
  sessions = await api<SessionRow[]>('/history');
  renderHistory();
});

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

function clearChecks() {
  approval = null;
  el('publish').hidden = el('manual').hidden = true;
  el('reviewed').checked = false;
  el('comparisons').replaceChildren();
}

function resetVerification() {
  clearChecks();
  el('verifyAllow').checked = el('repairAllow').checked = false;
}

function closeCase() {
  el('caseEditor').hidden = true;
  el('makeCase').hidden = false;
  el('caseInputs').replaceChildren();
  el('caseExpected').replaceChildren();
  el('caseAll').value = el('caseAny').value = '';
  el('useCase').onclick = null;
}

function clearResult() {
  closeCase();
  resetVerification();
  el('publish').hidden = el('result').hidden = true;
  el('output').textContent = el('actions').textContent = '';
  el('assessment').replaceChildren();
  el('allow').checked = false;
}

async function list() {
  const versions = await api<AgentSummary[]>();
  el('versions').replaceChildren();
  const active = versions.filter(v => v.active).length;
  el('versionsCount').textContent = 'Активных ' + active + ' из ' + versions.length;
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

// Bind edits to the exact example structure. Advanced JSON edits switch to raw mode.
function inputForm(example:object,root:HTMLElement=el('inputForm'),update=(data:object)=>{el('inputs').value=pretty(data);clearResult();}){
  root.replaceChildren();
  const data=JSON.parse(JSON.stringify(example));
  const changed=()=>update(data);
  let count=0;
  let incomplete=false;
  function fields(parent:HTMLElement,value:Record<string,unknown>,depth:number){
    for(const [key,item] of Object.entries(value)){
      if(++count>100 || depth>5){incomplete=true;return;}
      if(item===null || (typeof item==='object' && !Array.isArray(item) && !Object.keys(item).length))incomplete=true;
      const title=Array.isArray(value)?'Строка '+(Number(key)+1):key;
      if(item!==null && typeof item==='object'){
        const block=document.createElement('fieldset');
        const legend=document.createElement('legend');
        legend.textContent=title;
        block.append(legend);
        fields(block,item as Record<string,unknown>,depth+1);
        if(Array.isArray(item) && !item.length){
          for(const [label,initial] of [['текст',''],['число',0]]){
            const button=document.createElement('button');
            button.textContent='Добавить '+label;
            button.onclick=()=>{item.push(initial);changed();inputForm(data,root,update);};
            block.append(button);
          }
        }else if(Array.isArray(item)){
          const button=document.createElement('button');
          button.textContent='Добавить строку';
          button.onclick=()=>{item.push(JSON.parse(JSON.stringify(item[item.length-1])));changed();inputForm(data,root,update);};
          block.append(button);
        }
        parent.append(block);
      }else if(item!==null){
        const label=document.createElement('label');
        label.textContent=title;
        const field=typeof item==='string'?document.createElement('textarea'):document.createElement('input');
        if(field.tagName==='INPUT'){
          const control=field as HTMLInputElement;
          control.type=typeof item==='boolean'?'checkbox':'number';
          control.checked=item===true;
        }
        field.value=String(item);
        field.oninput=()=>{
          value[key]=typeof item==='number'?(field as HTMLInputElement).valueAsNumber:
            typeof item==='boolean'?(field as HTMLInputElement).checked:field.value;
          changed();
        };
        label.append(field);
        parent.append(label);
      }
      if(Array.isArray(value)){
        const remove=document.createElement('button');
        remove.textContent='Удалить строку '+(Number(key)+1);
        remove.onclick=()=>{value.splice(Number(key),1);changed();inputForm(data,root,update);};
        parent.append(remove);
      }
    }
  }
  fields(root,data,0);
  if(incomplete)root.textContent='Для пустых структур и больших примеров используйте редактор JSON.';
}

function sample() {
  clearResult();
  el('inputs').value = pretty(current!.plan.example);
  inputForm(current!.plan.example);
}

const questions = ['Что должен делать агент при каждом запуске?', 'Какие данные вы передадите на вход?', 'Как должен выглядеть результат?', 'Какие ещё правила нужно учесть?'];
let answers: string[] = [];
function resetDialog(){
  answers = [];
  el('conversation').replaceChildren();
  el('question').textContent = questions[0];
  el('answer').value = '';
  forgetPreview();
}
function addAnswer(){
  const answer = el('answer').value.trim();
  if(!answer) throw Error('Введите ответ');
  const prompt = el('question').textContent || questions[0];
  const row = document.createElement('p');
  row.textContent = prompt + ' — ' + answer;
  el('conversation').append(row);
  answers.push(questions.includes(prompt) ? prompt + '\n' + answer : answer);
  el('answer').value = '';
  el('question').textContent = questions[Math.min(answers.length,questions.length-1)];
  forgetPreview();
}
el('restart').onclick = resetDialog;
el('say').onclick = () => action(async()=>addAnswer());
el('answer').oninput = forgetPreview;

function semanticOptions() {
  return el('semantic').checked ? {semantic: true, requirements: el('requirements').value.trim()} : {};
}

function projectSummary(cap: NonNullable<Agent['autonomous']>) {
  if (!cap.native) return '';
  const sources = Object.entries(cap.mcp_sources ?? {}).map(([server, source]) =>
    server + ' — ' + (source === 'account' ? 'учётная запись CLI' : 'проект профиля'));
  return [
    cap.prepared && 'Автоматическая подготовка проекта версии',
    cap.mcp.length && 'MCP · ' + cap.mcp.join(', '),
    sources.length && 'Подключения MCP · ' + sources.join(', '),
    cap.skills.length && 'Навыки · ' + cap.skills.join(', '),
    cap.team && 'Проверка Teams с передачей данных · ' + cap.roles.join(', '),
    'До ' + cap.rounds + ' ходов и ' + cap.max_tool_calls + ' вызовов инструментов за ' + cap.seconds + ' с',
  ].filter(Boolean).join('. ');
}

function updatePermissions() {
  const runtime = current?.runtime;
  const enabled = el('semantic').checked;
  el('semanticContext').hidden = !enabled;
  el('allow').checked = false;
  resetVerification();
  el('assessment').replaceChildren();
  const tools = current?.tools;
  if (tools) {
    const consent = 'Разрешаю передачу параметров и вызовы MCP для чтения · ' + Object.keys(tools).join(', ');
    el('target').textContent = consent;
    el('verifyTarget').textContent = consent + ' для каждого примера';
  }
  if (!runtime) return;
  const extra = enabled ? ', а для смысловой проверки — всех входных полей, требований и результата' : '';
  if (current?.autonomous) {
    const cap=current.autonomous;
    const grant = cap.native
      ? 'Разрешаю запуск доверенного проекта CLI и передачу входов и наблюдений' + extra + ' в ' + destination(runtime) + '. ' + projectSummary(cap)
      : (tools ? el('target').textContent + '. Разрешаю передачу входов и результатов MCP' : 'Разрешаю передачу входов') +
      extra + ' в ' + destination(runtime) + ' · до '+cap.rounds+' решений за '+cap.seconds+' с';
    el('target').textContent = grant;
    el('verifyTarget').textContent = grant + ' на каждый пример';
    return;
  }
  el('target').textContent = 'Разрешаю передачу данных шагов llm' + extra + ' в ' + destination(runtime);
  el('verifyTarget').textContent = 'Разрешаю передачу контрольных входов шагов llm' + extra + ' в ' + destination(runtime);
}
el('semantic').onchange = el('requirements').oninput = updatePermissions;

const verdicts = {
  supported: 'Модель не нашла неподтверждённых утверждений.',
  unsupported: 'Обнаружены утверждения без основания во входных данных или требованиях.',
  uncertain: 'Модель не смогла однозначно подтвердить утверждения.',
  invalid: 'Не удалось подтвердить формат оценки или цитаты. Повторите проверку.',
  unavailable: 'Нет надёжной оценки. Проверьте подключение и повторите проверку.',
};

function showAssessment(parent: HTMLElement, review: Assessment) {
  const block = document.createElement('div');
  block.className = review.verdict === 'supported' ? 'assessment' : 'assessment danger';
  const title = document.createElement('strong');
  title.textContent = 'Смысловая проверка · ' + verdicts[review.verdict];
  block.append(title);
  for (const finding of review.findings) {
    const quote = document.createElement('blockquote');
    quote.textContent = '«' + finding.quote + '»';
    const reason = document.createElement('p');
    reason.textContent = finding.reason;
    block.append(quote, reason);
  }
  if (review.omitted) {
    const note = document.createElement('p');
    note.textContent = 'Пропущено замечаний без точной цитаты — ' + review.omitted + '.';
    block.append(note);
  }
  parent.append(block);
}

async function openPlan(doc: Agent, keepReview = false) {
  resetDialog();
  resetSession();
  el('session').value = '';
  el('create').hidden = true;
  el('editor').hidden = false;
  current = doc;
  sample();
  const { plan, active, runtime } = doc;
  el('title').textContent = plan.name + ' · ' + doc.name;
  el('description').textContent = plan.purpose;
  el('makeFactory').hidden = !active;
  el('makeFactory').setAttribute('href', '/factories?agent=' + doc.id);
  el('grounding').hidden = !doc.grounding;
  el('grounding').textContent = doc.grounding ? 'Сверено с диалогом · '+doc.grounding.reviewer.model+' · '+
    Object.entries(doc.grounding.targets).map(([id,n])=>id+' → реплика '+n).join(' · ') : '';
  el('nodeInfo').textContent = 'Выберите узел, чтобы увидеть его зависимости.';
  graph(el('planGraph'),plan.steps,node=>{
    const consumers=plan.steps.filter(s=>s.sources.includes(node.id)).map(s=>s.id);
    el('nodeInfo').textContent=[node.sources.join(' + ')||'Вход',node.id,consumers.join(', ')||'Результат'].join(' → ');
  });
  el('steps').replaceChildren();
  for (const s of plan.steps) {
    const item = document.createElement('li');
    const options = [s.tool, s.field, s.compare, JSON.stringify(s.value), s.template, s.instruction].filter(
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
  el('plan').textContent = pretty({ id: doc.id, generator: doc.generator, source: doc.source, tools: doc.tools, autonomous: doc.autonomous, plan });
  const prepared = doc.autonomous?.native && doc.autonomous.prepared;
  el('prepared').hidden = !prepared;
  el('prepared').textContent = prepared
    ? 'Проект создан в FABRIC_HOME/projects/' + doc.id + ' · settings.json, SKILL.md' + (doc.autonomous?.native && doc.autonomous.team ? ', роль проверяющего' : '')
    : '';
  el('permission').hidden = !runtime && !doc.tools;
  el('semanticOptions').hidden = !runtime;
  if (!keepReview || !runtime) {
    el('semantic').checked = false;
    el('requirements').value = '';
  }
  updatePermissions();
  el('run').textContent = active ? 'Запустить v' + doc.revision : 'Пробный запуск';
  rollback = !active && doc.history.some(row => row.id === doc.id);
  el('verification').hidden = active || (!rollback && doc.revision !== doc.base);
  el('benchmark').hidden = !runtime || !!doc.autonomous;
  el('copySuite').hidden = el('verification').hidden;
  el('benchFile').value = el('benchCases').textContent = '';
  resetBenchmark();
  el('verifyTitle').textContent = rollback ? 'Проверка перед откатом' : 'Проверка перед активацией';
  el('verifyHelp').textContent = rollback
    ? 'Загрузите контрольный набор текущего выпуска. После проверки можно вернуть этот план для будущих запусков.'
    : 'Укажите от 1 до 10 новых примеров. Каждый обязателен. Эталоны проверяются локально.';
  el('publish').textContent = rollback ? 'Подтвердить откат с v' + doc.revision : 'Подтвердить результат и активировать версию';
  el('suiteFile').value = el('suite').value = '';
  el('verifyPermission').hidden = !runtime && !doc.tools;
  el('repairs').value = '0';
  el('repairAllow').checked = false;
  el('repairConsent').hidden = true;
  el('budget').hidden = rollback || !!doc.grounding || doc.generator === 'harness';
  if (doc.generator !== 'harness')
    el('repairLabel').textContent = 'Разрешаю отправить план и типы ошибок в ' + destination(doc.generator) +
      ' и повторить все проверки на исправленном плане.';
  el('history').replaceChildren();
  if (doc.history.length) {
    const title = document.createElement('h3');
    title.textContent = 'История активаций';
    el('history').append(title);
    for (const row of doc.history) {
      const item = document.createElement('button');
      item.textContent = 'v' + row.revision + (row.rollback ? ' · Откат' : '') + ' · ' + row.id.slice(0, 8)
        + (row.created && row.suite ? ' · ' + row.created.slice(0, 10) + ' · Набор ' + row.suite.slice(0, 8)
          : ' · До обновления');
      item.onclick = () => action(async () => openPlan(await api('/' + row.id)));
      el('history').append(item);
    }
  }
  await list();
  if (!active && !rollback && doc.revision !== doc.base)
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
    resetDialog();
    resetSession();
    clearResult();
    current = null;
    el('inputs').value = el('turns').value = el('name').value = el('session').value = '';
    el('native').checked = false;
    updateMode();
    el('replies').checked = el('mcp').checked = el('autonomous').checked = el('audit').checked = false;
    el('editor').hidden = true;
    el('create').hidden = false;
    await list();
  });
for (const id of ['name', 'turns', 'session', 'replies', 'client', 'audit', 'mcp', 'autonomous', 'native', 'useTemplate', 'team']) el(id).oninput = forgetPreview;

const nativeClients = new Set<string>();
function updateMode() {
  const selected = el('client').value;
  const available = discussProfiles.get(selected)?.kind === 'qwen-code';
  el('native').disabled = !available;
  el('nativeHint').hidden = available;
  if (!available) el('native').checked = false;
  const native = el('native').checked;
  el('manualOption').hidden = !native || !nativeClients.has(selected);
  if (el('manualOption').hidden) el('useTemplate').checked = false;
  el('prepareHint').hidden = !native || el('useTemplate').checked;
  el('teamOption').hidden = !native || !discussProfiles.get(selected)?.teams;
  if (el('teamOption').hidden) el('team').checked = false;
  for (const id of ['mcp', 'autonomous']) {
    if (native) el(id).checked = false;
    el(id).disabled = native;
  }
}
el('useTemplate').onchange = el('native').onchange = updateMode;
el('client').onchange = () => { el('useTemplate').checked = false; updateMode(); };

el('session').oninput = () => {
  if(selectedSession) el('turns').value = '';
  resetSession();
};
el('preview').onclick = () =>
  action(async () => {
    forgetPreview();
    if(el('answer').value.trim()) addAnswer();
    const standalone = !selectedSession && !el('session').files?.length;
    if(standalone && !answers.length) throw Error('Опишите задачу, выберите сессию из истории или загрузите файл');
    if(!el('name').value.trim()) el('name').value = 'agent-'+Date.now();
    const input = standalone ? {
      session:JSON.stringify({sessionId:'dialog',messages:answers.map(content=>({type:'user',message:{content}}))})
    } : {
      ...(selectedSession ? {history:selectedSession,session:''} : {session:await read('session')}),
      ...(answers.length ? {guidance:answers.join('\n')} : {})
    };
    const request = {
      ...(el("client").value ? { client: el("client").value } : {}),
      name: el('name').value.trim(),
      ...input,
      turns: standalone ? null : el('turns').value.trim() || null,
      replies: el('replies').checked,
      mcp: el('mcp').checked,
      native: el('native').checked,
      prepare: el('native').checked && !el('useTemplate').checked,
      team: el('team').checked,
      autonomous: el('autonomous').checked,
      audit: el('native').checked || el('audit').checked || el('mcp').checked || el('autonomous').checked,
    };
    const { fingerprint, provider, generation, messages, tools, autonomous, excluded, source: meta } = await api<Preview>('/preview', request);
    source = { ...request, fingerprint };
    el('context').textContent =
      'Выбраны реплики ' +
      meta.turns.join(', ') +
      (meta.skipped.length ? '. Пропущены как разовые ' + meta.skipped.join(', ') : '') +
      (excluded?.filtered ? '. Исключено при отборе ветки и сообщений владельца — ' + excluded.filtered : '') +
      (excluded?.outside_range ? '. Вне диапазона — ' + excluded.outside_range : '');
    el('selection').textContent = pretty(JSON.parse(messages[1].content));
    el('messages').textContent = pretty(messages);
    el('provider').textContent = provider && generation
      ? destination(provider) + (generation.max_attempts > 1
        ? `. До ${generation.max_attempts} запросов. При исправлении модель повторно получит фрагмент, ошибку и, если возможно, предыдущий план.`
        : '. Один запрос без автоматических исправлений.')
      : 'Провайдер LLM не настроен.';
    if (autonomous?.native) el('provider').textContent += ' При запуске CLI получит новые входы. ' + projectSummary(autonomous) + '.';
    if (request.autonomous) el('provider').textContent += ' При запуске CLI получит новые входы и результаты разрешённых чтений.';
    if (tools) el('provider').textContent += ' Разрешённые MCP · ' + Object.entries(tools).map(([name,spec])=>name+'('+Object.keys(spec.params).join(', ')+')').join(' · ')+'. Вызовов при создании не будет.';
    if (request.audit) el('provider').textContent += ' Ещё один запрос для сверки цели, входов и шагов. Неподтверждённый план не сохранится.';
    el('send').hidden = !provider;
    el('review').hidden = false;
  });

el('send').onclick = () => action(async () => {
  try {
    return await openPlan(await api('/draft', { ...source, send: true }));
  } catch(error) {
    const prefix = 'Вопрос модели перед созданием плана — ';
    if(!(error instanceof Error) || !error.message.startsWith(prefix)) throw error;
    forgetPreview();
    el('question').textContent = error.message.slice(prefix.length);
    el('answer').scrollIntoView({block:'center'});
    return 'Модель попросила уточнение. Дополните диалог и проверьте фрагмент снова.';
  }
});
el('import').onclick = () =>
  action(async () => openPlan(await api('/draft', { ...source, response: await read('response') })));
el('reset').onclick = sample;
el('inputs').oninput = () => {clearResult();el('inputForm').replaceChildren();};
function actions(trace: Trial['actions']) {
  const labels:Record<string,string>={failed:'Вызов не выполнен',finish:'Готово',draft:'Черновик',call:'Чтение'};
  return trace?.map((row,i)=> (i+1)+'. '+(row.tool || labels[row.action] || row.action)).join(' → ') || '';
}
el('run').onclick = () =>
  action(async () => {
    const send = el('allow').checked;
    clearResult();
    const args = { inputs: JSON.parse(el('inputs').value), send, allow_tools:send && !!(current?.tools || current?.autonomous?.native), ...semanticOptions() };
    if (!args.inputs || Array.isArray(args.inputs) || typeof args.inputs !== 'object') {
      throw new Error('Укажите входные данные в формате объекта JSON');
    }
    if (!current) return;
    const { id, name, active } = current;
    const r = active
      ? await api<Trial>('/invoke', { ...args, name, expected: id })
      : await api<Trial>('/' + id + '/trial', args);
    el('result').hidden = false;
    const label = active ? 'Запуск v' + r.revision : 'Пробный запуск';
    el('timing').textContent = label + ' №' + r.run + ' · ' + r.elapsed_ms + ' мс';
    el('actions').textContent = actions(r.actions);
    el('output').textContent = pretty(r.result);
    if (r.semantic) {
      showAssessment(el('assessment'), r.semantic);
      if (r.semantic.verdict !== 'supported') return verdicts[r.semantic.verdict];
    }
    return active ? label + ' №' + r.run + ' завершён.' : 'Пробный запуск завершён. Для выпуска проверьте независимые примеры.';
  });

function phrases(id: string) {
  return el(id).value.split('\n').map(line => line.trim()).filter(Boolean);
}

el('makeCase').onclick = () => action(async () => {
  if (!current || el('result').hidden) throw Error('Сначала выполните пробный запуск для определения структуры результата.');
  resetVerification();
  const example = current.plan.example;
  const trial = JSON.parse(el('inputs').value);
  const output = JSON.parse(el('output').textContent!);
  let inputs: object = trial;
  let expected: object = {результат: output};
  const dirty = () => { el('caseConfirmed').checked = false; };
  inputForm(inputs, el('caseInputs'), data => { inputs = data; dirty(); });
  inputForm(expected, el('caseExpected'), data => { expected = data; dirty(); });
  el('makeCase').hidden = true;
  el('caseEditor').hidden = false;
  el('caseModeLabel').hidden = typeof output !== 'string';
  el('caseMode').value = 'exact';
  el('caseMode').onchange = () => {
    el('caseExpected').hidden = el('caseMode').value === 'text';
    el('casePhrases').hidden = !el('caseExpected').hidden;
    dirty();
  };
  el('caseExpected').hidden = el('caseConfirmed').checked = false;
  el('casePhrases').hidden = true;
  el('caseAll').oninput = el('caseAny').oninput = dirty;
  el('useCase').onclick = () => action(async () => {
    if (!el('caseConfirmed').checked) throw Error('Проверьте эталон для нового входа');
    if (pretty(inputs) === pretty(trial) || pretty(inputs) === pretty(example))
      throw Error('Измените входные данные. Они должны отличаться от примера плана и последней пробы.');
    const text = el('caseMode').value === 'text';
    const all = phrases('caseAll');
    if (text && !all.length) throw Error('Укажите хотя бы одну обязательную фразу.');
    const check = text ? {text: {all, any: phrases('caseAny'), review: true}}
      : {expected: (expected as {результат: unknown}).результат};
    el('suiteFile').value = '';
    el('suite').value = pretty({cases: [{inputs, ...check}]});
    closeCase();
    resetVerification();
    return 'Контрольный пример готов. Нажмите «Проверить все примеры».';
  });
});
el('cancelCase').onclick = () => { closeCase(); resetVerification(); notify(''); };
el('suiteFile').onchange = () => action(async () => {
  const suite = await read('suiteFile');
  closeCase();
  resetVerification();
  el('suite').value = suite;
});
el('suite').oninput = () => {
  el('suiteFile').value = '';
  closeCase();
  resetVerification();
};
el('repairs').onchange = () => {
  resetVerification();
  el('repairConsent').hidden = el('repairs').value === '0';
};

function preparedSuite() {
  if (!el('caseEditor').hidden) throw Error('Сначала примените контрольный пример или отмените редактирование.');
  const raw = el('suite').value;
  if (!raw.trim()) throw Error('Задайте контрольный пример по форме или загрузите набор JSON.');
  // Preserve duplicate keys and number literals for the strict server parser.
  try { JSON.parse(raw); } catch { throw Error('Проверьте формат JSON контрольного набора.'); }
  return raw;
}

function comparisons(report: CheckReport) {
  for (const [i, attempt] of [...report.previous, report].entries()) {
    const group = document.createElement('details');
    group.open = attempt === report;
    const label = document.createElement('summary');
    label.textContent = 'Попытка ' + (i + 1) + ' · ' + (attempt.cases.length - attempt.failures)
      + ' из ' + attempt.cases.length + ' пройдено';
    group.append(label);
    for (const [n, example] of attempt.cases.entries()) {
      const row = document.createElement('section');
      row.className = example.passed ? 'passed' : 'failed';
      const title = document.createElement('h4');
      title.textContent = 'Пример ' + (n + 1) + (example.passed ? ' · Совпадает' : ' · Есть расхождения');
      row.append(title);
      if (example.actions) row.append(document.createTextNode(actions(example.actions)));
      if (example.semantic) showAssessment(row, example.semantic);
      for (const [name, value] of [['Ожидалось', example.expected], ['Получено', example.actual],
        ['Расхождения', example.differences]] as const) {
        const heading = document.createElement('strong');
        heading.textContent = name;
        const pre = document.createElement('pre');
        pre.textContent = pretty(value);
        row.append(heading);
        row.append(pre);
      }
      group.append(row);
    }
    el('comparisons').append(group);
  }
}

el('verify').onclick = () => action(async () => {
  if (!current) return;
  clearChecks();
  const suite = preparedSuite();
  const repairs = Number(el('repairs').value);
  if (repairs && !el('repairAllow').checked) throw new Error('Подтвердите отправку плана для исправления.');
  if (current.runtime && !el('verifyAllow').checked) throw new Error('Подтвердите передачу контрольных входов модели.');
  if (current.tools && !el('verifyAllow').checked) throw new Error('Подтвердите вызовы MCP для проверок.');
  const send = !!repairs || !!current.runtime;
  el('verifyAllow').checked = el('repairAllow').checked = false;
  const options = JSON.stringify({repairs, send, allow_tools:!!(current.tools || current.autonomous?.native), ...semanticOptions()});
  const report = await api<CheckReport>('/' + current.id + '/verify',
    '{"suite":' + suite + ',' + options.slice(1));
  if (report.id !== current.id) {
    await openPlan(await api('/' + report.id), true);
    el('suite').value = suite;
  }
  comparisons(report);
  if (!report.current) throw new Error('За время проверки началась другая проба или сменилась версия.');
  if (!report.passed || !report.approval) {
    const problem = report.cases.find(c => c.semantic && c.semantic.verdict !== 'supported')?.semantic;
    const message = problem ? verdicts[problem.verdict] : 'Есть расхождения.';
    throw new Error([message, report.repair_error, 'Выпуск заблокирован.'].filter(Boolean).join(' '));
  }
  if (rollback && report.suite !== current.history[0]?.suite)
    throw new Error('Для отката загрузите набор активной версии.');
  approval = report.approval;
  el('manual').hidden = !report.review;
  el('publish').hidden = false;
  return report.previous.length ? 'Проверки пройдены. Изучите новый план перед активацией.' : 'Все проверки пройдены.';
});
el('publish').onclick = () =>
  action(async () => {
    if (!current || !approval) return;
    const { id, name, revision } = current;
    const review = el('reviewed').checked;
    if (!el('manual').hidden && !review) throw new Error('Подтвердите ручную проверку текста.');
    const path = '/' + id + (rollback ? '/rollback' : '/publish');
    const result = await api<{ revision: number }>(path, { approval, review, ...(rollback ? { base: revision } : {}) }).catch(error => {
      approval = null;
      el('publish').hidden = true;
      throw error;
    });
    await openPlan(await api('/' + id), true);
    return 'Агент ' + name + ' активирован · v' + result.revision;
  });
type GoalOption = { id: string; note: string };
type GoalPolicy = { revision: number; choice?: string; proposal?: string; action?: string; run?: string };
type GoalSuggestion = {
  id: string; kind: 'once' | 'always'; choice: string; by: string; status: string;
  before?: string; base: number; proof?: string; question: string;
};
type GoalRun = {
  trigger?: {trigger: string; event: string; period: string};
  mode?: string; scope?: string; version: number | string; selected?: string; stop_requested?: boolean;
  question?: { id: string; options: GoalOption[] }; suggestions?: GoalSuggestion[];
  policy?: GoalPolicy; current_policy?: GoalPolicy; verified_question?: string;
  code: string;
  id: string; agent: string; started: string; status: string; reason: string; deadline: string;
  spent: { steps: number; model_calls: number; attempts: number };
  trace: { action: string; target?: string; options?: GoalOption[]; choice?: string; reason?: string }[];
  pending?: { token: string; options: GoalOption[]; targets: string[] };
  result?: unknown; receipts: object; report?: {rows_hash:string; metrics:unknown;format:string};
  deliveries?: Record<string,{status:string;attempts?:{at:string;action:string;outcome?:string}[]}>;
};

el('goalTemplate').onclick = () => action(async () => {
  const agent = current?.active ? current : null;
  const version = agent?.id ?? (await (await fetch('/api/state')).json()).active;
  const scope = 'demo', period = '2026-W51';
  const empty = { source: 'gitlab', period, bot_ids: [], pages: [{cursor: 1, next: null, items: []}] };
  el('goalSpec').value = pretty({
    agent: agent?.name ?? 'weekly-report', version, mode: 'auto',
    ...(el('goalClient').value ? {client: el('goalClient').value} : {}),
    objective: agent?.plan.purpose ?? 'Подготовить отчёт о слияниях за неделю', scope, period,
    max_age_seconds: 3600, allowed: ['primary', 'backup'],
    sources: [
      { id: 'primary', priority: 1, note: 'Основной источник недоступен' },
      { id: 'backup', priority: 2, note: 'Проверенная копия', snapshot: {
        scope, period, complete: true, captured_at: new Date().toISOString(),
        data: agent ? JSON.parse(el('inputs').value) : empty,
      } },
    ],
    budget: { steps: 32, attempts: 2, seconds: 180, model_calls: 2 },
    check: { expected: agent ? 'Замените независимым эталоном' :
      { merged_count: 0, missing_duration_count: 0, avg_hours: null } },
    targets: ['workspace'],
  });
  el('goalSend').checked = false;
  el('goalKey').value = '';
});

const goalLabels: Record<string, string> = {
  waiting_device:'Ожидание устройства', handoff:'Подготовка шага', lease:'Выдача шага', return_step:'Возврат шага',
  rows_mismatch: 'строки расходятся с эталоном', target_changed: 'изменился получатель',
  read: 'Чтение входа', reject: 'Вход отклонён', unavailable: 'нет снимка',
  incomplete: 'неполные данные', freshness: 'неподходящая дата снимка',
  scope: 'другая область', period: 'другой период', invalid_snapshot: 'ошибка проверки выгрузки',
  invalid_inputs: 'неверный формат входа', unavailable_or_invalid: 'нет проверенного источника',
  evaluate: 'Проверка и расчёт метрик', workbook: 'Сборка и проверка Excel',
  retry_choice: 'Запрошен повтор выбора', missing_response: 'нет проверяемого ответа',
  choose: 'Запрос выбора у модели', verify: 'Проверка результата', deliver: 'Локальная доставка',
  gitlab_page: 'Запрос страницы GitLab', waiting: 'Ожидает решения', running: 'Выполняется',
  cancel: 'Остановка по запросу', queued: 'В очереди', paused: 'Нужно подтверждение', dequeue: 'Получено из очереди',
  recover: 'Продолжение с контрольной точки', reconcile: 'Сверка доставки',
  retry_delivery: 'Повтор неподтверждённой доставки', confirmed_existing: 'Найден и проверен ранее записанный файл',
  confirmed: 'Доставка подтверждена', unconfirmed: 'Доставка не подтверждена',
  succeeded: 'Готово', partial: 'Доставка не завершена', stopped: 'Остановлен',
};

function goalButton(parent: HTMLElement, label: string, work: () => Promise<void|string>) {
  const button = document.createElement('button');
  button.textContent = label;
  button.onclick = () => action(work);
  parent.append(button);
}

function showControl(run: GoalRun) {
  const bar = el('goalControl'), rules = el('goalRules');
  bar.replaceChildren();
  rules.replaceChildren();
  const path = '/goals/' + run.id;
  const refresh = async () => showGoal(await api<GoalRun>(path));
  const line = (value: string) => {
    const p = document.createElement('p');
    p.textContent = value;
    rules.append(p);
  };
  if (['queued','running','paused','waiting','waiting_device'].includes(run.status) || run.code === 'delivery_unconfirmed') {
    goalButton(bar, 'Обновить состояние', refresh);
    if (run.stop_requested) {
      line('Остановка запрошена. Исполнитель завершит начатое действие.');
      return;
    }
    goalButton(bar, 'Остановить запуск', async () => showGoal(await api<GoalRun>(path + '/stop', {})));
  }
  const policy = run.current_policy ?? run.policy;
  if (policy?.revision) {
    line('Правило для новых запусков · v' + policy.revision + ' · ' + (policy.choice || 'без предпочтения'));
    if (policy.run && policy.run !== run.id) {
      goalButton(rules, 'Открыть решение о правиле', async () => showGoal(await api<GoalRun>('/goals/' + policy.run)));
    }
  }
  const q = run.question;
  if (!q) return;
  const items = run.suggestions || [];
  if (['waiting','succeeded'].includes(run.status) || run.code === 'no_allowed_action') {
    line('Правило на будущее · ' + run.scope + ' · версия агента ' + run.version);
    line('При таком же выборе источников правило сработает до обращения к модели. Предложение само по себе не запускает действие.');
    const buttons = document.createElement('div');
    buttons.className = 'row';
    for (const option of q.options) {
      if (items.some(p => p.kind === 'always' && p.question === q.id && p.choice === option.id)) continue;
      goalButton(buttons, 'Предложить всегда выбирать ' + option.id, async () => {
        await api(path + '/suggest', {question: q.id, choice: option.id, kind: 'always'});
        await refresh();
      });
    }
    rules.append(buttons);
  }
  const states: Record<string,string> = { proposed: 'предложено', approved: 'принято', rejected: 'отклонено',
    closed: 'вопрос закрыт', accepted: 'подтверждено', declined: 'отклонено', rolled_back: 'отменено' };
  for (const p of items) {
    const who = p.by === 'mcp' ? 'Клиент' : 'Владелец';
    const state = states[p.status] ?? p.status;
    if (p.kind === 'once') {
      line(who + ' · разовый выбор ' + p.choice + ' · ' + state);
      continue;
    }
    line(who + ' · v' + p.base + ' · ' + (p.before || 'без предпочтения') + ' → ' + p.choice + ' · ' + state);
    const buttons = document.createElement('div');
    buttons.className = 'row';
    const review = (operation: string, proof?: string) => async () =>
      showGoal(await api<GoalRun>(path + '/review', {proposal: p.id, action: operation, proof}));
    if (p.status === 'proposed' && !['running','queued','partial','paused'].includes(run.status)) {
      if (p.base !== policy?.revision) {
        line('Правило изменилось. Нужен новый запуск для сравнения.');
      } else if (run.status === 'succeeded' && run.selected === p.choice && run.verified_question === p.question) {
        line('Проверка пройдена в этом запуске. Все обязательные доставки подтверждены.');
        goalButton(buttons, 'Принять для будущих запусков', review('approve'));
      } else {
        const input = document.createElement('input');
        input.placeholder = 'ID успешного запуска с этим выбором';
        input.setAttribute('aria-label', input.placeholder);
        buttons.append(input);
        goalButton(buttons, 'Проверить запуск и принять правило', async () => {
          if (!input.value.trim()) throw new Error('Для принятия нужен ID успешного запуска.');
          await review('approve', input.value.trim())();
        });
      }
      goalButton(buttons, 'Отклонить', review('reject'));
    }
    if (p.proof) line('Подтверждающий запуск · ' + p.proof);
    if (p.status === 'approved' && policy?.proposal === p.id && policy.action === 'approve')
      goalButton(buttons, 'Вернуть предыдущее правило', review('rollback'));
    rules.append(buttons);
  }
}

let goalTimer:number, goalEpoch=0;
function showGoal(run: GoalRun) {
  const epoch=++goalEpoch;
  if(typeof window!=='undefined'){
    window.clearTimeout(goalTimer);
    if(['queued','running'].includes(run.status)){
      const refresh=async()=>{
        if(epoch!==goalEpoch)return;
        if(!busy){
          try{
            const next=await api<GoalRun>('/goals/'+run.id);
            if(!busy && epoch===goalEpoch)return showGoal(next);
          }catch{el('goalState').textContent='Повторяю запрос состояния…';}
        }
        if(epoch===goalEpoch)goalTimer=window.setTimeout(refresh,1200);
      };
      goalTimer=window.setTimeout(refresh,1000);
    }
  }
  showControl(run);
  const { steps, attempts, model_calls } = run.spent;
  el('goalState').textContent = [run.agent, run.mode, ...(run.trigger ? [run.trigger.trigger, run.trigger.period] : []), goalLabels[run.status], run.reason,
    'Шаги ' + steps, 'Попытки ' + attempts, 'Вызовы модели ' + model_calls].join(' · ');
  el('goalChoices').replaceChildren();
  el('goalLog').replaceChildren();
  for (const event of run.trace) {
    const row = document.createElement('p');
    row.textContent = event.options ? 'Варианты — ' + event.options.map(o => o.id + ' (' + o.note + ')').join(', ')
      : event.choice ? 'Выбор — ' + event.choice + ' · ' + event.reason
      : [goalLabels[event.action] ?? event.action, event.target, event.reason && (goalLabels[event.reason] ?? event.reason)]
          .filter(Boolean).join(' · ');
    el('goalLog').append(row);
  }
  el('goalResult').hidden = false;
  el('goalResult').textContent = pretty({ id: run.id, report:run.report, result: run.result, receipts: run.receipts });
  for (const [id,delivery] of Object.entries(run.deliveries ?? {})) {
    const row = document.createElement('p');
    row.textContent = [id, ...(delivery.attempts ?? []).map(a => new Date(a.at).toLocaleString()
      + ' · ' + (goalLabels[a.outcome ?? ''] ?? 'Ожидает подтверждения'))].join(' · ');
    el('goalLog').append(row);
    if (!run.stop_requested && run.code === 'delivery_unconfirmed' && delivery.status === 'unconfirmed') {
      goalButton(el('goalChoices'), 'Сверить и повторить для ' + id, async () =>
        showGoal(await api<GoalRun>('/goals/' + run.id + '/recover', {target:id})));
    }
  }
  if (['queued', 'running', 'paused'].includes(run.status) || run.code === 'delivery_unconfirmed') {
    if (run.stop_requested) return;
    if (run.status === 'paused' || run.code === 'delivery_unconfirmed') {
      const recover = document.createElement('button');
      recover.textContent = run.status === 'paused' ? 'Подтвердить передачу модели и продолжить' : 'Сверить и завершить доставку';
      recover.onclick = () => action(async () => {
        showGoal(await api<GoalRun>('/goals/' + run.id + '/recover', {send: run.status === 'paused'}));
      });
      el('goalChoices').append(recover);
    }
  }
  const pending = run.pending;
  if (run.status !== 'waiting' || !pending) return;
  el('goalState').textContent += ' · До ' + new Date(run.deadline).toLocaleString()
    + ' · Доставка — ' + (pending.targets.join(', ') || 'только на экран')
    + (run.trigger ? '' : '. Для ответа нужен исходный JSON и прежнее разрешение отправки.');
  for (const option of [...pending.options, {id: '!stop', note: 'Отказаться'}]) {
    const button = document.createElement('button');
    button.textContent = option.id === '!stop' ? option.note : 'Только сейчас · ' + option.id + ' · ' + option.note;
    button.onclick = () => run.trigger
      ? action(async () => showGoal(await api<GoalRun>('/goals/' + run.id + '/answer', {choice: option.id, token: pending.token})))
      : runGoal({ resume: run.id, token: pending.token, choice: option.id });
    el('goalChoices').append(button);
  }
}

type Trigger = {
  id: string; agent: string; paused: boolean; allow_choice: boolean; allow_steps?: string; client?: string;
  artifact?: {name: string; source: string};
  schedule?: {timezone: string; time: string; weekday?: number}; next_at?: string;
};
type TriggerEvent = {
  period: string; planned?: string; version?: string; local_date?: string;
  skip?: string; status: string; run?: string;
};
const skipLabels: Record<string, string> = {
  paused: 'на паузе', cycle: 'повтор агента в цепочке', scope: 'другая область данных',
  version_changed: 'сменилась версия агента', client_changed: 'изменился профиль CLI',
  invalid_goal: 'неверный период или цель', superseded: 'есть более поздний запуск',
  missed: 'время прошло', dst_gap: 'такого местного времени не было',
};
async function triggerHistory(id: string) {
  const {events} = await api<{events: TriggerEvent[]}>('/triggers/' + id);
  const log = el('triggerEvents');
  log.replaceChildren();
  log.textContent = id + (events.length ? ' · Последние события' : ' · Событий пока нет');
  for (const e of events) {
    const row = document.createElement('p');
    row.textContent = [e.skip === 'dst_gap' ? e.local_date : e.planned || e.version, e.period,
      e.skip ? 'Пропуск — ' + (skipLabels[e.skip] || e.skip) : goalLabels[e.status] || e.status].join(' · ');
    if (e.run) goalButton(row, 'Открыть запуск', async () => showGoal(await api<GoalRun>('/goals/' + e.run)));
    log.append(row);
  }
}

async function listTriggers() {
  const list = await api<Trigger[]>('/triggers');
  const box = el('triggers');
  box.replaceChildren();
  box.textContent = list.length ? '' : 'Триггеров пока нет';
  el('triggerEvents').replaceChildren();
  for (const item of list) {
    const row = document.createElement('p');
    const s = item.schedule;
    const when = s ? [['Каждый день','Пн','Вт','Ср','Чт','Пт','Сб','Вс'][s.weekday || 0],
      s.time, s.timezone, '· Следующий слот', item.next_at].join(' ')
      : item.artifact?.name + ' → ' + item.artifact?.source;
    row.textContent = [item.id, item.agent, when, item.allow_choice && 'Выбор через ' + item.client,
      item.allow_steps && 'Шаги модели через ' + item.allow_steps, item.paused ? 'На паузе' : 'Активен'].filter(Boolean).join(' · ');
    goalButton(row, 'События и пропуски', () => triggerHistory(item.id));
    goalButton(row, item.paused ? 'Возобновить' : 'Приостановить', async () => {
      await api('/triggers/' + item.id + (item.paused ? '/resume' : '/pause'), {});
      await listTriggers();
      await triggerHistory(item.id);
    });
    box.append(row);
  }
}
el('triggerKind').onchange = () => {
  el('scheduleInputs').hidden = el('triggerKind').value !== 'schedule';
  el('artifactInputs').hidden = !el('scheduleInputs').hidden;
};
el('triggerList').onclick = () => action(listTriggers);
el('triggerAdd').onclick = () => action(async () => {
  const raw = el('goalSpec').value;
  JSON.parse(raw);
  const id = el('triggerId').value.trim(), weekday = Number(el('triggerDay').value);
  const config = el('triggerKind').value === 'schedule' ? {schedule: {
    time: el('triggerTime').value, timezone: el('triggerZone').value.trim(), weekday: weekday || undefined,
    period: el('triggerPeriod').value, catch_up: el('triggerCatch').value,
  }} : {artifact: {name: el('artifactName').value.trim(), source: el('artifactSource').value.trim()}};
  const consent = !!el('triggerChoice').checked;
  el('triggerChoice').checked = false;
  const grants = {allow_choice: consent, allow_steps: el('triggerSteps').value.trim() || undefined};
  el('triggerSteps').value = '';
  const trigger = '{"goal":' + raw + ',' + JSON.stringify({id, ...config}).slice(1);
  await api('/triggers', '{"trigger":' + trigger + ',' + JSON.stringify(grants).slice(1));
  await listTriggers();
  return 'Создан триггер ' + id;
});
el('artifactPublish').onclick = () => action(async () => {
  const file = el('artifactFile').files?.[0];
  if (!file) throw new Error('Выберите файл версии');
  const receipt = await api<{name: string; version: string; events: TriggerEvent[]}>('/artifacts', await file.text());
  await listTriggers();
  return [receipt.name, receipt.version, 'Подписок — ' + receipt.events.length].join(' · ');
});

function runGoal(decision = {}, queue = false) {
  return action(async () => {
    const spec = el('goalSpec').value;
    JSON.parse(spec);
    const send = !!el('goalSend').checked;
    el('goalSend').checked = false;
    // Keep number literals and duplicate keys intact for strict parsing on the server.
    const options = JSON.stringify({ send, queue, ...decision });
    const key = 'resume' in decision ? '' : el('goalKey').value;
    if (key && !/^[!-+\x2d-~]{1,256}$/.test(key)) throw new Error('В ключе используйте латинские буквы, цифры и знаки без пробелов и запятых.');
    showGoal(await api<GoalRun>('/goals', '{"goal":' + spec + ',' + options.slice(1), key));
  });
}
el('goalStart').onclick = () => runGoal();
el('goalQueue').onclick = () => runGoal({}, true);
el('goalHistory').onclick = () => action(async () => {
  const recent = await api<GoalRun[]>('/goals');
  el('recentGoals').replaceChildren();
  for (const run of recent) {
    const button = document.createElement('button');
    button.textContent = [run.agent, new Date(run.started).toLocaleString(), goalLabels[run.status]].join(' · ');
    button.onclick = () => action(async () => showGoal(await api<GoalRun>('/goals/' + run.id)));
    el('recentGoals').append(button);
  }
  if (!recent.length) return 'История пока пуста.';
});


type Inspection = {
  agent:string;version:string|number;active:boolean;description:string;
  steps:{id:string;op:string;sources:string[]}[];
  tests:{suite:string;cases:number;failures:number;elapsed_ms:number}[];
};
type FactoryMap = {
  transfers:unknown[];experiments:unknown[];
  versions:Inspection[];consumers:Record<string,(string|number)[]>; transitions:string[][];
  runs:(GoalRun & {path:{action:string;node?:string}[];output_hash?:string;usage?:{active_us:number}})[];
};
const discussProfiles=new Map<string,Provider>();
let selection:unknown;
let baseline:Inspection|undefined;
function inspectNode(item:unknown) {
  selection=item;
  el('mapDetails').textContent=pretty(item);
  el('mapDraft').textContent='';
  el('mapReply').textContent='';
}
el('mapDiscuss').onclick=()=>action(async()=>{
  const question=el('mapQuestion').value.trim();
  if (!selection || !question) throw Error('Выберите узел и опишите желаемый результат');
  el('mapDraft').textContent=pretty({node:selection,question,previous:el('mapReply').textContent||undefined,
    request:'Предложите изменение и независимую проверку. Укажите затронутых потребителей. Не меняйте права.'});
  return 'Черновик для диалога в вашем клиенте. Проверьте содержимое перед передачей.';
});
el('mapSend').onclick=()=>action(async()=>{
  const prompt=el('mapDraft').textContent;
  const profile=discussProfiles.get(el('mapClient').value);
  if (!selection || !prompt || !profile) throw Error('Подготовьте запрос и выберите профиль');
  const response=await api<{reply:string}>('/discuss',{prompt,profile,send:true});
  el('mapReply').textContent=response.reply;
  el('mapDraft').textContent='';
  return 'Ответ модели. Изменения не применены.';
});
for (const mode of ['structure','runningMap','pastMap']) {
  el(mode).onclick=()=>action(async()=>{
    const origin=el('origin').value.trim();
    const data=await api<FactoryMap>('/factory-map'+(origin?'/'+encodeURIComponent(origin):''));
    const nodes=el('mapNodes'),context=el('mapContext');
    nodes.replaceChildren();context.replaceChildren();
    selection=undefined;
    el('mapDetails').textContent='';el('mapDraft').textContent='';
    if(mode==='structure'){
      goalButton(nodes,'Переходы и общие операции',async()=>inspectNode({transitions:data.transitions,consumers:data.consumers,transfers:data.transfers,experiments:data.experiments}));
      for(const v of data.versions){
        goalButton(nodes,v.agent+' · '+String(v.version).slice(0,10)+(v.active?' · активна':''),async()=>{
          context.replaceChildren();
          const runs=data.runs.filter(r=>r.version===v.version && r.agent===v.agent);
          inspectNode({...v,runs:runs.map(r=>({id:r.id,usage:r.usage,status:r.status,spent:r.spent}))});
          const diagram=document.createElement('div');
          diagram.className='graph';
          graph(diagram,v.steps,step=>inspectNode({agent:v.agent,version:v.version,step,consumers:data.consumers[step.op]}));
          context.append(diagram);
          for(const step of v.steps)goalButton(context,step.sources.join(' + ')+' → '+step.op+' → '+step.id,async()=>{
            inspectNode({agent:v.agent,version:v.version,step,consumers:data.consumers[step.op]});
          });
          goalButton(context,'Запомнить для сравнения',async()=>{ baseline=v; inspectNode({baseline:v.version}); });
          goalButton(context,'Сравнить с сохранённой',async()=>{
            if(!baseline || baseline.agent!==v.agent) throw Error('Выберите базовую версию того же агента');
            const left=baseline;
            const matched=Array.isArray(v.tests)&&Array.isArray(left.tests)
              ? v.tests.flatMap(test=>left.tests.filter(t=>t.suite===test.suite).slice(0,1).map(before=>({before,after:test}))) : [];
            inspectNode({before:left,after:v,common_tests:matched.length?matched:'Сверьте контрольные данные',
              measurements:data.runs.filter(r=>r.agent===v.agent&&(r.version===left.version||r.version===v.version))
                .map(r=>({version:r.version,status:r.status,spent:r.spent,usage:r.usage}))});
          });
        });
      }
    } else {
      for(const r of data.runs){
        if(mode==='runningMap' && !['running','waiting','paused','queued','waiting_device'].includes(r.status))continue;
        goalButton(nodes,r.agent+' · '+r.id.slice(0,8)+' · '+(goalLabels[r.status]??r.status),async()=>{
          context.replaceChildren();
          inspectNode({run:r,version:data.versions.find(v=>v.agent===r.agent && r.version===v.version)});
          for(const event of r.path)goalButton(context,event.node??goalLabels[event.action]??event.action,async()=>inspectNode({run:r.id,version:r.version,event}));
        });
      }
      if(!nodes.children.length)nodes.textContent='Подходящих запусков нет';
    }
  });
}

interface BenchmarkResult {
  errors: {case:number;execution_error:boolean}[];
  review:boolean;
  model_calls:number;
  usage:{active_us:number;tokens:number|null;cost_micros:number|null};
}
function resetBenchmark(){
  el('benchConsent').checked=false;
  el('benchReport').replaceChildren();
  const raw=el('benchCases').textContent;
  const cases=raw && JSON.parse(raw)?.cases;
  const calls=2*(current?.plan.steps.filter(s=>s.op==='llm').length??0)*(Array.isArray(cases)?cases.length:0);
  el('benchBudget').textContent='Разрешаю передачу инструкций и данных шагов llm обоим профилям. До '+calls+' вызовов.';
  el('compareModels').disabled=!calls || calls>80;
  if(calls>80)el('benchBudget').textContent+=' Уменьшите набор до 80 вызовов.';
}
for(const id of ['benchLeft','benchRight'])el(id).onchange=resetBenchmark;
function setBenchmarkCases(raw:string){
  el('benchCases').textContent='';
  resetBenchmark();
  if(!Array.isArray(JSON.parse(raw||'null')?.cases))throw Error('Нужен набор контрольных примеров');
  el('benchCases').textContent=raw;
  resetBenchmark();
}
el('copySuite').onclick=()=>action(async()=>{
  el('benchFile').value='';
  setBenchmarkCases(preparedSuite());
});
el('benchFile').onchange=()=>action(async()=>{
  el('benchCases').textContent='';
  resetBenchmark();
  setBenchmarkCases(await read('benchFile'));
});
el('compareModels').onclick=()=>action(async()=>{
  const left=discussProfiles.get(el('benchLeft').value);
  const right=discussProfiles.get(el('benchRight').value);
  if(!current || !left || !right || left===right)throw Error('Выберите два разных доверенных профиля');
  if(!el('benchConsent').checked)throw Error('Подтвердите отправку обоим профилям');
  const suite=el('benchCases').textContent;
  const body=JSON.stringify({id:current.id,left,right,send:true});
  resetBenchmark();
  const report=await api<{cases:number;results:BenchmarkResult[]}>('/benchmark',body.slice(0,-1)+',"suite":'+suite+'}');
  const table=document.createElement('table');
  const row=(labels:string[],header=false)=>{
    const line=document.createElement('tr');
    for(const label of labels){
      const cell=document.createElement(header?'th':'td');
      cell.textContent=label;
      line.append(cell);
    }
    table.append(line);
  };
  row(['Профиль','Пройдено','Время, мс','Вызовы','Токены','Цена, ×10⁻⁶','Замечания'],true);
  report.results.forEach(({errors,usage,model_calls,review},i)=>{
    const notes=errors.map(e=>'№'+e.case+(e.execution_error?' ошибка запуска':' расхождение'));
    if(review)notes.push('Нужна ручная оценка текста');
    const profile=[left,right][i];
    row([profile.client+' · '+profile.model,(report.cases-errors.length)+'/'+report.cases,
      String(Math.round(usage.active_us/1000)),String(model_calls),String(usage.tokens??'Нет данных'),
      String(usage.cost_micros??'Нет данных'),notes.join(', ')||'—']);
  });
  el('benchReport').replaceChildren(table);
  return 'Сравнение завершено';
});

function profileInfo(){
  const profile=discussProfiles.get(el('preferred').value);
  el('profileInfo').textContent=profile ? destination(profile)+(profile.teams?' · Teams':'') : 'Для подключения создайте файл профилей.';
}
el('preferred').onchange=profileInfo;
el('prefer').onclick=()=>action(async()=>{
  const id=el('preferred').value, profile=discussProfiles.get(id);
  if(!profile)throw Error('Выберите профиль');
  localStorage.setItem('fabric.profile',JSON.stringify(profile));
  el('client').value=el('mapClient').value=id;
  updateMode();
  forgetPreview();
  return 'Профиль сохранён для новых агентов. Действующие версии сохранили свои привязки.';
});
el('probe').onclick=()=>action(async()=>{
  const profile=discussProfiles.get(el('preferred').value);
  if(!profile)throw Error('Выберите профиль');
  const result=await api<{elapsed_ms:number}>('/probe',{profile,send:true});
  return 'Профиль ответил OK · '+result.elapsed_ms+' мс';
});

// The server never accepts executable paths or mutates the trusted registry.
const profileFile=new Map<string,object>();
function renderFile(){
  el('fileDefault').replaceChildren();
  for(const name of profileFile.keys()){
    const option=document.createElement('option');
    option.value=option.textContent=name;
    el('fileDefault').append(option);
  }
}
el('profileKind').onchange=()=>{
  for(const field of ['profileAuth','profileDir','profileProject','profileTeams','profileSandbox'])
    el(field).disabled=el('profileKind').value==='codex';
};
el('profileAdd').onclick=()=>action(async()=>{
  const name=el('profileName').value.trim(), kind=el('profileKind').value;
  const model=el('profileModel').value.trim(), bin=el('profileBin').value.trim();
  const auth=el('profileAuth').value.trim(), project=el('profileDir').value.trim();
  const nativeProject=el('profileProject').value.trim();
  if(kind==='qwen-code' && nativeProject && !nativeProject.startsWith('/'))
    throw Error('Укажите абсолютный путь к доверенному проекту.');
  const slug=/^[a-z][a-z0-9-]{0,47}$/;
  if(!slug.test(name)||name==='http'||!bin.startsWith('/')||!(/^[a-zA-Z0-9][a-zA-Z0-9._:/-]{0,127}$/).test(model))
    throw Error('Укажите имя латиницей, абсолютный путь и модель.');
  if(kind==='qwen-code' && ((auth&&!slug.test(auth)) || (project&&!/^\.[a-z][a-z0-9-]{0,47}$/.test(project))))
    throw Error('Проверьте название способа входа и каталог проекта.');
  profileFile.set(name,{kind,model,bin,...(kind==='qwen-code'?{
    auth_type:auth||undefined,project_dir:project||undefined,native_project:nativeProject||undefined,
    teams:el('profileTeams').checked,sandbox:el('profileSandbox').checked?'bash':undefined
  }:{})});
  const previous=el('fileDefault').value;
  renderFile();
  el('fileDefault').value=previous||name;
  return 'Профилей в файле — '+profileFile.size;
});
el('profileDelete').onclick=()=>{profileFile.delete(el('fileDefault').value);renderFile();};
el('downloadProfiles').onclick=()=>action(async()=>{
  if(!profileFile.size)throw Error('Сначала добавьте профиль');
  const data=pretty({default:el('fileDefault').value,clients:Object.fromEntries(profileFile)});
  const a=document.createElement('a');
  a.href=URL.createObjectURL(new Blob([data],{type:'application/json'}));
  a.download='clients.local.json';
  a.click();
  window.setTimeout(()=>URL.revokeObjectURL(a.href),1000);
});

action(async () => {
  await list();
  const profiles = await api<{ default: string; clients: Provider[]; auth_modes: Record<string,string>; native_clients: string[] }>('/clients');
  for (const id of profiles.native_clients) nativeClients.add(id);
  for (const profile of profiles.clients) {
    const option = document.createElement('option');
    option.value = profile.client!;
    option.textContent = option.value + ' · ' + profile.model;
    el('client').append(option);
    for(const id of ['benchLeft','benchRight']){
      const choice=document.createElement('option');
      choice.value=option.value;
      choice.textContent=destination(profile);
      el(id).append(choice);
    }
    const preference=document.createElement('option');
    preference.value=option.value;
    preference.textContent=[option.value, profile.kind, profile.model,profiles.auth_modes[option.value]??'HTTP'].join(' · ');
    el('preferred').append(preference);
    const chatOption=document.createElement('option');
    chatOption.value=option.value;
    chatOption.textContent=destination(profile);
    discussProfiles.set(option.value,profile);
    el('mapClient').append(chatOption);
    const goalProfile = document.createElement('option');
    goalProfile.value = option.value;
    goalProfile.textContent = destination(profile);
    el('goalClient').append(goalProfile);
  }
  if (!profiles.clients.length) {
    const option = document.createElement('option');
    option.textContent = 'Импорт плана из файла';
    option.value = '';
    el('client').append(option);
  } else {
    let chosen=profiles.default;
    try{
      const saved=localStorage.getItem('fabric.profile');
      if(saved && profiles.clients.some(p=>JSON.stringify(p)===saved)) chosen=JSON.parse(saved).client;
    }catch{ /* Storage is optional. */ }
    if(!discussProfiles.has(chosen))chosen=profiles.clients[0].client!;
    el('preferred').value=el('mapClient').value=el('client').value=chosen;
    el('benchLeft').value=chosen;
    el('benchRight').value=profiles.clients.find(p=>p.client!==chosen)?.client??'';
    profileInfo();
  }
  updateMode();
});
