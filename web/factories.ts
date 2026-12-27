type Summary={id:string;state:string;stage:string;title:string;rev:number};
type Experience={learned:string[];samples:number;saved:number;reviewed:number};
type Job=Summary & {improvement?:{source:string;auto_merge:boolean};head:string;patch?:string;messages:string[];adaptation?:{current:number;completed?:number[];running?:number[];failed?:number[];parts:string[][];setbacks:number};team:string;iteration:number;history:{parts?:string[][];role:string;text:string;iteration:number;time:string}[];url:string|null;pr:number;merged:string;files:string[];workers?:Record<string,{key:string;title:string;status:string}[]>};
type Team={experience?:Experience;id:string;repository:string;base:string;title:string;source:{name:string;revision:number}|null;roles:Record<string,string>;model:{model:string};jobs:Summary[];improvements?:Summary[]};
type Index={target:{repository:string;base:string;paths:string[]}|null;teams:Team[]};
const el=(id:string)=>document.getElementById(id)!;
const select=(id:string)=>el(id) as HTMLSelectElement;
const input=(id:string)=>el(id) as HTMLTextAreaElement;
const names:Record<string,string>={lead:'Руководитель',tester:'Тестировщик',developer:'Разработчик',critic:'Критик',owner:'Вы',github:'GitHub',system:'Система'};
const labels:Record<string,string>={assess:'Оценка улучшения',ready:'Локальный коммит',skipped:'Изменений не требуется',merged:'Слито',stopped:'Остановлено',paused:'Пауза',plan:'Планирование',develop:'Разработка',check:'Запуск проверок',test:'Тестирование',critic:'Критика',publish:'Публикация',merge:'Слияние',done:'Готово'};
const label=(j:Summary)=>labels[j.state]??labels[j.stage];
let job:Job|undefined,team:Team|undefined,creating=false,busy=false,epoch=0,expanded=false,diagramAnchor:ChildNode|null=null,lastFocus:HTMLElement|null=null,lastScrollY=0;
function node(tag:string,text:string,cls=''){
  const n=document.createElement(tag); n.textContent=text; n.className=cls; return n;
}
async function request<T>(path:string,body?:object):Promise<T>{
  const response=await fetch('/api/'+path,body?{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)}:{});
  const data=await response.json();
  if(!response.ok)throw new Error(data.detail);
  return data;
}
function item(id:string,title:string,note:string,current:boolean){
  const button=node('button','');button.append(node('span',title,'title'),node('small',note));
  button.setAttribute('aria-current',String(current));
  button.onclick=()=>{creating=false;location.hash=id;void refresh()};
  return button;
}
function staffing(t:Team,j?:Job){
  const a=j?.adaptation;
  const parts=a?.parts??[];
  const history=j?.history??[];
  const events=history.filter(e=>e.parts||e.role==='lead'&&/Назначил разработчиков|подключил помощь|Разделил работу/.test(e.text));
  const hired=parts.length===1?1:Math.max(0,parts.length-1);
  const returns=history.filter(e=>e.role!=='owner'&&e.text.startsWith('На доработку.')).length;
  const source=el('sourceJob') as HTMLAnchorElement;
  source.hidden=!j?.improvement;
  if(j?.improvement){
    source.href='#'+j.improvement.source;
    source.textContent='← Исходная задача';
  }
  el('taskName').textContent=j?.improvement?'В фоне · '+j.messages[0]:history.find(e=>e.role==='owner')?.text??'Состав фабрики';
  el('progress').textContent='Приглашено сейчас — '+hired+(parts.length?' · Готово частей '+a!.current+' из '+parts.length:'');
  el('loop').textContent='↶ Возвратов на доработку — '+returns;
  el('appointments').hidden=!events.length;
  el('hires').replaceChildren(...events.map(e=>node('p',new Date(e.time).toLocaleString('ru')+' · '+e.text+
    (e.parts??[]).map((files,i)=>'\nРазработчик '+(e.parts!.length===1?2:i+1)+' — '+files.join(', ')).join(''))));
  const e=t.experience;
  const box=el('experience');
  box.replaceChildren(node('strong','Фоновый анализ команды'));
  if(!e?.reviewed){
    box.append(node('p','Опыт появится после анализа завершённых слияний.'));
    return;
  }
  box.append(node('p','Проанализировано задач после слияния — '+e.reviewed+'. '+
    (e.learned.length?'Для похожих задач команда предложит разделение работы.':'Пока нет оснований заранее привлекать помощников.')));
  if(e.learned.length){
    const details=node('details','');
    details.append(node('summary','На чём основано решение'),node('p','После повторных затруднений команда завершила задач с разделением работы — '+e.samples+
      '. Суммарное снижение максимального числа файлов на разработчика — '+e.saved+'.'),node('p',e.learned.join(' · ')));
    box.append(details);
  }
}
let selected='';
const svgNS='http://www.w3.org/2000/svg';
function connect(){
  const flow=el('flow'),svg=flow.querySelector('svg');
  if(!svg||!flow.offsetWidth)return;
  svg.replaceChildren();
  const bounds=svg.getBoundingClientRect();
  const rows=[...flow.querySelectorAll('.tier')].map(row=>[...row.children].map(c=>{
    const b=c.getBoundingClientRect();
    return {x:b.left+b.width/2-bounds.left,y:b.top-bounds.top,end:b.bottom-bounds.top,right:b.right-bounds.left};
  }));
  function line(d:string,loop=false){
    const path=document.createElementNS(svgNS,'path');
    path.setAttribute('d',d);
    if(loop){path.setAttribute('stroke','#bf7625');path.setAttribute('stroke-dasharray','5 3')}
    svg!.append(path);
  }
  for(let i=1;i<rows.length;i++){
    const upper=rows[i-1],lower=rows[i];
    const y=(upper[0].end+lower[0].y)/2;
    const xs=upper.concat(lower).map(p=>p.x);
    line('M'+Math.min(...xs)+' '+y+' H'+Math.max(...xs));
    for(const p of upper)line('M'+p.x+' '+p.end+' V'+y);
    for(const p of lower)line('M'+p.x+' '+y+' V'+p.y+' m-4 -5 l4 5 4 -5');
  }
  // Route feedback to the assignment junction, not to an arbitrary developer.
  const x=bounds.width-12;
  const junction=(rows[0][0].end+rows[1][0].y)/2;
  for(const row of rows.slice(2,5)){
    const reviewer=row.at(-1)!;
    line('M'+reviewer.right+' '+(reviewer.y+16)+' H'+x,true);
  }
  line('M'+x+' '+(rows[4][0].y+16)+' V'+junction+' H'+rows[0][0].x+' m5 -4 l-5 4 5 4',true);
}
new ResizeObserver(connect).observe(el('flow'));
function renderGraph(t:Team,j?:Job){
  if(job?.id!==j?.id||team?.id!==t.id)selected='';
  const flow=el('flow'),detail=el('detail');
  const svg=document.createElementNS(svgNS,'svg');
  svg.setAttribute('aria-hidden','true');
  flow.replaceChildren(svg);
  detail.hidden=true;
  const stages=['plan','develop','check','test','critic','publish'];
  const active=j?j.stage==='assess'?0:j.stage==='merge'?5:['merged','ready'].includes(j.state)?6:stages.indexOf(j.stage):-1;
  const parts=j?.adaptation?.parts??[],a=j?.adaptation;
  const tier=(...cards:HTMLElement[])=>{
    const row=node('div','','tier');
    row.append(...cards);flow.append(row);
  };
  function card(i:number,key:string,title:string,files:string[]=[],part?:number,worker?:string){
    let state=i<active?'passed':i===active?(j?.state==='running'?'active':'hold'):'';
    let status='';
    if(j?.state==='skipped'&&i===0){state='passed';status='✓ Оценка завершена'}
    if(worker==='passed'){state='passed';status='✓ Готово'}
    else if(worker==='running'&&j?.state==='running'){state='active';status='● В работе'}
    else if(worker==='failed'&&j?.state==='running'){state='hold';status='Повторная попытка'}
    else if(part!==undefined&&i===active){
      if(a?.completed?.includes(part)||(!a?.completed?.length&&part<(a?.current??0)))state='passed';
      else if(j?.state==='running'&&a?.failed?.includes(part)){state='hold';status='Повторная попытка'}
      else if(j?.state==='running'&&!a?.running?.includes(part))state='';
    }
    const button=document.createElement('button');
    button.className=state;
    button.setAttribute('aria-pressed',String(selected===key));
    button.append(node('strong',title),node('small',status||(state==='passed'?'✓ Готово':state==='hold'?label(j!):state==='active'?'● В работе':'Ожидает')));
    if(key.startsWith('developer#')&&key!=='developer#1')button.append(node('em','Приглашён'));
    if(selected===key){
      const last=j?.history.filter(e=>e.role===key).at(-1);
      const brief=t.roles[key.split('#')[0]];
      detail.replaceChildren(node('strong',title));
      const appointment=part===undefined?undefined:j?.history.filter(e=>e.parts).at(-1);
      const reason=appointment&&new Date(appointment.time).toLocaleTimeString('ru')+' · '+appointment.text;
      for(const text of [brief,reason,files.join('\n'),last&&new Date(last.time).toLocaleTimeString('ru')+' · '+last.text])if(text)detail.append(node('p',text));
      detail.hidden=false;
    }
    button.onclick=()=>{selected=selected===key?'':key;renderGraph(t,j);flow.querySelectorAll('button')[index]?.focus({preventScroll:true})};
    const index=count++;
    return button;
  }
  let count=0;
  tier(card(0,'lead','Руководитель'));
  tier(...(parts.length?parts.map((files,i)=>{
    const n=parts.length===1?2:i+1;
    return card(1,'developer#'+n,'Разработчик '+n,files,i);
  }):[card(1,'developer','Разработчик',j?.files)]));
  const checkers=j?.workers?.check?.length?j.workers.check:[{key:'system',title:'Общие проверки',status:''}];
  tier(...checkers.map(w=>card(2,w.key,w.title,[],undefined,w.status)));
  const testers=j?.workers?.test?.length?j.workers.test:[{key:'tester',title:'Тестировщик',status:''}];
  tier(...testers.map((w,i)=>card(3,w.key,w.title,w.key.startsWith('tester#')?parts[i]:[],undefined,w.status)));
  const critics=j?.workers?.critic?.length?j.workers.critic:Object.keys(t.roles).filter(k=>!['lead','developer','tester'].includes(k)).map(k=>({key:k,title:names[k]??k,status:''}));
  tier(...critics.map(w=>card(4,w.key,w.title,[],undefined,w.status)));
  tier(card(5,'github',j?.improvement&&!j.improvement.auto_merge?'Локальный коммит':j?.pr?'GitHub · PR #'+j.pr:'GitHub · PR и слияние'));
  connect();
}
function diagram(t:Team,j?:Job){
  staffing(t,j);
  el('title').textContent=t.title;
  el('repo').textContent=[t.repository,t.base,t.model.model,t.source?t.source.name+' · v'+t.source.revision:''].filter(Boolean).join(' · ');
  el('state').textContent=j?label(j):'Готова к работе';
  renderGraph(t,j);
  el('briefs').replaceChildren(...Object.entries(t.roles).map(([id,brief])=>node('p',(names[id]??id)+' — '+brief)));
}
function compact(t:Team,j?:Job){
  el('cTitle').textContent=t.title;
  el('cState').textContent=j?label(j):'Готова к работе';
  const source=el('cSourceJob') as HTMLAnchorElement;
  source.hidden=!j?.improvement;
  if(j?.improvement){source.href='#'+j.improvement.source;source.textContent='← Исходная задача'}
  const flow=el('compactFlow');
  flow.replaceChildren();
  const stages=['plan','develop','check','test','critic','publish'];
  const active=j?j.stage==='assess'?0:j.stage==='merge'?5:['merged','ready'].includes(j.state)?6:stages.indexOf(j.stage):-1;
  const parts=j?.adaptation?.parts??[];
  const a=j?.adaptation;
  const devStatus=(i:number)=>{
    if(!a)return undefined;
    if(a.completed?.includes(i)||(!a.completed?.length&&i<(a.current??0)))return 'passed';
    if(j?.state==='running'&&a.failed?.includes(i))return 'failed';
    if(j?.state==='running'&&a.running?.includes(i))return 'running';
  };
  const devs=parts.length?parts.map((_,i)=>{
    const n=parts.length===1?2:i+1;
    return {key:'developer#'+n,name:'Разработчик '+n,invited:n>1,status:devStatus(i)};
  }):[{key:'developer',name:'Разработчик',invited:false,status:devStatus(0)}];
  const wExec=(stage:string,def:{key:string;name:string;invited?:boolean;status?:string}[]):{key:string;name:string;invited:boolean;status?:string}[]=>
    j?.workers?.[stage]?.length?j.workers[stage].map(w=>({key:w.key,name:w.title,invited:false,status:w.status})):def.map(w=>({key:w.key,name:w.name,invited:w.invited??false,status:w.status}));
  const rows:[number,{key:string;name:string;invited:boolean;status?:string}[]][]=[
    [0,[{key:'lead',name:'Руководитель',invited:false}]],
    [1,devs],
    [2,wExec('check',[{key:'system',name:'Проверки'}])],
    [3,wExec('test',[{key:'tester',name:'Тестировщик'}])],
    [4,wExec('critic',Object.keys(t.roles).filter(k=>!['lead','developer','tester'].includes(k)).map(k=>({key:k,name:names[k]??k})))],
    [5,[{key:'github',name:'GitHub',invited:false}]],
  ];
  for(const [i,execs] of rows){
    const box=node('div','','cstage');
    const stagePassed=i<active||j?.state==='skipped'&&i===0;
    const stageActive=i===active&&j?.state==='running';
    const stageHold=i===active&&j?.state!=='running';
    for(const ex of execs){
      const btn=document.createElement('button');
      btn.type='button';
      let cls='',status='Ожидает';
      if(ex.status==='passed'||stagePassed){cls='passed';status='✓ Готово'}
      else if(ex.status==='failed'||stageHold){cls='hold';status=stageHold?label(j!):'Повторная попытка'}
      else if(ex.status==='running'&&j?.state==='running'||stageActive&&!(i===1&&parts.length)){cls='active';status='● В работе'}
      btn.className='cexec '+cls;
      btn.append(node('span',ex.name));
      if(ex.invited)btn.append(node('em','Приглашён'));
      btn.append(node('small',status));
      btn.onclick=e=>{e.stopPropagation();selected=ex.key;openFullscreen()};
      box.append(btn);
    }
    box.onclick=()=>{selected=execs[0].key;openFullscreen()};
    flow.append(box);
  }
}
function openFullscreen(){
  if(expanded||!team)return;
  expanded=true;
  lastFocus=document.activeElement as HTMLElement|null;
  lastScrollY=window.scrollY;
  el('compact').hidden=true;
  const diagram=el('diagram');
  diagramAnchor=diagram.nextSibling;
  el('expandedSlot').appendChild(diagram);
  diagram.hidden=false;
  (el('expanded') as HTMLDialogElement).showModal();
  renderGraph(team,job);
  requestAnimationFrame(connect);
}
function closeFullscreen(){
  if(!expanded)return;
  expanded=false;
  const diagram=el('diagram');
  (el('expanded') as HTMLDialogElement).close();
  diagram.hidden=true;
  if(diagramAnchor&&diagramAnchor.parentNode)diagramAnchor.parentNode.insertBefore(diagram,diagramAnchor);
  else (el('edit') as HTMLElement).after(diagram);
  diagramAnchor=null;
  el('compact').hidden=false;
  if(lastFocus&&lastFocus.isConnected)lastFocus.focus({preventScroll:true});
  window.scrollTo(0,lastScrollY);
}
function conversation(t:Team,j?:Job){
  const newJob=!j||['merged','stopped','ready','skipped'].includes(j.state);
  el('candidate').hidden=!j?.patch;
  el('candidate').querySelector('pre')!.textContent=j?.patch??'';
  input('message').placeholder=newJob?'Опишите требования для новой задачи…':'Уточните требования к текущей задаче…';
  el('stop').hidden=newJob;el('resume').hidden=j?.state!=='paused';
  const link=el('pr') as HTMLAnchorElement;link.hidden=!j?.url;
  if(j?.url){link.href=j.url;link.textContent='PR #'+j.pr+' ↗'}
  else{link.removeAttribute('href');link.textContent=''}
  el('badges').replaceChildren(...(j?['Итерация '+j.iteration,(j.merged||j.head)?.slice(0,8)].filter(Boolean).map(s=>node('span',s)):[]),...(j?.improvement?[node('span',j.improvement.auto_merge?'Автослияние в GitHub включено':'Только локальный коммит')]:[]));
  const feed=el('feed');
  const end=feed.scrollHeight-feed.clientHeight-feed.scrollTop<35||job?.id!==j?.id;
  feed.replaceChildren(...(j?.history??[]).map(e=>{
    const article=node('article','',e.role==='owner'?'owner':e.role==='system'?'system':'');
    article.append(node('small',(names[e.role]??e.role.replace(/^developer#(\d+)$/,'Разработчик $1').replace(/^tester#(\d+)$/,'Тестировщик $1'))+' · '+new Date(e.time).toLocaleTimeString('ru')),node('p',e.text));
    return article;
  }));
  if(end)feed.scrollTop=feed.scrollHeight;
  el('send').hidden=Boolean(j?.improvement||!newJob&&['publish','merge'].includes(j!.stage)||newJob&&t.jobs.some(x=>!['merged','stopped'].includes(x.state)));
  el('submit').textContent=newJob?'Поставить задачу':'Уточнить';
  el('consent').textContent=newJob?'Передать требования и нужные файлы модели, открыть PR и автоматически слить в '+t.repository+' · '+t.base:'Команда пересмотрит критерии с учётом сообщения.';
}
const BASE=['lead','developer','tester','critic'];
let editing=false;
function roleRow(key:string,label:string,text:string,canDelete:boolean){
  const wrap=document.createElement('div');wrap.className='role';
  const lab=document.createElement('label');
  lab.append(node('span',label),node('small',key));
  const area=document.createElement('textarea');area.value=text;area.required=true;area.rows=3;
  area.dataset.key=key;
  lab.append(area);wrap.append(lab);
  if(canDelete){
    const del=document.createElement('button');
    del.type='button';del.className='danger';del.textContent='Удалить';
    del.onclick=()=>wrap.remove();
    wrap.append(del);
  }
  return wrap;
}
function openEdit(){
  if(!team||editing||busy)return;
  if(team.jobs.some(x=>!['merged','stopped'].includes(x.state))){
    el('error').textContent='Нельзя редактировать команду, пока у неё есть открытая или приостановленная задача.';
    return;
  }
  editing=true;
  (el('editTitle') as HTMLInputElement).value=team.title;
  el('editRoles').replaceChildren(...Object.entries(team.roles).map(([k,v])=>roleRow(k,(names[k]??'Специалист'),v,BASE.includes(k)?false:true)));
  el('editError').textContent='';
  (el('addSlug') as HTMLInputElement).value='';
  el('edit').hidden=false;el('create').hidden=true;
  (el('editTitle') as HTMLInputElement).focus();
}
function closeEdit(){editing=false;el('edit').hidden=true}
function addRole(){
  const slugEl=el('addSlug') as HTMLInputElement;
  const slug=slugEl.value.trim();
  const err=el('editError');
  if(!/^[a-z][a-z0-9_-]{0,40}$/.test(slug)){err.textContent='Ключ специалиста: 1–41 символ, строчные латинские буквы, цифры, дефис или подчёркивание, начинается с буквы.';return}
  const keys=[...el('editRoles').querySelectorAll<HTMLTextAreaElement>('textarea')].map(a=>a.dataset.key!.toLowerCase());
  if(keys.includes(slug.toLowerCase())){err.textContent='Специалист с ключом «'+slug+'» уже есть в команде.';return}
  if(keys.length>=10){err.textContent='В команде не может быть больше 10 ролей.';return}
  err.textContent='';
  el('editRoles').append(roleRow(slug,'Специалист','',true));
  slugEl.value='';
}
async function saveEdit(){
  if(busy)return;
  const err=el('editError');err.textContent='';
  const title=(el('editTitle') as HTMLInputElement).value.trim();
  if(!title){err.textContent='Название не может быть пустым.';return}
  if((el('addSlug') as HTMLInputElement).value.trim()){err.textContent='Добавьте или очистите введённый ключ нового специалиста, затем сохраните.';return}
  const roles:Record<string,string>={};
  const seen:string[]=[];
  for(const area of el('editRoles').querySelectorAll<HTMLTextAreaElement>('textarea')){
    const key=(area.dataset.key||'').trim();
    const text=area.value.trim();
    if(!key||seen.includes(key.toLowerCase())){err.textContent='Ключи ролей не должны повторяться.';return}
    if(!text){err.textContent='Инструкция для «'+key+'» не может быть пустой.';return}
    seen.push(key.toLowerCase());roles[key]=text;
  }
  if(Object.keys(roles).length>10){err.textContent='В команде не может быть больше 10 ролей.';return}
  if(!BASE.every(k=>k in roles)){err.textContent='Обязательные роли lead, developer, tester, critic должны оставаться в команде.';return}
  busy=true;++epoch;
  const buttons=document.querySelectorAll<HTMLButtonElement>('button');
  buttons.forEach(b=>b.disabled=true);
  el('live').textContent='Сохраняю…';
  try{
    await request('factories/update',{team:team!.id,title,roles});
    closeEdit();
  }catch(e){err.textContent=String(e)}
  finally{busy=false;buttons.forEach(b=>b.disabled=false);await refresh();if(team)diagram(team,job)}
}
async function refresh(){
  const ticket=++epoch;
  try{
    const data=await request<Index>('factories');
    if(ticket!==epoch)return;
    const id=location.hash.slice(1);
    const t=data.teams.find(x=>x.id===id||x.improvements?.some(j=>j.id===id)||x.jobs.some(j=>j.id===id))??data.teams[0];
    const current=t?.jobs.find(j=>j.id===id)??t?.improvements?.find(j=>j.id===id)??t?.jobs[0];
    const j=current?(job?.id===current.id&&job.rev===current.rev?job:await request<Job>('factories/'+current.id)):undefined;
    if(ticket!==epoch)return;
    const setup=creating||!t;
    if(setup||editing&&team?.id!==t.id)closeEdit();
    el('teams').replaceChildren(...data.teams.map(x=>item(x.id,x.title,x.jobs.length?label(x.jobs[0]):x.repository,!setup&&x.id===t.id)));
    if(!data.teams.length)el('teams').textContent='Пока нет фабрик';
    el('jobsCard').hidden=el('conversation').hidden=setup;
    el('compact').hidden=setup||expanded;
    el('diagram').hidden=setup||!expanded;
    el('backgroundCard').hidden=setup||!t?.improvements?.length;
    el('background').replaceChildren(...(t?.improvements??[]).map(x=>item(x.id,x.title,label(x),x.id===j?.id)));
    el('create').hidden=!setup;
    el('target').textContent=data.target?[data.target.repository,data.target.base,data.target.paths.join(', ')].join(' · '):'Серверу требуется FABRIC_DEVELOPMENT_FILE с настройками проекта.';
    (el('build') as HTMLButtonElement).disabled=!data.target||busy;
    if(!setup){
      if(team?.id!==t.id||job?.id!==j?.id)input('message').value='';
      el('jobs').replaceChildren(...t.jobs.map(x=>item(x.id,x.title,label(x),x.id===j?.id)));
      if(!t.jobs.length)el('jobs').textContent='Поставьте задачу в чате';
      if(job!==j||team?.id!==t.id||team?.title!==t.title||JSON.stringify(team?.roles)!==JSON.stringify(t.roles)){compact(t,j);diagram(t,j);conversation(t,j)}
      else if(JSON.stringify(team?.experience)!==JSON.stringify(t.experience))staffing(t,j);
      team=t;job=j;
    }
    el('live').textContent='Обновлено '+new Date().toLocaleTimeString('ru');
  }catch(e){el('live').textContent='Связь прервана';el('error').textContent=String(e)}
}
async function send(action:string,body:object){
  if(busy)return;
  busy=true;++epoch;
  el('error').textContent='';
  const buttons=document.querySelectorAll<HTMLButtonElement>('button');
  buttons.forEach(b=>b.disabled=true);
  el('live').textContent=action==='create'?'Собираю команду…':'Отправляю…';
  try{
    const data=await request<{id:string}>('factories/'+action,body);
    creating=false;location.hash=data.id;input('message').value='';
  }catch(e){el('error').textContent=String(e)}
  finally{busy=false;buttons.forEach(b=>b.disabled=false);await refresh()}
}
el('new').onclick=()=>{creating=true;void refresh()};
el('create').onsubmit=e=>{
  e.preventDefault();
  void send('create',{message:input('prompt').value,client:select('client').value,agent:select('agent').value||undefined});
};
el('editBtn').onclick=()=>openEdit();
el('cancel').onclick=()=>closeEdit();
el('addRole').onclick=()=>addRole();
el('edit').onsubmit=e=>{e.preventDefault();void saveEdit()};
el('send').onsubmit=e=>{
  e.preventDefault();
  const message=input('message').value;
  if(!job||['merged','stopped'].includes(job.state))void send('start',{team:team!.id,message});
  else void send('message',{job:job.id,rev:job.rev,message});
};
for(const name of ['stop','resume'])el(name).onclick=()=>job&&void send(name,{job:job.id,rev:job.rev});
el('clone').onclick=()=>team&&void send('clone',{team:team.id});
el('expand').onclick=()=>openFullscreen();
el('collapse').onclick=()=>closeFullscreen();
el('expanded').addEventListener('cancel',e=>{e.preventDefault();closeFullscreen()});
async function init(){
  const [profiles,agents]=await Promise.all([
    request<{default:string;clients:{client:string;model:string}[]}>('agents/clients'),
    request<{active:boolean;name:string;id:string;revision:number}[]>('agents')]);
  for(const p of profiles.clients)select('client').add(new Option(p.client+' · '+p.model,p.client,false,p.client===profiles.default));
  for(const a of agents.filter(x=>x.active))select('agent').add(new Option(a.name+' · v'+a.revision,a.id));
  const source=new URLSearchParams(location.search).get('agent');
  if(source){select('agent').value=source;creating=true}
  window.onhashchange=()=>{if(!busy)void refresh()};
  await refresh();
  setInterval(()=>{if(!busy&&!document.hidden)void refresh()},2500);
}
void init().catch(e=>el('error').textContent=String(e));
