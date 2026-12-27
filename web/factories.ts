import {atFrame,column,columns,graph,label,labels,liveHandoff,transition,type Card,type Frame,type Job} from './timeline.js';
import type {Summary} from './timeline.js';
type Experience={learned:string[];samples:number;saved:number;reviewed:number};
type Team={experience?:Experience;id:string;repository:string;base:string;title:string;source:{name:string;revision:number}|null;roles:Record<string,string>;model:{model:string;client?:string};jobs:Summary[];improvements?:Summary[]};
type Index={target:{repository:string;base:string;paths:string[]}|null;teams:Team[]};
const el=(id:string)=>document.getElementById(id)!;
const select=(id:string)=>el(id) as HTMLSelectElement;
const input=(id:string)=>el(id) as HTMLTextAreaElement;
const names:Record<string,string>={lead:'Руководитель',tester:'Тестировщик',developer:'Разработчик',critic:'Критик',owner:'Вы',github:'GitHub',system:'Система'};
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
  const returns=history.filter(e=>e.kind==='rework'||(!e.kind&&e.role!=='owner'&&e.text.startsWith('На доработку.'))).length;
  const source=el('sourceJob') as HTMLAnchorElement;
  source.hidden=!j?.improvement;
  if(j?.improvement){
    source.href='#'+j.improvement.source;
    source.textContent='← Исходная задача';
  }
  el('taskName').textContent=j?.improvement?'В фоне · '+(j.messages[0]??'Оценка улучшения'):history.find(e=>e.role==='owner')?.text??'Состав фабрики';
  el('progress').textContent=parts.length?'Готово частей '+a!.current+' из '+parts.length+' · Приглашено '+hired:'';
  el('loop').textContent='↶ Возвратов на доработку — '+returns;
  el('appointments').hidden=!events.length;
  el('hires').replaceChildren(...events.map(e=>node('p',new Date(e.time).toLocaleString('ru')+' · '+e.text+
    (e.parts??[]).map((files,i)=>'\nРазработчик '+(e.parts!.length===1?2:i+1)+' — '+files.join(', ')).join(''))));
  const e=t.experience;
  const box=el('experience');
  const badge=node('strong','Опыт команды · '+(e?.learned.length??0)+' файлов');
  badge.id='learned';
  box.replaceChildren(badge);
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
type Mode='design'|'current'|'replay';
let mode:Mode='current',selected='',cursor=0,timer=0,zoom=100;
let teams:Team[]=[],recording:Job|undefined;
const seek=el('seek') as HTMLInputElement;
const btn=(id:string)=>el(id) as HTMLButtonElement;
const svg=el('flow').querySelector('svg')!;
const motion=matchMedia('(prefers-reduced-motion: reduce)');
let animation=0;
function cancelMotion(){
  cancelAnimationFrame(animation);
  svg.querySelectorAll('.moving').forEach(n=>n.remove());
}
function connect(frame?:Frame){
  if(!svg.clientWidth)return;
  cancelMotion();
  svg.replaceChildren();
  const route=frame&&transition(frame);
  const bounds=svg.getBoundingClientRect();
  const scale=svg.clientWidth/bounds.width;
  const rows=[...el('flow').querySelectorAll<HTMLElement>('.tier')].map(row=>
    [...row.querySelectorAll('button')].map(b=>{
      const rect=b.getBoundingClientRect();
      return {x:(rect.left-bounds.left)*scale,y:(rect.top+rect.height/2-bounds.top)*scale,
        end:(rect.right-bounds.left)*scale};
    }));
  if(rows.length!==6||rows.some(r=>!r.length))return;
  const markers:{path:SVGPathElement;dot:SVGCircleElement;length:number}[]=[];
  function line(d:string,active=false,color='#3458dc',dashed=false){
    const path=document.createElementNS(svg.namespaceURI!,'path') as SVGPathElement;
    path.setAttribute('d',d);
    path.setAttribute('stroke',active?color:dashed?'#bd722c':'#96aaca');
    if(dashed)path.setAttribute('stroke-dasharray','5 5');
    svg.append(path);
    if(!active||motion.matches)return;
    const dot=document.createElementNS('http://www.w3.org/2000/svg','circle');
    dot.setAttribute('r','6');dot.setAttribute('fill',color);dot.setAttribute('stroke','white');
    dot.classList.add('moving');dot.setAttribute('visibility','hidden');
    if(!dashed)path.classList.add('moving');
    svg.append(dot);
    markers.push({path,dot,length:path.getTotalLength()});
  }
  const junction=(rows[0][0].end+rows[1][0].x)/2;
  for(let i=1;i<rows.length;i++){
    const left=rows[i-1],right=rows[i],mid=(left[0].end+right[0].x)/2;
    const ys=left.concat(right).map(p=>p.y);
    line('M'+mid+' '+Math.min(...ys)+' V'+Math.max(...ys));
    for(const p of left)line('M'+p.end+' '+p.y+' H'+mid);
    for(const p of right)line('M'+mid+' '+p.y+' H'+(p.x-3)+' m-5 -4 l5 4 -5 4');
    if(route?.from===i-1&&route.to===i){
      // A shared junction represents the handoff, not a worker-to-worker assignment.
      for(let k=0;k<Math.max(left.length,right.length);k++){
        const a=left[k%left.length],b=right[k%right.length];
        line('M'+a.end+' '+a.y+' H'+mid+' V'+b.y+' H'+(b.x-4),true,
          route.kind==='experience'?'#7546c7':'#3458dc');
      }
    }
  }
  // The return arrow joins the assignment bus, including a rejected CI check.
  const origin=route?.kind==='rework'?route.from:feedbackOrigin;
  const start=rows[origin].at(-1)!;
  const x=start.end+14,y=svg.clientHeight-46;
  const dest=Math.max(...rows[1].map(p=>p.y));
  line('M'+start.end+' '+start.y+' H'+x+' V'+y+' H'+junction+' V'+(dest+4),
    route?.kind==='rework','#b6530c',true);
  line('M'+(junction-4)+' '+(dest+10)+' l4 -6 4 6');
  if(!markers.length)return;
  const startTime=performance.now(),duration=mode==='replay'?940/Number(select('speed').value):850;
  function tick(now:number){
    const progress=Math.min(1,Math.max(0,(now-startTime)/duration));
    for(const {path,dot,length} of markers){
      const p=path.getPointAtLength(length*progress);
      dot.setAttribute('cx',String(p.x));dot.setAttribute('cy',String(p.y));
      dot.setAttribute('visibility','visible');
    }
    if(progress<1)animation=requestAnimationFrame(tick);
    else cancelMotion();
  }
  animation=requestAnimationFrame(tick);
}
let geometry='',feedbackOrigin=4;
new ResizeObserver(()=>{
  const key=[svg.clientWidth,svg.clientHeight].join('/');
  if(geometry!==key){geometry=key;connect()}
}).observe(el('flow'));
motion.onchange=()=>connect();

function draw(rows:Card[][],compact:boolean){
  const root=el(compact?'compactFlow':'flow');
  rows.forEach((row,i)=>{
    const cls=compact?'cstage':'tier';
    let group=root.querySelectorAll<HTMLElement>('.'+cls)[i];
    if(!group){
      group=node('div','',cls);
      if(!compact)group.append(node('small','0'+(i+1)+'  '+columns[i]));
      root.append(group);
    }
    const existing=new Map([...group.querySelectorAll('button')].map(b=>[b.dataset.id,b]));
    for(const [k,c] of row.entries()){
      const id=i+'/'+c.key;
      const button=existing.get(id)??document.createElement('button');
      existing.delete(id);
      button.dataset.id=id;
      button.className=(compact?'cexec ':'')+c.state;
      button.setAttribute('aria-pressed',String(!compact&&selected===id));
      const key=JSON.stringify(c);
      if(button.dataset.view!==key){
        button.dataset.view=key;
        button.replaceChildren(node(compact?'span':'strong',c.title));
        if(c.invited)button.append(node('em','Приглашён'));
        if(!compact&&c.files.length)button.append(node('span',c.files[0]+(c.files.length>1?' +'+(c.files.length-1):'')));
        button.append(node('small',c.status));
      }
      button.onclick=()=>{
        selected=compact||selected!==id?id:'';
        if(compact)openFullscreen();
        else paint();
        if(selected)el('detail').scrollIntoView({block:'nearest'});
      };
      const target=group.children[k+(compact?0:1)];
      if(target!==button)group.insertBefore(button,target??null);
    }
    existing.forEach(b=>b.remove());
  });
}
function inspect(t:Team,j:Job|undefined,rows:Card[][]){
  const box=el('detail');
  const c=rows.flatMap((row,i)=>row.filter(c=>selected===i+'/'+c.key))[0];
  box.hidden=!c;
  if(!c){selected='';box.replaceChildren();return}
  const role=c.key.split('#')[0];
  const events=j?.history.filter(e=>e.role===c.key)??[];
  const calls=(j?.timeline??[]).flatMap(f=>(f.operations??[])
    .filter(op=>op.role===c.key).map(op=>({op,time:f.time,iteration:f.iteration})));
  const key=JSON.stringify([selected,t.id,j?.id,mode,c,events.length,calls.at(-1),t.roles[role]]);
  if(box.dataset.key===key&&box.childElementCount)return;
  box.dataset.key=key;
  box.replaceChildren(node('strong',c.title+' · '+c.status));
  if(!['system','github','check'].includes(role)){
    box.append(node('p',[t.model.client,t.model.model].filter(Boolean).join(' · ')));
    if(mode!=='replay'&&t.roles[role])box.append(node('p','Текущая роль · '+t.roles[role]));
  }
  if(c.files.length)box.append(node('p',c.files.join('\n')));
  if(!j)return;
  const operations=node('div','');operations.id='operations';
  for(const {op,time,iteration} of calls.reverse()){
    const entry=node('details','');
    const name=op.name==='model'?'Запрос модели':op.name==='diff'?'Проверка патча':'Проверка проекта';
    const result=op.ok?(op.name==='model'?'Ответ получен':'Пройдено'):'Ошибка';
    const ms=(op.elapsed_us/1000).toLocaleString('ru',{maximumFractionDigits:2});
    entry.append(node('summary',new Date(time).toLocaleTimeString('ru')+' · '+name+' · '+ms+' мс'),
      node('p','Итерация '+iteration+' · '+result));
    if(op.name==='model'){
      entry.append(node('p','Токены · '+(op.tokens??'нет данных')+' · Стоимость (cost_micros) · '+(op.cost_micros??'нет данных')));
    }
    operations.append(entry);
  }
  if(!events.length&&!calls.length)operations.append(node('small','Нет отдельных записей этого исполнителя.'));
  for(const e of [...events].reverse()){
    const entry=node('details','');
    entry.append(node('summary',new Date(e.time).toLocaleTimeString('ru')+' · Итерация '+e.iteration+' · '+e.text.slice(0,72)),
      node('p',e.text));
    operations.append(entry);
  }
  box.append(operations);
}
function compact(t:Team,j?:Job){
  el('cTitle').textContent=t.title;
  el('cState').textContent=j?label(j):'Готова к работе';
  const source=el('cSourceJob') as HTMLAnchorElement;
  source.hidden=!j?.improvement;
  if(j?.improvement){source.href='#'+j.improvement.source;source.textContent='← Исходная задача'}
  draw(graph(j?.role_keys?.length?j.role_keys:Object.keys(t.roles),j),true);
}
function paint(animate:boolean|Frame=false){
  if(!team||!expanded)return;
  const replay=mode==='replay',design=mode==='design';
  const t=team, source=replay?recording:design?undefined:job;
  const events=source?.timeline??[],index=replay?cursor:events.length-1;
  const frame=events[index],prev=events[index-1];
  const j=replay&&source&&frame?atFrame(source,frame):source;
  const roles=j?.role_keys?.length?j.role_keys:Object.keys(t.roles);
  const recent=events.slice(0,index+1).filter(e=>e.kind==='rework').at(-1);
  feedbackOrigin=recent?.from&&column(recent.from)>=1?column(recent.from):4;
  const rows=graph(roles,j);
  for(const id of ['design','current','replay'])btn(id).setAttribute('aria-pressed',String(id===mode));
  btn('current').disabled=!job;
  btn('replay').disabled=!job?.timeline?.length;
  btn('editDesign').hidden=!design;
  btn('editDesign').disabled=t.jobs.some(x=>!['merged','stopped'].includes(x.state));
  el('player').hidden=!replay;
  el('title').textContent=t.title;
  el('repo').textContent=[t.repository,t.base,t.model.model,t.source?t.source.name+' · v'+t.source.revision:''].filter(Boolean).join(' · ');
  el('state').textContent=j?label(j):'Состав команды';
  el('taskDetails').hidden=design;
  el('mapTask').textContent=design?'Маршрут задачи':j?.messages[0]?.slice(0,100)??'Фоновая задача';
  staffing(t,j);
  const used=j?.history.some(e=>e.kind==='experience');
  el('applied').hidden=!used;
  el('experience').hidden=replay;
  el('briefs').parentElement!.hidden=replay;
  el('briefs').replaceChildren(...Object.entries(t.roles).map(([id,brief])=>node('p',(names[id]??id)+' — '+brief)));
  el('flow').classList.toggle('frozen',replay&&!timer);
  draw(rows,false);
  inspect(t,j,rows);
  const info=el('eventLine');
  info.className=frame?.kind??'';
  info.replaceChildren();
  if(design){
    info.append(node('p','Выберите роль, чтобы посмотреть её обязанности. Пунктир показывает путь возврата на доработку.'));
    if(btn('editDesign').disabled)info.append(node('small','Редактирование доступно после завершения открытой задачи.'));
  }else if(j&&frame){
    const title=frame.kind==='rework'?'↶ На доработку · '+(labels[frame.from??'']??''):
      frame.kind==='experience'?'Применён опыт команды':label(frame);
    info.append(node('strong',new Date(frame.time).toLocaleTimeString('ru')+' · '+title+' · Итерация '+frame.iteration));
    const logs=j.history.slice(prev?.history_len??0,frame.history_len);
    const note=logs.find(e=>e.kind===frame.kind)??logs.at(-1);
    const active=rows.flat().filter(c=>c.state==='active').map(c=>c.title);
    const failed=rows.flat().filter(c=>c.state==='failed').map(c=>c.title);
    const status=failed.length?'Ошибка · '+failed.join(', '):active.length?'В работе · '+active.join(', '):label(j);
    info.append(node('p',note?.text??status));
    if(replay&&events[0].kind!=='start')info.append(node('small','Показана только доступная часть истории.'));
    if(replay){
      seek.max=String(events.length-1);seek.value=String(index);
      el('counter').textContent=(index+1)+' / '+events.length;
      btn('back').disabled=index===0;btn('next').disabled=index===events.length-1;
      btn('play').disabled=events.length<2;
      btn('play').textContent=timer?'Пауза':index===events.length-1?'Сначала':'Пуск';
    }
  }else info.append(node('p','Сохранённых событий нет. Доступно текущее состояние.'));
  const canvas=el('flow').parentElement!;
  if(frame&&canvas.scrollWidth>canvas.clientWidth&&(!selected||animate)){
    const focus=frame.kind==='rework'?feedbackOrigin:frame.stage==='done'?(frame.state==='skipped'?0:5):column(frame.stage);
    const target=el('flow').querySelectorAll('.tier')[focus];
    if(target)canvas.scrollLeft+=target.getBoundingClientRect().left-canvas.getBoundingClientRect().left-22;
  }
  geometry=[svg.clientWidth,svg.clientHeight].join('/');
  connect(animate===true?frame:animate||undefined);
}
function pause(){
  clearTimeout(timer);timer=0;cancelMotion();
}
function setMode(next:Mode){
  if(next==='replay'&&!job?.timeline?.length)return;
  pause();mode=next;cursor=0;selected='';
  recording=next==='replay'?job:undefined;
  paint();
}
function step(n:number){
  const count=recording?.timeline?.length??0;
  if(!count)return;
  pause();cursor=Math.max(0,Math.min(n,count-1));paint();
}
function play(){
  const count=recording?.timeline?.length??0;
  if(!count)return;
  if(cursor===count-1)cursor=0;
  function schedule(animate:boolean){
    timer=cursor===count-1?0:window.setTimeout(()=>{cursor++;schedule(true)},1600/Number(select('speed').value));
    paint(animate);
  }
  schedule(false);
}
btn('play').onclick=()=>timer?step(cursor):play();
btn('back').onclick=()=>step(cursor-1);
btn('next').onclick=()=>step(cursor+1);
seek.oninput=()=>step(seek.valueAsNumber);
select('speed').onchange=()=>{if(timer){pause();play()}};
for(const id of ['design','current','replay'] as const)btn(id).onclick=()=>setMode(id);
btn('editDesign').onclick=()=>{closeFullscreen();openEdit()};
function scale(value:number){
  zoom=Math.max(60,Math.min(180,value));
  el('flow').style.zoom=String(zoom/100);btn('fit').textContent=zoom+'%';
  requestAnimationFrame(()=>connect());
}
btn('zoomIn').onclick=()=>scale(zoom+10);
btn('zoomOut').onclick=()=>scale(zoom-10);
btn('fit').onclick=()=>scale(100);
function overview(show:boolean){
  const overview=el('overview');
  overview.hidden=!show;el('expandedSlot').hidden=show;
  btn('allTeams').setAttribute('aria-pressed',String(show));
  if(!show){paint();return}
  pause();
  overview.replaceChildren(...teams.map(t=>{
    const button=document.createElement('button');
    const jobs=t.jobs;
    const count=(state:string)=>jobs.filter(j=>j.state===state).length;
    button.append(node('strong',t.title),node('small',t.repository),
      node('span','В работе '+count('running')+' · На паузе '+count('paused')+' · Слито '+count('merged')),
      node('small','Фоновые улучшения в работе · '+(t.improvements??[]).filter(j=>j.state==='running').length));
    button.onclick=()=>{overview.hidden=true;el('expandedSlot').hidden=false;
      btn('allTeams').setAttribute('aria-pressed','false');
      if(t.id===team?.id)paint();else location.hash=t.id};
    return button;
  }));
}
btn('allTeams').onclick=()=>overview(el('overview').hidden);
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
  mode=job?'current':'design';
  overview(false);
  requestAnimationFrame(()=>connect());
}
function closeFullscreen(){
  if(!expanded)return;
  expanded=false;
  pause();recording=undefined;selected='';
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
  finally{busy=false;buttons.forEach(b=>b.disabled=false);await refresh()}
}
async function refresh(){
  const ticket=++epoch;
  try{
    const data=await request<Index>('factories');
    if(ticket!==epoch)return;
    const id=location.hash.slice(1);
    const t=data.teams.find(x=>x.id===id||x.improvements?.some(j=>j.id===id)||x.jobs.some(j=>j.id===id))??data.teams[0];
    const pinned=expanded&&recording?.team===t?.id?recording?.id:undefined;
    const current=t?.jobs.find(j=>j.id===id)??t?.improvements?.find(j=>j.id===id)??
      t?.jobs.find(j=>j.id===pinned)??t?.jobs[0];
    const j=current?(job?.id===current.id&&job.rev===current.rev?job:await request<Job>('factories/'+current.id)):undefined;
    if(ticket!==epoch)return;
    const overviewChanged=!el('overview').hidden&&JSON.stringify(teams)!==JSON.stringify(data.teams);
    teams=data.teams;
    const setup=creating||!t;
    if(setup&&expanded)closeFullscreen();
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
      const changed=job?.id!==j?.id||team?.id!==t.id;
      const update=job!==j||changed||team?.title!==t.title||JSON.stringify(team?.roles)!==JSON.stringify(t.roles);
      const experience=JSON.stringify(team?.experience)!==JSON.stringify(t.experience);
      const last=job?.timeline?.at(-1)?.seq;
      if(update){compact(t,j);conversation(t,j)}
      team=t;job=j;
      if(expanded){
        if(changed)setMode(j?'current':'design');
        else if(mode!=='replay'&&(update||experience)){
          paint(mode==='current'&&liveHandoff(j?.timeline??[],last));
        }
        if(overviewChanged)overview(true);
      }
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
  // The SSE payload carries no job data. Reconcile on reconnect and retain
  // polling for out-of-process CLI changes, background learning and older servers.
  let pending=0;
  function notify(){
    if(!busy&&!document.hidden&&!pending)pending=window.setTimeout(()=>{pending=0;if(!busy)void refresh()},100);
  }
  if('EventSource' in window){
    const changes=new EventSource('/api/factories/watch/events');
    changes.onmessage=changes.onopen=notify;
  }
  document.addEventListener('visibilitychange',()=>{
    if(!document.hidden)notify();
    else if(timer)step(cursor);
  });
  setInterval(notify,2500);
}
void init().catch(e=>el('error').textContent=String(e));
