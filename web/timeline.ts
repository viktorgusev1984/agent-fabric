// Pure projection shared by the live view and read-only replay.
export type Worker = {key:string;title:string;status:string;files?:string[];waiting_for?:string[]};
export type Log = {parts?:string[][];role:string;text:string;iteration:number;time:string;kind?:string;round?:number};
type Workers = Record<string,Worker[]>;
type Batch = {completed?:number[];running?:number[];failed?:number[];depends_on?:number[][]};
export type Operation = {
  input_tokens?:number|null;cached_tokens?:number|null;output_tokens?:number|null;cpu_us?:number|null;stage?:string;rework?:boolean;
  role:string;name:string;elapsed_us:number;tokens:number|null;cost_micros:number|null;ok:boolean;
};
export type Frame = Batch & {
  operations?:Operation[];
  seq:number;time:string;from:string|null;stage:string;state:string;iteration:number;
  kind:string;history_len:number;parts:number;pr:number|null;workers:Workers;
};
export type Summary = {id:string;measurements?:number;project?:string;state:string;stage:string;title:string;rev:number};
export type Job = Summary & {
  lead_model?:string;
  target?:{repository:string;base:string};
  usage?:import('./metrics.js').Report;
  improvement?:{source:string;auto_merge:boolean};head:string;patch?:string;messages:string[];
  adaptation?:Batch & {strong_parts?:number[];current:number;parts:string[][];setbacks:number};
  team:string;iteration:number;history:Log[];url:string|null;pr:number|null;merged:string;
  files:string[];workers?:Workers;timeline?:Frame[];role_keys?:string[];
};
export const labels:Record<string,string> = {
  assess:'Оценка улучшения',ready:'Локальный коммит',skipped:'Изменений не требуется',
  merged:'Слито',stopped:'Остановлено',paused:'Пауза',plan:'Планирование',develop:'Разработка',
  check:'Запуск проверок',test:'Тестирование',critic:'Критика',publish:'Публикация',merge:'Слияние',done:'Готово'
};
export const label = (j:Pick<Summary,'state'|'stage'>)=>labels[j.state]??labels[j.stage]??j.stage;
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
    lead_model:j.lead_model,improvement:j.improvement,history,pr:f.pr,url:f.pr?j.url:null,workers:f.workers,role_keys:j.role_keys,
    messages:history.filter(e=>e.role==='owner').map(e=>e.text),head:'',merged:'',files:[],
    adaptation:{parts,current:f.completed?.length??0,completed:f.completed,running:f.running,failed:f.failed,depends_on:f.depends_on,setbacks:0}
  };
}

export type Card = {key:string;title:string;status:string;state:string;files:string[];invited:boolean;waitReason?:string};
export const baselineKey='tester#baseline';

// Older workers recorded even a failed development call as "rework".
export function movement(f?:Frame){
  if(f?.kind==='retry'||(f?.kind==='rework'&&f.from==='develop'&&f.stage==='develop'))return 'retry';
  if(f?.kind==='handoff'||f?.kind==='rework')return f.kind;
}

export function movementTitle(rows:Card[][],j?:Job){
  const frame=j?.timeline?.at(-1);
  if(!frame)return '';
  const action=movement(frame);
  if(action==='rework'){
    // Automated checks used to log their result under the tester role.
    const origin=frame.from??'';
    const rejected=rows[column(origin)]?.filter(c=>c.state==='returned').map(c=>c.title);
    return (rejected?.join(', ')||labels[origin]||'Проверка')+' → Разработка';
  }
  const role=j?.history.at(-1)?.role;
  const actor=role==='system'&&action==='retry'?
    rows[column(frame.stage)]?.filter(c=>c.state==='failed').map(c=>c.title).join(', '):
    rows.flat().find(c=>c.key===role)?.title;
  if(action==='retry')return '↻ Повтор'+(actor?' · '+actor:'');
  if(action==='handoff')return 'Руководитель → '+(actor??'Специалист');
  return '';
}

// Узлы планирования последовательны. Только последний связан с разработчиками.
export function planRoute<T>(nodes:T[]){
  return {
    links:nodes.slice(1).map((to,i)=>({from:nodes[i],to})),
    outgoing:nodes.slice(-1)
  };
}
export function graph(roles:string[],j?:Job):Card[][] {
  const a=j?.adaptation, parts=a?.parts??[];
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
    if(i===1&&(!state||state==='active')&&movement(j?.timeline?.at(-1))==='rework'){
      state='hold';status='↶ На доработку';
    }
    return {key,title,status,state,files,invited:key.startsWith('developer#')&&key!=='developer#1'};
  }
  const baseline=j?.workers?.reproduce?.find(w=>w.key===baselineKey);
  const baselineEvents=j?.history?.filter(e=>e.role===baselineKey)??[];
  const assigned=!!baseline||baselineEvents.length>0;
  const plan=[card(0,'lead','Руководитель',[],assigned?'passed':undefined)];
  if(assigned){
    // После очистки workers назначение и завершение остаются в журнале.
    const status=baseline?.status??(baselineEvents.length>1||j?.stage!=='plan'?'passed':'running');
    plan.push(card(0,baselineKey,'Входная проверка',[],status));
  }
  const developers=parts.length?parts.map((files,i)=>{
    const n=parts.length===1?2:i+1;
    const passed=a?.completed?.includes(i)||(!a?.completed?.length&&i<(a?.current??0));
    const status=passed?'passed':a?.failed?.includes(i)?'failed':a?.running?.includes(i)?'running':'waiting';
    return card(1,'developer#'+n,'Разработчик '+n,files,status);
  }):[card(1,'developer','Разработчик',j?.files)];
  // Recovery takes place during development. Do not mark the later test
  // or approval stages complete when a temporary specialist participates.
  const recovery=j?.stage==='develop'?j.workers?.recovery:undefined;
  const last=j?.history.at(-1);
  const nextRound=last?.kind==='retry'?last.round:undefined;
  const waitingFor=(ids:number[])=>'Ждёт '+(ids.length===1?'разработчика ':'разработчиков ')+ids.map(n=>'№'+n).join(', ');
  if(j?.state==='running'){
    developers.forEach((c,i)=>{
      if(c.state)return;
      const parents=a?.depends_on?.[i]?.filter(n=>!a.completed?.includes(n-1))??[];
      if(active===0)c.waitReason=assigned?'Ждёт входной проверки':'Ждёт плана';
      else if(nextRound)c.waitReason='До раунда '+nextRound;
      else if(recovery?.some(w=>w.key==='lead'&&w.status==='running'))c.waitReason='Ждёт решения руководителя';
      else if(recovery?.length){
        const owners=recovery.filter(w=>w.key.startsWith('developer#')&&w.files?.some(p=>c.files.includes(p)));
        c.waitReason=owners.length?'Передано '+owners.map(w=>'№'+w.key.split('#')[1]).join(', '):'Нет назначения в этой попытке';
      }else if(parents.length)c.waitReason=waitingFor(parents);
      else c.waitReason='В очереди на запуск';
    });
  }
  for(const w of recovery??[]){
    const item=card(1,w.key,w.title,w.files,w.status);
    if((w.status==='waiting'&&!item.state)||w.status==='blocked'){
      const pending=(w.waiting_for??[]).filter(key=>!recovery?.some(r=>r.key===key&&['passed','unchanged'].includes(r.status)))
        .map(key=>Number(key.split('#')[1]));
      if(w.status==='blocked'){
        item.state='hold';
        item.status=pending.length?'Нет результата от '+pending.map(n=>'№'+n).join(', '):'Зависимость не готова';
      }else item.waitReason=pending.length?waitingFor(pending):'В очереди на запуск';
    }
    if(w.status==='failed'){item.state='failed';item.status='! Ошибка'}
    if(w.status==='unchanged'){item.state='hold';item.status='Без правок'}
    if(w.key==='lead'){
      Object.assign(plan[0],item,{status:item.state==='active'?'Пересматривает план':item.status});
      if(nextRound&&j?.state==='running')Object.assign(plan[0],{state:'hold',status:'До раунда '+nextRound});
      continue;
    }
    item.invited=true;
    const at=developers.findIndex(c=>c.key===w.key);
    if(at<0)developers.push(item);
    else developers[at]=item;
  }
  if(recovery?.length&&!parts.length)developers.shift();
  if(!developers.length)developers.push({...card(1,'developer','Разработчик',j?.files,'waiting'),
    waitReason:j?.state==='running'?'Ждёт решения руководителя':undefined});
  if(movement(j?.timeline?.at(-1))==='retry'&&active===1){
    for(const c of [...developers,...plan]){
      if((c.state==='active'&&(!recovery||last?.role===c.key))||(!recovery&&c.state==='failed'))c.status='↻ Повтор';
    }
  }
  function workers(stage:string,fallback:Card[]){
    const list=j?.workers?.[stage];
    return list?.length?list.map((w,i)=>card(column(stage),w.key,w.title,
      w.key.startsWith('tester#')?parts[i]:[],w.status)):fallback;
  }
  const reviewers=roles.filter(k=>!['lead','developer','tester'].includes(k))
    .map(k=>card(4,k,k==='critic'?'Критик':k));
  const result=j?.improvement&&!j.improvement.auto_merge?'Локальный коммит':j?.pr?'GitHub · PR #'+j.pr:'GitHub · PR';
  const rows=[plan,developers,
    workers('check',[card(2,'system','Общие проверки')]),
    workers('test',[card(3,'tester','Тестировщик')]),
    workers('critic',reviewers),[card(5,'github',result)]];
  const gate=['','','Ждёт правок','Ждёт общих проверок','Ждёт тестирования','Ждёт одобрения'];
  rows.forEach((row,i)=>row.forEach(c=>{
    if(c.state||!j)return;
    if(j.state!=='running')c.waitReason=label(j);
    else if(i>=2)c.waitReason=i===active?'В очереди на запуск':gate[i];
  }));
  return rows;
}

export function transition(f:Frame){
  const from=column(f.from??''), to=column(f.stage);
  if(from<0||to<0||f.kind==='snapshot'||f.state!=='running')return;
  if(movement(f)==='rework'&&to===1)return {from,to,kind:'rework'};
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
    }else if(c.state==='active'){
      c.state='';c.status='Ожидает';c.waitReason='Ждёт доработки';
    }
  }
  return rows;
}
