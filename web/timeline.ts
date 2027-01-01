// Pure projection shared by the live view and read-only replay.
export type Worker = {key:string;requester?:string;title:string;status:string;files?:string[];waiting_for?:string[]};
type Finding = {
  stage:string;base:string;tree:string;evaluator?:string|null;files:string[];
  criteria:{number:number;text:string}[];
};
export type Log = {title?:string;finding?:Finding;recipient?:string;parts?:string[][];role:string;text:string;iteration:number;time:string;kind?:string;round?:number};
type Workers = Record<string,Worker[]>;
type Batch = {completed?:number[];running?:number[];failed?:number[];depends_on?:number[][]};
export type Setup={skills:string[];tools:string[];max_turns:number};
type Incident={time:string;turn:number}&(
  {kind:'retry';number:number;delay_ms?:number|null;reason?:string}|{kind:'tool_error';tool:string;file?:string;reason?:string}
);
type Session={model?:string;resumed?:boolean;setup:Setup;turns:number;tools:{name:string;ok:boolean|null;turn?:number}[];retries?:number;incidents?:Incident[];usage_by_turn?:TurnUsage[]};
export type TurnUsage = {
  time:string; turns:number;
  input_tokens:number; cached_tokens:number|null; output_tokens:number; tokens:number;
};
type LiveUsage = TurnUsage & {id:string; stage:string; rework:boolean};
type Signal={phase:'waiting'|'answering'|'generating'|'retrying'|'testing'|'tool';session?:Session;usage?:LiveUsage;last_file?:string;retry_limit?:number;updated?:string};
export type Operation = {
  id?:string|null;seq?:number|null;
  partial_tokens?:boolean;
  session?:Session;
  error?:string;
  input_tokens?:number|null;cached_tokens?:number|null;output_tokens?:number|null;cpu_us?:number|null;stage?:string;rework?:boolean;
  role:string;name:string;elapsed_us:number;tokens:number|null;cost_micros:number|null;ok:boolean;
};
export type Frame = Batch & {
  rework_to?:string[];
  operations?:Operation[];
  seq:number;time:string;from:string|null;stage:string;state:string;iteration:number;
  kind:string;history_len:number;parts:number;pr:number|null;workers:Workers;
};
type Observation = {environment:string;outcome:'healthy'|'deployed'|'incident'|'review'};
export function observed(o?:Observation){
  if(!o)return 'Исход в среде неизвестен';
  const names={healthy:'Работа подтверждена',deployed:'Выложено, наблюдений нет',incident:'Подтверждён инцидент',review:'Нужен разбор'};
  return o.environment+' · '+names[o.outcome];
}
export type Summary = {origin?:{adapter:string;external:string};observation?:Observation;waiting_for?:{id:string;pr:number|null;reason?:'capacity'|'ci'|'review'|'resource'|'acceptance';path?:string|null;seconds?:number};activity?:Record<string,Signal>;paused_since?:string;id:string;measurements?:number;project?:string;state:string;stage:string;title:string;rev:number};
export type MergePolicy = {mode:'manual'|'local'} | {mode:'github';timeout_seconds:number;required:{name:string;app_id:number;paths:string[]}[]};
export function deliveryTerms(policy?:MergePolicy){
  if(!policy||policy.mode==='manual')return 'L2 · После локальной проверки и ревью команда откроет PR. Открытие PR не меняет общую ветку: решение о слиянии принимает владелец в GitHub. Риск: без решения владельца изменения останутся в PR. Этим решением выкладка не разрешена.';
  const ci=policy.mode==='github'?policy.required.map(c=>c.name+' (App '+c.app_id+')'+(c.paths.length?' для '+c.paths.join(', '):'')).join(', ')+' · до '+policy.timeout_seconds+' с':'Обязательный удалённый CI не задан.';
  const risk=policy.mode==='github'?'Риск: после успешных проверок сервер может автоматически слить PR.':'Риск: без удалённого CI локальная проверка может пропустить ошибки интеграции.';
  return 'L3 · После локальной проверки и ревью команда откроет PR. Сервер может автоматически слить его в общую ветку: при слиянии общая ветка изменится без дополнительного подтверждения владельца. '+ci+' '+risk+' Этим решением выкладка не разрешена.';
}
export type Budget={seconds?:number;model?:{total_micros:number;reserve_micros:number}};
const providerUnits=(micros:number)=>(micros/1_000_000).toLocaleString('ru-RU',{maximumFractionDigits:6})+' ед.';
export function budgetTerms(budget?:Budget|null){
  const time=budget?.seconds?' Срок задачи · '+budget.seconds+' с.':'';
  const model=budget?.model;
  return time+(model?' Бюджет модели · '+providerUnits(model.total_micros)+' Резерв на вызов · '+providerUnits(model.reserve_micros):'');
}
type Balance={adaptive_recovery?:boolean;return_limit?:number;returns_used?:number;needs_clarification?:boolean;deadline_ms?:number;remaining_iterations?:number;remaining_seconds?:number;remaining_micros?:number|null;reserved_micros?:number};
export function budgetBadges(b:Balance,now=Date.now()){
  const seconds=b.deadline_ms===undefined?b.remaining_seconds:Math.max(0,Math.ceil((b.deadline_ms-now)/1000));
  return [
    b.return_limit===undefined?'':'Возвраты · '+(b.returns_used??0)+' из '+b.return_limit,
    b.needs_clarification?'Нужно ваше уточнение':'',
    b.remaining_iterations===undefined?'':'Осталось итераций · '+b.remaining_iterations,
    seconds===undefined?'':'Осталось времени · '+seconds+' с',
    b.remaining_micros===undefined?'':b.remaining_micros===null?'Расход неизвестен':'Доступно · '+providerUnits(b.remaining_micros),
    b.reserved_micros?'В резерве · '+providerUnits(b.reserved_micros):''
  ].filter(Boolean);
}
type MemoryNote={job:string;seq:number;time:string;role:string;source:'agent'|'merge';text:string;pr:number|null};
export type Job = Summary & Balance & {
  tuning?:{at:number;revision:number;reversed:number;questions:Record<string,number>;incomplete:boolean;incident:boolean;recurring:number;missing:number};
  reported_from?:string;
  observations?:(Observation & {event:string;version:string;receipt:string;result:string;recorded:string;from?:string;until?:string;note?:string;followup?:string})[];
  project_memory?:{saved:MemoryNote[];inherited:MemoryNote[]};
  lead_model?:string;
  developer_model?:string;
  evaluator?:string;
  target?:{repository:string;base:string;merge?:MergePolicy};
  usage?:import('./metrics.js').Report;
  improvement?:{source:string;auto_merge:boolean};head:string;patch?:string;messages:string[];
  adaptation?:Batch & {
    rule_origin?:{scope:string;revision:string;evaluation:number;sources:string[]};
    learning_version?:number;
    experience?:{learned:string[]};
    specialists?:{title:string;setup:Setup}[];strong_parts?:number[];current:number;parts:string[][];setbacks:number};
  team:string;iteration:number;history:Log[];url:string|null;pr:number|null;merged:string;
  files:string[];workers?:Workers;timeline?:Frame[];role_keys?:string[];
};

// Один пункт обзора «Все фабрики»: обычные задачи команды. Фоновые улучшения
// обзор отдаёт отдельным списком и в выбор паузы не попадают.
export type RecommendationTeam = {title:string;jobs:readonly Pick<Summary,'id'|'title'|'state'|'paused_since'>[]};
export type PausedRecommendation = {jobId:string;teamTitle:string;jobTitle:string;reason:string};

// Чистый выбор одной задачи на паузе для рекомендации владельцу. Среди
// обычных paused всех команд берётся самый ранний валидный момент
// paused_since (RFC3339 с учётом часового пояса); при равенстве сохраняется
// порядок команд и задач API. Задачи без даты или с некорректной датой не
// вытесняют задачу с валидной датой, а при отсутствии валидных дат берётся
// первый paused в прежнем порядке с прежним объяснением. Входные данные не
// меняются.
// Момент паузы без потери точности: целая секунда UTC (с учётом смещения) и
// полная строка дробных цифр. Точность не ограничивается миллисекундами,
// полная дробь в Number не преобразуется. Високосная секунда 60 (её допускают
// RFC3339 и серверный chrono) помечается флагом leap и держится строго между
// 59-й секундой и началом следующей минуты.
type PauseMoment = {seconds:number;fraction:string;leap:boolean};

// Строгая проверка RFC3339 для paused_since: полная дата, время с секундами
// и часовой пояс обязательны, месяц и день проверяются по календарю (включая
// високосные годы). Разделитель T и пояс Z принимаются в любом регистре, как
// допускает RFC3339 и как сервер сохраняет исходную строку. Секунда 60
// (високосная) тоже принимается, как и серверным chrono; для неё берётся
// предыдущая целая секунда и ставится флаг leap, чтобы момент остался строго
// между 59-й секундой и началом следующей минуты. Date.parse нормализует
// невозможные даты (например, 2026-02-30) и принимает строки без времени или
// пояса, поэтому момент строится из разобранных компонентов в UTC.
const parsePauseMoment=(value:string):PauseMoment|undefined=>{
  const m=/^(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2}):(\d{2})(?:\.(\d+))?([Zz]|[+-]\d{2}:\d{2})$/.exec(value);
  if(!m)return undefined;
  const year=Number(m[1]);
  const month=Number(m[2]);
  const day=Number(m[3]);
  const days=[31,((year%4===0&&year%100!==0)||year%400===0)?29:28,31,30,31,30,31,31,30,31,30,31];
  if(month<1||month>12||day<1||day>days[month-1])return undefined;
  const hour=Number(m[4]);
  const minute=Number(m[5]);
  const second=Number(m[6]);
  if(hour>23||minute>59||second>60)return undefined;
  const leap=second===60;
  const offsetText=m[8];
  // Часы и минуты смещения проверяются отдельно: +01:60 не является
  // валидным RFC3339 и не должен вытеснять корректную дату.
  const offsetHours=Number(offsetText.slice(1,3));
  const offsetMinutes=Number(offsetText.slice(4,6));
  if(offsetHours>23||offsetMinutes>59)return undefined;
  const offset=offsetText==='Z'||offsetText==='z'?0:(offsetText[0]==='-'?-1:1)*(offsetHours*60+offsetMinutes);
  // Date.UTC трактует годы 0000–0099 как 1900–1999, поэтому полный год
  // задаётся через setUTCFullYear, который не прибавляет 1900. Для
  // високосной секунды берётся предыдущая целая секунда (23:59:59), чтобы
  // флаг leap удерживал её между ней и началом следующей минуты.
  const moment=new Date(0);
  moment.setUTCFullYear(year,month-1,day);
  moment.setUTCHours(hour,minute,leap?second-1:second,0);
  const seconds=moment.getTime()/1000-offset*60;
  if(leap){
    const utc=new Date(seconds*1000);
    if(utc.getUTCHours()!==23||utc.getUTCMinutes()!==59||new Date((seconds+1)*1000).getUTCDate()!==1)return undefined;
  }
  return {seconds,fraction:m[7]??'',leap};
};

// Сравнение моментов: сначала целые секунды, затем флаг високосной секунды
// (секунда 60 идёт после всех долей 59-й секунды той же целой секунды), затем
// дробные цифры лексикографически после дополнения справа нулями до
// одинаковой длины. Отсутствующая дробь эквивалентна нулю, поэтому .1Z и
// .100000Z равны.
const comparePauseMoments=(a:PauseMoment,b:PauseMoment):number=>{
  if(a.seconds!==b.seconds)return a.seconds<b.seconds?-1:1;
  if(a.leap!==b.leap)return a.leap?1:-1;
  const len=Math.max(a.fraction.length,b.fraction.length);
  const left=a.fraction.padEnd(len,'0');
  const right=b.fraction.padEnd(len,'0');
  if(left===right)return 0;
  return left<right?-1:1;
};
export function pausedRecommendation(teams:readonly RecommendationTeam[]):PausedRecommendation|undefined{
  let selected:PausedRecommendation|undefined;
  let selectedAt:PauseMoment|undefined; // валидный момент паузы; undefined у запасного выбора
  for(const team of teams){
    for(const job of team.jobs){
      if(job.state!=='paused')continue;
      const moment=job.paused_since?parsePauseMoment(job.paused_since):undefined;
      // Отображение для человека использует миллисекунды; исходная строка
      // paused_since попадает в reason без потери точности.
      const reason=moment?
        'Самое долгое из известных ожиданий · пауза с '+job.paused_since:
        'Задача на паузе. Проверьте причину и решите, как продолжить работу.';
      const candidate:PausedRecommendation={jobId:job.id,teamTitle:team.title,jobTitle:job.title,reason};
      // Строго более ранняя валидная дата вытесняет текущий выбор; без неё
      // первый paused в порядке API остаётся запасным вариантом.
      if(!selected||(moment!==undefined&&(!selectedAt||comparePauseMoments(moment,selectedAt)<0))){
        selected=candidate;
        selectedAt=moment;
      }
    }
  }
  return selected;
}
export const labels:Record<string,string> = {
  assess:'Оценка улучшения',ready:'Локальный коммит',skipped:'Изменений не требуется',
  queued:'В очереди',merged:'Слито',stopped:'Остановлено',paused:'Пауза',plan:'Планирование',develop:'Разработка',
  check:'Запуск проверок',test:'Тестирование',critic:'Критика',publish:'Публикация',merge:'Слияние',done:'Готово'
};
function admissionLabel(reason:string,seconds?:number){
  const age=seconds===undefined?'':seconds<60?' '+seconds+' с':' '+Math.floor(seconds/60)+' мин';
  return 'В очереди'+age+' · '+reason;
}
export const label = (j:Pick<Summary,'state'|'stage'|'waiting_for'|'observation'>)=>
  j.state==='running'&&j.waiting_for?.reason==='resource'?
    'Ждёт освобождения '+j.waiting_for.path+' · задача #'+j.waiting_for.id.slice(0,6):
  j.state==='running'&&j.waiting_for?.reason==='capacity'?admissionLabel('лимит активных задач',j.waiting_for.seconds):
  j.state==='running'&&j.waiting_for?.reason==='ci'?admissionLabel('заняты проверки CI',j.waiting_for.seconds):
  j.state==='running'&&j.waiting_for?.reason==='review'?admissionLabel('заняты проверяющие',j.waiting_for.seconds):
  j.state==='running'&&j.stage==='check'&&j.waiting_for?
    (j.waiting_for.pr?'Ожидает слияния PR #'+j.waiting_for.pr:'В очереди за задачей #'+j.waiting_for.id.slice(0,6)):
  j.state==='merged'?'Слито · '+observed(j.observation):labels[j.state]??labels[j.stage]??j.stage;
export function column(stage:string){
  return ['plan','develop','check','test','critic','publish'].indexOf(
    stage==='assess'?'plan':stage==='merge'?'publish':stage);
}

// Only project data known at this revision. A later PR, file selection or
// approval must never appear when seeking backwards.
export function atFrame(j:Job,f:Frame):Job {
  const history=j.history.slice(0,f.history_len);
  const parts=f.parts ? history.filter(e=>e.parts).at(-1)?.parts??[] : [];
  return {
    id:j.id,team:j.team,title:j.title,rev:f.seq,state:f.state,stage:f.stage,iteration:f.iteration,
    timeline:j.timeline?.filter(e=>e.seq<=f.seq),
    project_memory:j.project_memory&&{
      inherited:j.project_memory.inherited,
      saved:j.project_memory.saved.filter(note=>note.seq<=f.seq)
    },
    lead_model:j.lead_model,developer_model:j.developer_model,improvement:j.improvement,history,pr:f.pr,url:f.pr?j.url:null,workers:f.workers,role_keys:j.role_keys,
    messages:history.filter(e=>e.role==='owner'&&e.kind!=='recommendation').map(e=>e.text),head:'',merged:'',files:[],
    adaptation:{parts,current:f.completed?.length??0,completed:f.completed,running:f.running,failed:f.failed,depends_on:f.depends_on,setbacks:0}
  };
}

export type Card = {counts?:string;signal?:Signal;session?:Session;consultation?:string;key:string;title:string;status:string;state:string;files:string[];invited:boolean;waitReason?:string;planned?:boolean};
export const baselineKey='tester#baseline';

export type TurnEvent = {job:string;role:string;signal:Signal};

// SSE can beat both the index and the ledger. Keep at most one cumulative
// sample per operation until the authoritative ledger takes over.
export class TurnFeed {
  pending=new Map<string,TurnEvent>();
  receive(j:Job,event:TurnEvent){
    const u=event.signal.usage;
    if(j.state!=='running'||event.job!==j.id||!u||j.usage?.ops.some(op=>op.id===u.id))return false;
    if((this.pending.get(u.id)?.signal.usage?.turns??0)>=u.turns)return false;
    this.pending.set(u.id,event);
    return true;
  }
  reconcile(j?:Job){
    for(const [id,event] of this.pending){
      if(j?.id!==event.job||j.state!=='running'||j.usage?.ops.some(op=>op.id===id))this.pending.delete(id);
    }
  }
  activity(j:Job,current?:Summary['activity']){
    const result={...current};
    for(const [role,s] of Object.entries(result)){
      if(s.usage&&j.usage?.ops.some(op=>op.id===s.usage!.id))delete result[role];
    }
    for(const {job,role,signal} of this.pending.values()){
      if(job!==j.id||j.state!=='running')continue;
      const prev=result[role];
      if(!prev||(prev.usage?.id===signal.usage?.id
        ? (prev.usage?.turns??0)<(signal.usage?.turns??0)
        : (prev.updated??'')<(signal.updated??'')))result[role]=signal;
    }
    return result;
  }
}

export function sessionCounts(s:Session){
  const turn=s.turns>s.setup.max_turns?'Лимит ходов '+s.setup.max_turns:'Ход '+s.turns+'/'+s.setup.max_turns;
  return (s.resumed?'Продолжение · ':'')+turn+' · вызовы '+s.tools.length;
}

export function roleCounts(ops:Operation[],key:string,stage:number,signal?:Signal){
  const calls=ops.filter(op=>op.name==='model'&&op.role===key&&matchesAssignment(key,stage,op.stage));
  const sessions=calls.flatMap(op=>op.session?[op.session]:[]);
  if(signal?.session&&!signal.usage)sessions.push(signal.session);
  if(!sessions.length)return {};
  const turns=sessions.reduce((n,s)=>n+s.turns,0);
  const tools=sessions.reduce((n,s)=>n+s.tools.length,0);
  const prefix=calls.some(op=>!op.session)?'Учтено':'Всего';
  const conversations=sessions.filter((s,i)=>i===0||!s.resumed).length;
  const total=prefix+' · сеансов '+conversations+' · ходов '+turns+' · вызовов '+tools;
  const now=signal?.session?'Сейчас · '+sessionCounts(signal.session):'';
  return {session:sessions.at(-1),counts:now&&sessions.length===1?now:[total,now].filter(Boolean).join(' · ')};
}

// Describe the assigned work, without exposing prompts or guessing model progress.
export function toolTrace(s:Session){
  return s.tools.map(t=>t.name+(t.ok===false?' ×':t.ok===null?' …':'')).join(' → ')||'Без вызовов инструментов';
}
export function incidentText(e:Incident){
  const action=e.kind==='tool_error'?
    ['Ошибка инструмента '+e.tool,e.file,e.reason??'Причина не сохранена в этом сеансе'].filter(Boolean).join(' · '):
    'Повтор запроса №'+e.number+(e.delay_ms==null?'':' · задержка '+e.delay_ms+' мс')+
      ' · '+(e.reason??'Причина не сохранена в этом сеансе');
  return 'Ход '+e.turn+' · '+action;
}

// Only the job timeline keeps safe relative paths. Rejoin by operation ID,
// without importing anything outside the selected replay checkpoint.
export function withSessionDetails(j:Job,report:NonNullable<Job['usage']>){
  const sessions=new Map<string,Session>();
  for(const frame of j.timeline??[])for(const op of frame.operations??[]){
    if(op.id&&op.session?.incidents?.length)sessions.set(op.id,op.session);
  }
  return {...report,ops:report.ops.map(op=>op.id&&sessions.has(op.id)?{...op,session:sessions.get(op.id)}:op)};
}

export function operationError(j:Job,op:Operation,time?:string){
  if(op.error&&op.error!=='Не удалось получить или проверить ответ модели')return op.error;
  // Older sessions recorded the cause only in the system log. A worker
  // checkpoint can be followed by a separate retry/pause without another call.
  const frames=j.timeline??[];
  // A legacy late receipt has no checkpoint. Timing alone cannot establish
  // whether the stop or a provider error interrupted the request.
  const last=frames.at(-1);
  if(j.state==='stopped'&&last?.state==='stopped'&&op.name==='model'&&op.seq==null&&time&&
      Date.parse(time)>=Date.parse(last.time))
    return 'Сеанс завершился после остановки задачи. Причина не сохранена';
  const i=frames.findIndex(f=>f.seq===op.seq);
  if(i>=0){
    const frame=frames[i],next=frames[i+1];
    const end=next&&!next.operations?.length&&next.from===frame.stage&&
      (next.kind==='retry'||next.state==='paused')?next:frame;
    const start=frames[i-1]?.history_len??(frame.kind==='start'?0:frame.history_len);
    for(const entry of j.history.slice(start,end.history_len)){
      if(entry.role!=='system'||!/^(Повтор этапа|Пауза) · /.test(entry.text))continue;
      const reason=entry.text.replace(/^(Повтор этапа|Пауза) · /,'');
      if(reason.startsWith(op.role+' — '))return reason.slice(op.role.length+3);
      if(!reason.includes(' — ')&&frame.operations?.filter(o=>!o.ok).length===1)return reason;
    }
  }
  if(op.name==='model'&&op.role==='tester#baseline')return 'Не удалось получить оценку входной проверки. Причина не сохранена';
  return op.error??'Причина не сохранена в этом сеансе';
}

// Use the measured operations as the journal. Never inject diagnostic rows into
// the conversation passed to the agents or change checkpoint history offsets.
export function jobJournal(j:Job,activity?:Summary['activity']){
  const entries:Log[]=[...j.history];
  const attempts=new Map<string,number>();
  const operations=j.usage?.ops??(j.timeline??[]).flatMap(f=>(f.operations??[]).map(o=>({
    ...o,seq:f.seq,time:f.time,stage:o.stage??f.from??f.stage,iteration:f.iteration
  })));
  function append(role:string,stage:string,iteration:number,session?:Session,error?:string,time?:string){
    const key=stage+'/'+role;
    const attempt=(attempts.get(key)??0)+1;
    attempts.set(key,attempt);
    const line=(time:string,text:string)=>entries.push({role,time,iteration,kind:'diagnostic',
      text:(labels[stage]??stage)+' · попытка '+attempt+' · '+text});
    for(const e of session?.incidents??[])line(e.time,incidentText(e));
    if(error&&time)line(time,(session?'Ход '+session.turns+' · ':'')+error);
  }
  for(const op of operations){
    if(op.name==='model')append(op.role,op.stage,op.iteration??0,op.session,
      op.ok?undefined:operationError(j,op,op.time),op.time);
    else if(!op.ok&&!(op.name==='check'&&op.stage==='develop'))entries.push({role:op.role,iteration:op.iteration??0,time:op.time,kind:'diagnostic',
      text:(labels[op.stage]??op.stage)+' · '+operationError(j,op)});
  }
  for(const [role,signal] of Object.entries(activity??{})){
    if(signal.session)append(role,j.stage,j.iteration,signal.session);
  }
  return entries.sort((a,b)=>Date.parse(a.time)-Date.parse(b.time));
}
export function liveDetail(signal?:Signal){
  const s=signal?.session;
  if(!s)return '';
  const tool=s.tools.at(-1);
  const action=tool?[tool.name,signal?.last_file,tool.ok===null?'…':tool.ok?'✓':'×'].filter(Boolean).join(' '):'';
  const retry=s.incidents?.filter(e=>e.kind==='retry').at(-1);
  const count=s.retries?'Повторы '+s.retries+(signal?.retry_limit?'/'+signal.retry_limit:''):'';
  const updated=signal?.updated?'Сигнал '+new Date(signal.updated).toLocaleTimeString('ru'):'';
  return [action,count,retry?.turn===s.turns?retry.reason:'',updated].filter(Boolean).join(' · ');
}
export function liveAction(c:Card,j:Job,signal?:Signal){
  if(j.state!=='running'||c.state!=='active'||(c.status!=='В работе'&&!(signal&&['↻ Повтор','Проверяет границы'].includes(c.status))))return c.status;
  if(signal){
    const tool=signal.session?.tools.at(-1);
    if(signal.phase==='retrying')return 'Повторяет запрос'+(signal.session?.retries?' №'+signal.session.retries:'');
    if(signal.phase==='tool'&&tool){
      const actions:Record<string,string[]>={read_file:['Читает файл','Прочитал файл'],edit:['Правит файл','Изменил файл'],write_file:['Записывает файл','Записал файл'],grep_search:['Ищет в коде','Проверил код'],glob:['Ищет файлы','Завершил поиск'],list_directory:['Смотрит каталог','Проверил каталог'],todo_write:['Обновляет план','Обновил план']};
      return tool.ok===false?'Сбой · '+tool.name:actions[tool.name]?.[tool.ok?1:0]??tool.name;
    }
    return {testing:'Проверяет черновик',waiting:c.consultation?'Ждёт ответа модели':'Ждёт ответа',generating:'Анализирует',answering:'Формирует ответ',tool:'Вызов инструмента'}[signal.phase];
  }
  if(c.key===baselineKey){
    const checked=j.timeline?.some(f=>f.operations?.some(o=>o.role===baselineKey&&o.name==='check'));
    return checked?'Сверяет результат':'Проверяет исходный код';
  }
  if(c.key==='check#diff')return 'Сверяет изменения';
  if(c.key==='check#project')return 'Проверяет проект';
  switch(c.key.split('#')[0]){
    case 'planner':return 'Исследует проект';
    case 'lead':return j.workers?.advisory?.[0]?.key==='lead'?'Меняет подход':j.workers?.consultation?.length?'Отвечает на вопрос':j.stage==='assess'?'Оценивает задачу':'Составляет план';
    case 'developer':return j.timeline?.some(f=>movement(f)==='rework')?'Дорабатывает код':'Готовит правки';
    case 'tester':return 'Сверяет критерии';
    case 'critic':return 'Проверяет решение';
    case 'github':return j.stage==='merge'?'Проверяет слияние':j.improvement&&!j.improvement.auto_merge?'Создаёт коммит':'Публикует PR';
    case 'system':return 'Проверяет проект';
    default:return c.status;
  }
}

// A numbered tester can participate in both recovery and acceptance.
export function matchesAssignment(key:string,i:number,stage?:string){
  return !key.startsWith('tester#')||key===baselineKey||!stage||column(stage)===i;
}

// Workers only describe an open question. The history survives the reply
// and is already limited to the selected checkpoint in replay.
export function cardEvents(j:Job,key:string,stage:number){
  return j.history.filter((e,i)=>{
    if(e.role!==key&&e.recipient!==key&&!(key==='lead'&&e.kind==='consultation'))return false;
    if(!key.startsWith('tester#')||key===baselineKey)return true;
    const frame=j.timeline?.find(f=>f.history_len>i);
    return matchesAssignment(key,stage,frame?.from??frame?.stage);
  });
}

function consultationLabel(j:Job,key:string,stage:number){
  const events=cardEvents(j,key,stage).filter(e=>e.kind==='consultation');
  const questions=events.filter(e=>e.role!=='lead').length;
  if(!questions)return;
  const label=(key==='lead'?'Обращений · ':'К руководителю · ')+questions;
  const last=events.at(-1)!;
  if(last.role!=='lead')return label;
  // Only the factory-generated increase prefix carries the exact old limits.
  const change=last.text.match(/\. Повышаю лимит для этого назначения — ((?:вызовы|ходы) \d+ → \d+(?:, ходы \d+ → \d+)?)\./);
  return label+' · '+(change?.[1]??(key==='lead'?'Ответ дан':'Ответ получен'));
}

export function latestAssignments(frames:Frame[]){
  for(let i=frames.length-1;i>=0;i--){
    const f=frames[i];
    if(f.stage==='develop'&&f.workers?.recovery?.some(w=>w.key!=='lead'))return i;
  }
  return -1;
}

// Older workers recorded even a failed development call as "rework".
export function movement(f?:Frame){
  if(f?.kind==='retry'||(f?.kind==='rework'&&f.from==='develop'&&f.stage==='develop'))return 'retry';
  if(f?.kind==='handoff'||f?.kind==='rework')return f.kind;
}

// A worker update can arrive with the return in the same live refresh.
// Keep the route highlighted during this correction, without replaying it.
export function correction(frames:Frame[]){
  for(let i=frames.length-1;i>=0;i--){
    const f=frames[i];
    if(f.state!=='running'||f.stage!=='develop')return;
    if(f.kind==='rework'&&['check','test','critic'].includes(f.from??''))return f;
    if(f.from!=='develop'||movement(f))return;
  }
}

// Older retries encoded a single assignment as developer#2.
export function assignmentView(j:Job):Job{
  const frames=j.timeline??[];
  const multiple=(workers?:Workers)=>(workers?.recovery?.filter(w=>w.key.startsWith('developer')).length??0)>1;
  if(!frames.some(f=>f.parts===1)||frames.some(f=>f.parts>1||multiple(f.workers))||
    (j.adaptation?.parts.length??0)>1||multiple(j.workers))return j;
  // Keep old call IDs in storage. The diagram, log and counters must agree on
  // a single display identity, including when seeking through the recording.
  const key=(id:string)=>id.replace(/^developer#\d+$/,'developer');
  const operation=<T extends Operation>(op:T)=>({...op,role:key(op.role)});
  const workers=(rows:Workers={}):Workers=>!rows.recovery?rows:{...rows,recovery:rows.recovery.map(w=>({
    ...w,key:key(w.key),title:key(w.key)==='developer'?'Разработчик':w.title,waiting_for:w.waiting_for?.map(key)
  }))};
  return {...j,workers:j.workers&&workers(j.workers),
    usage:j.usage&&{...j.usage,ops:j.usage.ops.map(operation)},
    timeline:frames.map(f=>({...f,workers:workers(f.workers),rework_to:f.rework_to?.map(key),
      operations:f.operations?.map(operation)})),
    history:j.history.map(e=>{
      let text=e.text;
      if(e.role==='system')text=text.replace(/developer#\d+ — /g,'Разработчик — ');
      if(e.role==='lead')text=text.replace(/^Разработчик \d+ · /,'Разработчик · ');
      return {...e,text,role:key(e.role)};
    })
  };
}

function recipientsFor(f:Frame){
  return f.rework_to?.length?f.rework_to.map(key=>f.parts===1&&key==='developer#2'?'developer':key):['lead'];
}

export function returnedToLead(frames:Frame[]){
  return frames.some(f=>movement(f)==='rework'&&recipientsFor(f).includes('lead'));
}

// A later developer assignment must not redirect the earlier review return.
export function reworkRoute(frames:Frame[]){
  const event=correction(frames);
  if(event)return {event,targets:recipientsFor(event),seq:event.seq};
}

export function movementTitle(rows:Card[][],j?:Job){
  const frame=j?.timeline?.at(-1);
  if(!frame)return '';
  if(frame.kind==='redirect')return 'Руководитель → '+(labels[frame.stage]??frame.stage);
  if(frame.kind==='consultation'){
    const event=j?.history.at(-1),key=event?.recipient??event?.role;
    const title=rows.flat().find(c=>c.key===key)?.title??'Исполнитель';
    return event?.recipient?'Руководитель → '+title:title+' → Руководитель';
  }
  const action=movement(frame);
  const back=reworkRoute(j?.timeline??[]);
  if(action==='rework'||back?.seq===frame.seq){
    // Automated checks used to log their result under the tester role.
    const origin=back?.event.from??frame.from??'';
    const rejected=rows[column(origin)]?.filter(c=>c.state==='returned').map(c=>c.title);
    const recipients=rows.slice(0,2).flat().filter(c=>back?.targets.includes(c.key));
    return (rejected?.join(', ')||labels[origin]||'Проверка')+' → '+
      (recipients.map(c=>c.title).join(', ')||'Разработка');
  }
  const role=j?.history.at(-1)?.role;
  const actor=role==='system'&&action==='retry'?
    rows[column(frame.stage)]?.filter(c=>c.state==='failed').map(c=>c.title).join(', '):
    rows.flat().find(c=>c.key===role)?.title;
  if(action==='retry')return '↻ Повтор'+(actor?' · '+actor:'');
  if(action==='handoff'&&role==='lead'){
    const owners=rows[1].filter((c,i)=>(!c.state||c.state==='active')&&
      !j?.adaptation?.depends_on?.[i]?.some(n=>!j.adaptation?.completed?.includes(n-1)));
    return 'Руководитель → '+(owners.map(c=>c.title).join(', ')||'Разработка');
  }
  if(action==='handoff')return 'Руководитель → '+(actor??'Специалист');
  return '';
}

// The planner reports back to the lead and never assigns developers.
export function planRoute<T extends {key?:string}>(nodes:T[]){
  return {
    links:nodes.slice(1).map(to=>({from:nodes[0],to})),
    outgoing:nodes.filter(node=>node.key!=='planner#lead').slice(-1)
  };
}
// R41: причина паузы — текст последней видимой записи истории без пробелов
// по краям. Запись «Пауза · …» отдаёт только свою причину, а префикс
// «Повтор этапа · …» сохраняется. Символы считаются по кодовым точкам,
// длинную причину сокращаем до 159 символов с многоточием.
function pauseReason(j?:Job){
  const text=j?.history.at(-1)?.text?.trim()??'';
  const reason=text.replace(/^Пауза · ?/,'').trim();
  const chars=[...reason];
  return chars.length>160?chars.slice(0,159).join('')+'…':reason;
}
export function graph(roles:string[],j?:Job):Card[][] {
  const a=j?.adaptation, parts=a?.parts??[];
  const frame=j?.timeline?.at(-1);
  const returning=movement(frame)==='rework'&&j?.state==='running';
  const recipients=returning&&frame?recipientsFor(frame):undefined;
  const revisions=j?.stage==='develop'?j.workers?.revision:undefined;
  const revision=revisions?.find(w=>w.key==='lead');
  const boundary=revisions?.find(w=>w.key==='tester');
  const active=!j?-1:['merged','ready'].includes(j.state)?6:column(j.stage);
  function card(i:number,key:string,title:string,files:string[]=[],worker?:string):Card {
    let status=j?'Ожидает':'По плану',state='';
    if(i<active||worker==='passed'||(j?.state==='skipped'&&i===0)){
      state='passed';status='✓ Готово';
    }else if(j&&i===active&&j.state!=='running'){
      state='hold';status=label(j);
    }else if(worker==='failed'){
      state='failed';status='! Ошибка';
    }else if(j&&i===active&&worker!=='waiting'){
      state='active';status='В работе';
    }
    const recipient=recipients?.length?i<=1&&recipients.includes(key):i===1&&(!state||state==='active');
    if(returning&&recipient){
      state='hold';status='↶ На доработку';
    }
    return {key,title,status,state,files,invited:key.startsWith('guest#')||key.startsWith('developer#')&&key!=='developer#1'};
  }
  const baseline=j?.workers?.reproduce?.find(w=>w.key===baselineKey);
  const baselineEvents=j?.history?.filter(e=>e.role===baselineKey)??[];
  const assigned=!!baseline||baselineEvents.length>0;
  const plan=[card(0,'lead','Руководитель',[],assigned?'passed':undefined)];
  const plannerKey='planner#lead';
  const planning=j?.state==='running'&&j.stage==='plan'&&!!j.activity?.[plannerKey];
  const lastPlan=j?.usage?.ops.filter(op=>op.role===plannerKey).at(-1)
    ??j?.timeline?.flatMap(f=>f.operations??[]).filter(op=>op.role===plannerKey).at(-1);
  if(planning||lastPlan||j?.history.some(e=>e.role===plannerKey)){
    const failed=!planning&&lastPlan?.ok===false;
    if(planning||failed&&active===0&&!j?.activity?.lead&&j?.state==='running'){
      Object.assign(plan[0],{state:'',status:'Ожидает',waitReason:planning?'Ждёт планировщика':'План не получен'});
    }
    plan.push({...card(0,plannerKey,'Планировщик'),invited:true,
      state:planning?'active':failed?'failed':'passed',
      status:planning?'Исследует проект':failed?'Ошибка планирования':'План передан'});
  }
  if(revision){
    plan[0]=card(1,'lead','Руководитель',[],revision.status);
    if(plan[0].state==='active')plan[0].status='Разбирает замечания';
  }
  if(assigned){
    // После очистки workers назначение и завершение остаются в журнале.
    const status=baseline?.status??(baselineEvents.length>1||j?.stage!=='plan'?'passed':'running');
    plan.push(card(0,baselineKey,'Входная проверка',[],status));
  }
  const developers=parts.length?parts.map((files,i)=>{
    const n=i+1;
    const passed=a?.completed?.includes(i)||(!a?.completed?.length&&i<(a?.current??0));
    const status=passed?'passed':a?.failed?.includes(i)?'failed':a?.running?.includes(i)?'running':'waiting';
    return parts.length===1?card(1,'developer','Разработчик',files,status):
      card(1,'developer#'+n,'Разработчик '+n,files,status);
  }):[card(1,'developer','Разработчик',j?.files,returning||revision||boundary?'waiting':undefined)];
  // Recovery takes place during development. Do not mark the later test
  // or approval stages complete when a temporary specialist participates.
  const recovery=j?.stage==='develop'?j.workers?.recovery:undefined;
  const solo=parts.length<=1;
  const writers=recovery?.filter(w=>w.key.split('#')[0]==='developer')??[];
  // A recovery assignment supersedes the solo card, including a failed legacy retry.
  if(solo&&recovery?.length)developers.length=0;
  const last=j?.history.at(-1);
  const nextRound=last?.kind==='retry'?last.round:undefined;
  const waitingFor=(ids:number[])=>'Ждёт '+(ids.length===1?'разработчика ':'разработчиков ')+ids.map(n=>'№'+n).join(', ');
  if(j?.state==='running'){
    developers.forEach((c,i)=>{
      if(c.state)return;
      const parents=a?.depends_on?.[i]?.filter(n=>!a.completed?.includes(n-1))??[];
      if(active===0)c.waitReason=assigned?'Ждёт входной проверки':'Ждёт плана';
      else if(boundary)c.waitReason='Ждёт проверки границ';
      else if(nextRound)c.waitReason='До раунда '+nextRound;
      else if(revision||recipients?.includes('lead')||recovery?.some(w=>w.key==='lead'&&w.status==='running'))c.waitReason='Ждёт решения руководителя';
      else if(recovery?.length){
        const owners=recovery.filter(w=>w.key.startsWith('developer#')&&w.files?.some(p=>c.files.includes(p)));
        c.waitReason=owners.length?'Передано '+owners.map(w=>'№'+w.key.split('#')[1]).join(', '):'Нет назначения в этой попытке';
      }else if(parents.length)c.waitReason=waitingFor(parents);
      else c.waitReason='В очереди на запуск';
    });
  }
  for(const w of recovery??[]){
    const soleWriter=solo&&writers.length===1&&w===writers[0];
    const item=card(1,w.key,soleWriter?'Разработчик':w.title,w.files,w.status);
    if((w.status==='waiting'&&!item.state)||w.status==='blocked'){
      const pending=(w.waiting_for??[]).filter(key=>!recovery?.some(r=>r.key===key&&['passed','unchanged'].includes(r.status)));
      const single=pending.length===1&&(pending[0]==='developer'||solo&&writers.length===1);
      const ids=pending.map(key=>Number(key.split('#')[1]));
      if(w.status==='blocked'){
        item.state='hold';
        const waiting=single?'разработчика':ids.map(n=>'№'+n).join(', ');
        item.status=pending.length?'Нет результата от '+waiting:'Зависимость не готова';
      }else if(single)item.waitReason='Ждёт разработчика';
      else item.waitReason=ids.length?waitingFor(ids):'В очереди на запуск';
    }
    if(w.status==='failed'){
      const message=j?.history.filter(e=>e.role===w.key).at(-1)?.text;
      item.state='failed';
      item.status=message==='Есть замечания'?'Есть замечания':
        message==='Модель специалиста недоступна'?'Модель недоступна':
        message==='Некорректный ответ специалиста'?'Некорректный ответ':'Ошибка';
    }
    if(w.status==='unchanged'){item.state='hold';item.status='Без правок'}
    if(w.key==='lead'){
      Object.assign(plan[0],item,{status:item.state==='active'?'Пересматривает план':item.status});
      if(nextRound&&j?.state==='running')Object.assign(plan[0],{state:'hold',status:'До раунда '+nextRound});
      continue;
    }
    item.invited=!soleWriter;
    const at=developers.findIndex(c=>c.key===w.key);
    if(at<0)developers.push(item);
    else developers[at]=item;
  }
  if(!developers.length)developers.push({...card(1,'developer','Разработчик',j?.files,'waiting'),
    waitReason:j?.state==='running'?'Ждёт решения руководителя':undefined});
  if(movement(j?.timeline?.at(-1))==='retry'&&active===1){
    for(const c of [...developers,...plan]){
      const assigned=last?.role===c.key;
      if((c.state==='active'||c.state==='failed')&&(!recovery?.length||assigned))c.status='↻ Повтор';
      if(assigned&&nextRound&&c.key==='lead')c.status='↻ До раунда '+nextRound;
    }
  }
  function workers(stage:string,fallback:Card[]){
    const list=j?.workers?.[stage];
    if(list?.length)return list.map((w,i)=>card(column(stage),w.key,w.title,
      w.key.startsWith('tester#')?parts[i]:[],w.status));
    if(!j||column(stage)<=active||j.timeline?.at(-1)?.kind==='rework'&&j.timeline.at(-1)?.from===stage)return fallback;
    const titles:Record<string,string>={system:'Тесты CI'};
    return fallback.map(c=>({...c,planned:true,title:titles[c.key]??c.title}));
  }
  const reviewers=roles.filter(k=>!['lead','developer','tester'].includes(k))
    .map(k=>card(4,k,k==='critic'?'Критик':k));
  a?.specialists?.forEach((guest,i)=>reviewers.push(card(4,'guest#'+(i+1),guest.title)));
  const localCommit=j?.improvement&&!j.improvement.auto_merge;
  const merged=j?.state==='merged'&&!localCommit;
  const result=localCommit?'Локальный коммит':
    merged?(j?.pr?'GitHub · PR #'+j.pr+' · Слито':'GitHub · Слито'):
    j?.pr?'GitHub · PR #'+j.pr:'GitHub · PR';
  const rows=[plan,developers,
    workers('check',[card(2,'system','Общие проверки')]),
    workers('test',[card(3,'tester','Тестировщик')]),
    workers('critic',reviewers),[card(5,'github',result)]];
  const advisory=j?.state==='running'?j.workers?.advisory?.[0]:undefined;
  if(advisory){
    const choosing=advisory.key==='lead';
    Object.assign(plan[0],{state:choosing?'active':'hold',status:choosing?'Меняет подход':'Ждёт рекомендацию'});
    for(const c of rows[active]??[])if(c.state!=='passed')Object.assign(c,{state:'',status:'Ожидает',waitReason:'Ждёт разбора'});
  }
  const invitation=j?.history.map(e=>e.kind).lastIndexOf('strategy_selected')??-1;
  if(j&&invitation>=0){
    const after=j.history.slice(invitation+1);
    const answered=after.some(e=>e.kind==='specialist_advice');
    const fallback=after.some(e=>e.kind==='strategy_fallback');
    const running=advisory?.key==='advisor#recovery';
    plan.push({...card(1,'advisor#recovery',j.history[invitation].title??'Специалист'),invited:true,
      state:running?'active':answered?'passed':'hold',
      status:running?'Разбирает проблему':answered?'Совет передан':fallback?'Лимит ходов. Продолжаем по плану руководителя':'Разбор прерван'});
  }
  if(boundary){
    const tester=card(1,'tester','Тестировщик',[],boundary.status);
    if(tester.state==='active')tester.status='Проверяет границы';
    rows[3]=[tester];
  }
  if(merged)rows[5][0].status=observed(j?.observation);
  const requester=j?.workers?.consultation?.[0]?.requester;
  if(requester&&j?.state==='running'){
    Object.assign(plan[0],{state:'active',status:'В работе'});
    const waiting=rows[active]?.find(c=>c.key===requester);
    if(waiting)Object.assign(waiting,{state:'hold',status:'Ждёт руководителя',waitReason:undefined});
  }
  const gate=['','','Ждёт правок','Ждёт общих проверок','Ждёт тестирования','Ждёт одобрения'];
  rows.forEach((row,i)=>row.forEach(c=>{
    if(j)c.consultation=consultationLabel(j,c.key,i);
    if(c.state||!j)return;
    if(j.state!=='running')c.waitReason=label(j);
    else if(i>=2&&!c.waitReason)c.waitReason=i===active?'В очереди на запуск':gate[i];
  }));
  // Пауза держит статус на карточке текущего этапа, а причину показывает
  // только в его ряду, не помечая работу активной и не перенося её дальше.
  if(j?.state==='paused'){
    const reason=pauseReason(j);
    const wait=reason?'Пауза · '+reason:'Пауза';
    rows[column(j.stage)]?.forEach(c=>{
      if(c.state==='hold'&&c.status==='Пауза')c.waitReason=wait;
    });
  }
  return rows;
}

export function transition(f:Frame){
  const from=column(f.from??''), to=column(f.stage);
  if(from<0||to<0||f.kind==='snapshot'||f.state!=='running')return;
  if(movement(f)==='rework'&&to===1)return {from,to:recipientsFor(f).includes('lead')?0:1,kind:'rework'};
  if(to===from+1)return {from,to,kind:f.kind==='experience'?'experience':'forward'};
}

// SSE may coalesce a handoff and several worker updates. Animate it only if
// the displayed source and destination still match the recorded transition.
export function liveHandoff(events:Frame[],previous?:number){
  const pos=events.findIndex(e=>e.seq===previous);
  if(pos<0)return;
  const changes=events.slice(pos+1);
  const last=changes.at(-1);
  if(last?.state!=='running')return;
  const moves=changes.filter(e=>e.stage!==e.from||e.kind==='rework');
  const move=moves[0];
  if(moves.length===1&&move.from===events[pos].stage&&move.stage===last.stage&&transition(move))return move;
}

// Preserve the individual roles for inspection. Only the layout groups them.
export function phase(stageIndex:number){
  return stageIndex<2?stageIndex:stageIndex<5?2:3;
}

// Rework clears workers in the runtime. Keep the rejecting check visible for
// this one handoff, using only the preceding checkpoint of the same attempt.
export function handoffRows(roles:string[],j?:Job){
  const rows=graph(roles,j);
  const event=j?.timeline?.at(-1),prev=j?.timeline?.at(-2);
  if(!j||event?.kind!=='rework'||!event.from)return rows;
  const origin=column(event.from);
  if(origin<2)return rows;
  if(prev&&prev.stage===event.from&&prev.iteration===event.iteration){
    const previous=graph(roles,atFrame(j,prev));
    for(let i=2;i<=origin;i++)rows[i]=previous[i];
  }
  const rejected=rows[origin].filter(c=>c.state==='failed');
  const role=j.history.at(-1)?.role;
  for(const c of rows[origin]){
    if(rejected.length?rejected.includes(c):rows[origin].length===1||c.key===role){
      c.state='returned';c.status='На доработку';
      c.planned=false;delete c.waitReason;
    }else if(c.state==='active'){
      c.state='';c.status='Ожидает';c.waitReason='Ждёт доработки';
    }
  }
  return rows;
}

// Keep stage indices stable for the inspector and replay. Recovery checks
// belong to development, but occupy their own column in the drawing.
type Lane = {title:string;cards:Card[]};
export type Link = {from:string;to:string};
export function assignmentChains(cards:Card[],j?:Job){
  // While the lead is replanning, the original parts are still visible.
  // Keep their planned routes until a replacement assignment actually exists.
  const team=j?.stage==='develop'?j.workers?.recovery:undefined;
  const recovery=team?.some(w=>w.key!=='lead')?team:undefined;
  const missing=new Set<string>();
  const assigned=new Map(recovery?.map(w=>[w.key,w]));
  const writers=cards.filter(c=>c.key.split('#')[0]==='developer');
  const checks=cards.filter(c=>!writers.includes(c));
  const links:Link[]=[];
  const lanes:Lane[]=[];
  const parts=j?.adaptation;
  const sources=new Map<string,string[]>();
  for(const [i,c] of cards.entries()){
    if(recovery?.length&&!assigned.has(c.key))continue;
    const parents=recovery?.length?assigned.get(c.key)?.waiting_for??[]:
      (parts?.depends_on?.[i]??[]).map(n=>writers[n-1]?.key);
    // Keep an explicit empty list distinct from a missing writer. Never
    // attach a failed previous assignment to an unrelated current part.
    const valid=parents.filter(p=>p&&p!==c.key&&writers.some(w=>w.key===p)&&(!recovery?.length||assigned.has(p)));
    if(valid.length<parents.length)missing.add(c.key);
    sources.set(c.key,valid);
  }
  let remaining=writers;
  while(remaining.length){
    const ready=remaining.filter(c=>!sources.get(c.key)?.some(key=>remaining.some(p=>p.key===key)));
    // Old, malformed recordings must not hang the studio.
    if(!ready.length){
      lanes.push({title:'Разработка',cards:remaining});
      break;
    }
    lanes.push({title:'Разработка',cards:ready});
    remaining=remaining.filter(c=>!ready.includes(c));
  }
  if(checks.length){
    // Put checks with the same authors next to one another.
    const rank=(c:Card)=>{
      const ids=sources.get(c.key)??[];
      return ids.length?ids.reduce((sum,key)=>sum+writers.findIndex(w=>w.key===key),0)/ids.length:-1;
    };
    lanes.push({title:'Проверка файлов',cards:checks.sort((a,b)=>rank(a)-rank(b))});
  }
  for(const [key,parents] of sources){
    if(!parents.length&&!missing.has(key)){
      if(writers.some(c=>c.key===key))links.push({from:'plan',to:key});
      else if(assigned.get(key)?.waiting_for)links.push({from:'snapshot',to:key});
    }
    for(const parent of parents)links.push({from:parent,to:key});
    if(![...sources.values()].some(list=>list.includes(key)))links.push({from:key,to:'acceptance'});
  }
  const snapshot=links.some(l=>l.from==='snapshot');
  if(snapshot&&!writers.length)lanes.unshift({title:'Исходные данные',cards:[]});
  return {lanes,links,snapshot};
}


export function ruleDetails(j?:Job){
  const origin=j?.adaptation?.rule_origin;
  if(!j||!origin)return;
  const version=j.adaptation?.learning_version;
  return {
    version:version?'Версия '+version+' · оценка №'+origin.evaluation:'Снимок '+origin.revision,
    scope:'Команда '+j.team.slice(0,8)+' · '+(j.project??j.target?.repository??'основной проект')+' · область '+origin.scope,
    basis:version?'Согласованное правило действует до замены или отката.':'Подсказка из последних 20 слияний обновляется при новом слиянии.',
    sources:origin.sources,
    paths:j.adaptation?.experience?.learned??[],
    status:'fabric factory-learning '+j.id+' status',
    cancel:'fabric factory-learning '+j.id+(version?' rollback 0':' pause')+' --rev N'
  };
}

// A replan can change every field on the current job. Only use the evidence
// attached to the event, even when viewing the complete job after merge.
export function findingDetails(entry:Log):string[]{
  const f=entry.finding;
  if(!f)return entry.kind==='rework'?['Версия кода и критерии при возврате не записаны.']:[];
  return [
    'Этап · '+(labels[f.stage]??f.stage)+' · итерация '+entry.iteration,
    'База · '+(f.base||'не записана'),
    'Дерево Git · '+f.tree,
    'Версия проверки · '+(f.evaluator||'не записана'),
    'Файлы плана · '+(f.files.join(', ')||'не записаны'),
    'Архитектурное решение · привязка отсутствует',
    ...f.criteria.length?f.criteria.map(c=>'Критерий №'+c.number+' · '+c.text):['Номера отклонённых критериев не записаны.']
  ];
}

export function tune(j:Pick<Job,'history'|'observations'|'tuning'>):string[]{
  const reports:string[]=[];
  if(j.tuning){
    const t=j.tuning;
    reports.push('Разбор версии '+t.revision+' · '+new Date(t.at*1000).toLocaleString('ru')+'. Только рекомендации.');
    if(t.incomplete)reports.push('Журнал неполный. Для проверки причин нужны исходные данные.');
    if(t.reversed)reports.push('Возможные ложные остановки · '+t.reversed+'. Тот же проверяющий затем принял те же критерии на том же дереве. Повторите проверку в исходном окружении перед изменением правил.');
    for(const [role,count] of Object.entries(t.questions))reports.push('Уточнения у руководителя · '+role+' · '+count+'. Сверьте назначение, доступные инструменты и лимиты. Проверьте предложение на других задачах до применения.');
    if(t.incident&&!j.observations?.some(e=>e.outcome==='incident'))reports.push('Есть инцидент за пределами последних наблюдений. Проверьте журнал поставки.');
  }
  const examples=new Map<string,Set<string>>();
  let missing=0;
  for(const entry of j.history){
    if(entry.kind!=='rework')continue;
    const f=entry.finding;
    if(!f?.criteria.length){missing++;continue}
    for(const c of f.criteria){
      const ids=examples.get(c.text)??new Set<string>();
      ids.add(f.tree);
      examples.set(c.text,ids);
    }
  }
  for(const [text,ids] of examples){
    if(ids.size>=2)reports.push('Отклонено разных версий по одному критерию · '+ids.size+' ('+[...ids].map(id=>id.slice(0,8)).join(', ')+'). Проверьте, можно ли раньше ловить ошибку автоматическим тестом. Сравните с исправленной версией и независимыми примерами. Критерий · '+text);
  }
  if(missing)reports.push('Без точной связи с критерием · '+missing+'. Эти возвраты исключены из сравнения.');
  for(const event of j.observations??[]){
    if(event.outcome==='incident')reports.push('Инцидент · '+event.environment+' · '+event.receipt+'. Проверьте, воспроизводится ли сбой на принятой версии и почему его пропустили проверки.');
  }
  if(!j.observations?.length&&!j.tuning?.incident)reports.push('Данных о работе после слияния нет.');
  return reports;
}
