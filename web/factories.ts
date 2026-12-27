type Summary={id:string;state:string;stage:string;title:string;rev:number};
type Job=Summary & {team:string;iteration:number;history:{role:string;text:string;iteration:number;time:string}[];url:string|null;pr:number;merged:string;files:string[]};
type Team={id:string;repository:string;base:string;title:string;source:{name:string;revision:number}|null;roles:Record<string,string>;model:{model:string};jobs:Summary[]};
type Index={target:{repository:string;base:string;paths:string[]}|null;teams:Team[]};
const el=(id:string)=>document.getElementById(id)!;
const select=(id:string)=>el(id) as HTMLSelectElement;
const input=(id:string)=>el(id) as HTMLTextAreaElement;
const names:Record<string,string>={lead:'Руководитель',tester:'Тестировщик',developer:'Разработчик',critic:'Критик',owner:'Вы',github:'GitHub',system:'Система'};
const labels:Record<string,string>={merged:'Слито',stopped:'Остановлено',paused:'Пауза',plan:'Планирование',develop:'Разработка',check:'Запуск проверок',test:'Тестирование',critic:'Критика',publish:'Публикация',merge:'Слияние',done:'Готово'};
const label=(j:Summary)=>labels[j.state]??labels[j.stage];
let job:Job|undefined,team:Team|undefined,creating=false,busy=false,epoch=0;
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
  const button=node('button',title);button.append(node('small',note));
  button.setAttribute('aria-current',String(current));
  button.onclick=()=>{creating=false;location.hash=id;void refresh()};
  return button;
}
function diagram(t:Team,j?:Job){
  el('title').textContent=t.title;
  el('repo').textContent=[t.repository,t.base,t.model.model,t.source?t.source.name+' · v'+t.source.revision:''].filter(Boolean).join(' · ');
  el('state').textContent=j?label(j):'Готова к работе';
  const stages=['plan','develop','check','test','critic','publish'];
  const active=j?j.stage==='merge'?5:j.state==='merged'?6:stages.indexOf(j.stage):-1;
  el('flow').replaceChildren(...['План','Разработка','Проверки','Тесты','Критика','GitHub'].map((name,i)=>{
    const state=i<active?'passed':i===active?(j?.state==='running'?'active':'hold'):'';
    const box=node('div','','node '+state);
    box.append(node('small',state==='passed'?'✓ Пройдено':state==='hold'?label(j!):state==='active'?'В работе':'0'+(i+1)),node('span',name));
    return box;
  }));
  const returns=j?.history.filter(e=>e.text.startsWith('На доработку.')).length??0;
  el('loop').textContent='↶ Возврат на доработку · '+returns;
  el('briefs').replaceChildren(...Object.entries(t.roles).map(([id,brief])=>node('p',(names[id]??id)+' — '+brief)));
}
function conversation(t:Team,j?:Job){
  const newJob=!j||['merged','stopped'].includes(j.state);
  input('message').placeholder=newJob?'Опишите требования для новой задачи…':'Уточните требования к текущей задаче…';
  el('stop').hidden=newJob;el('resume').hidden=j?.state!=='paused';
  const link=el('pr') as HTMLAnchorElement;link.hidden=!j?.url;
  if(j?.url){link.href=j.url;link.textContent='PR #'+j.pr+' ↗'}
  el('badges').replaceChildren(...(j?['Итерация '+j.iteration,...j.files,j.merged?.slice(0,8)].filter(Boolean).map(s=>node('span',s)):[]));
  const feed=el('feed');
  const end=feed.scrollHeight-feed.clientHeight-feed.scrollTop<35||job?.id!==j?.id;
  feed.replaceChildren(...(j?.history??[]).map(e=>{
    const article=node('article','',e.role==='owner'?'owner':e.role==='system'?'system':'');
    article.append(node('small',(names[e.role]??e.role)+' · '+new Date(e.time).toLocaleTimeString('ru')),node('p',e.text));
    return article;
  }));
  if(end)feed.scrollTop=feed.scrollHeight;
  el('send').hidden=Boolean(!newJob&&['publish','merge'].includes(j!.stage)||newJob&&t.jobs.some(x=>!['merged','stopped'].includes(x.state)));
  el('submit').textContent=newJob?'Поставить задачу':'Уточнить';
  el('consent').textContent=newJob?'Передать требования и нужные файлы модели, открыть PR и автоматически слить в '+t.repository+' · '+t.base:'Команда пересмотрит критерии с учётом сообщения.';
}
async function refresh(){
  const ticket=++epoch;
  try{
    const data=await request<Index>('factories');
    if(ticket!==epoch)return;
    const id=location.hash.slice(1);
    const t=data.teams.find(x=>x.id===id||x.jobs.some(j=>j.id===id))??data.teams[0];
    const current=t?.jobs.find(j=>j.id===id)??t?.jobs[0];
    const j=current?(job?.id===current.id&&job.rev===current.rev?job:await request<Job>('factories/'+current.id)):undefined;
    if(ticket!==epoch)return;
    const setup=creating||!t;
    el('teams').replaceChildren(...data.teams.map(x=>item(x.id,x.title,x.jobs.length?label(x.jobs[0]):x.repository,!setup&&x.id===t.id)));
    if(!data.teams.length)el('teams').textContent='Пока нет фабрик';
    el('jobsCard').hidden=el('diagram').hidden=el('conversation').hidden=setup;
    el('create').hidden=!setup;
    el('target').textContent=data.target?[data.target.repository,data.target.base,data.target.paths.join(', ')].join(' · '):'Серверу требуется FABRIC_DEVELOPMENT_FILE с настройками проекта.';
    (el('build') as HTMLButtonElement).disabled=!data.target||busy;
    if(!setup){
      if(team?.id!==t.id||job?.id!==j?.id)input('message').value='';
      el('jobs').replaceChildren(...t.jobs.map(x=>item(x.id,x.title,label(x),x.id===j?.id)));
      if(!t.jobs.length)el('jobs').textContent='Поставьте задачу в чате';
      if(job!==j||team?.id!==t.id){diagram(t,j);conversation(t,j)}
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
el('send').onsubmit=e=>{
  e.preventDefault();
  const message=input('message').value;
  if(!job||['merged','stopped'].includes(job.state))void send('start',{team:team!.id,message});
  else void send('message',{job:job.id,rev:job.rev,message});
};
for(const name of ['stop','resume'])el(name).onclick=()=>job&&void send(name,{job:job.id,rev:job.rev});
el('clone').onclick=()=>team&&void send('clone',{team:team.id});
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
