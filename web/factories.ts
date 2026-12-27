import {badge,initAnalytics,openStats,renderTask} from './analytics.js';
import {projection,type Report} from './metrics.js';
import {atFrame,baselineKey,column,phase,planRoute,handoffRows,label,labels,liveHandoff,transition,movement,type Card,type Frame,type Job} from './timeline.js';
import type {Summary} from './timeline.js';
type Experience={learned:string[];samples:number;saved:number;reviewed:number};
type Team={lead_model?:string;projects?:{id:string;repository:string;base:string}[];experience?:Experience;id:string;repository:string;base:string;title:string;source:{name:string;revision:number}|null;roles:Record<string,string>;model:{model:string;client?:string};jobs:Summary[];improvements?:Summary[]};
type Index={target:{repository:string;base:string;paths:string[]}|null;teams:Team[]};
const el=(id:string)=>document.getElementById(id)!;
const select=(id:string)=>el(id) as HTMLSelectElement;
const input=(id:string)=>el(id) as HTMLTextAreaElement;
const names:Record<string,string>={lead:'Руководитель',tester:'Тестировщик',[baselineKey]:'Входная проверка',developer:'Разработчик',critic:'Критик',owner:'Вы',github:'GitHub',system:'Система'};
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
  const button=node('button','');button.append(node('span',title,'title'),node('small',note));
  button.setAttribute('aria-current',String(current));
  button.onclick=()=>navigate(id);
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
  const action=movement(j?.timeline?.at(-1));
  const returning=action==='rework';
  el('loop').hidden=!!j&&!action;
  el('loop').classList.toggle('used',returning);
  el('loop').textContent=action==='retry'?'↻ Повтор вызова':action==='handoff'?'Новое назначение':
    returning?(verticalLayout.matches?'Возврат':'Вернули задачу разработчикам'):
    returns?'На доработку · '+returns:'На доработку';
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
const verticalLayout=matchMedia('(max-width:760px)');
const motion=matchMedia('(prefers-reduced-motion: reduce)');
let animation=0;
function cancelMotion(){
  cancelAnimationFrame(animation);
  svg.querySelectorAll('.moving,.halo').forEach(n=>n.remove());
}
function connect(frame?:Frame){
  if(!svg.clientWidth)return;
  cancelMotion();
  svg.replaceChildren();
  const route=frame&&transition(frame);
  const bounds=svg.getBoundingClientRect();
  const scale=svg.clientWidth/bounds.width;
  const vertical=verticalLayout.matches;
  const phases=[...el('flow').querySelectorAll<HTMLElement>('.phase')];
  // Work in flow / cross-axis coordinates. On a phone the flow goes down.
  const point=(u:number,v:number)=>vertical?v+' '+u:u+' '+v;
  const rows=phases.map(group=>[...group.querySelectorAll(':scope > .tier > button,:scope > .check-panel')].map(b=>{
    const rect=b.getBoundingClientRect();
    const x=(rect.left-bounds.left)*scale,y=(rect.top-bounds.top)*scale;
    const w=rect.width*scale,h=rect.height*scale;
    return {
      start:vertical?y:x,end:vertical?y+h:x+w,
      mid:vertical?x+w/2:y+h/2,outer:vertical?x+w:y+h,
      centerX:x+w/2,top:y,bottom:y+h,active:b.classList.contains('active'),failed:b.classList.contains('failed')
    };
  }));
  if(rows.some(r=>!r.length))return;
  const ns='http://www.w3.org/2000/svg';
  function dot(color:string,r:number){
    const circle=document.createElementNS(ns,'circle');
    circle.setAttribute('r',String(r));circle.setAttribute('fill',color);circle.setAttribute('stroke','white');
    svg.append(circle);
    return circle;
  }
  function line(d:string,color='#97acce',weight=1.8){
    const path=document.createElementNS(ns,'path');
    path.setAttribute('d',d);path.setAttribute('stroke',color);path.setAttribute('stroke-width',String(weight));
    svg.append(path);
    return path;
  }
  const markers:{path:SVGPathElement;length:number;tail:SVGPathElement;halo:SVGCircleElement;head:SVGCircleElement}[]=[];
  function travel(d:string,color:string){
    if(motion.matches)return;
    const path=line(d,color,2),length=path.getTotalLength();
    const tail=line(d,color,7),halo=dot(color,12),head=dot(color,6.5);
    tail.setAttribute('opacity','.18');halo.setAttribute('opacity','.17');
    for(const n of [path,tail,halo,head]){
      n.classList.add(n===halo?'halo':'moving');n.setAttribute('visibility','hidden');
    }
    markers.push({path,length,tail,halo,head});
  }
  function arrow(u:number,v:number,sign=1,color='#97acce'){
    const size=vertical?4:6;
    line('M'+point(u-sign*size,v-size*.64)+' L'+point(u,v)+' L'+point(u-sign*size,v+size*.64),color,2);
  }
  const streaming=!motion.matches&&!el('flow').classList.contains('frozen');
  const plan=planRoute(rows[0]);
  // Внутри первой фазы направление всегда вертикальное, даже на широком экране.
  for(const {from,to} of plan.links){
    const x=to.centerX,tip=to.top-4;
    const d='M'+from.centerX+' '+from.bottom+' L'+x+' '+tip;
    line(d);
    line('M'+(x-4)+' '+(tip-6)+' L'+x+' '+tip+' L'+(x+4)+' '+(tip-6),'#97acce',2);
    if(to.active&&streaming)line(d,'#4166e8',2.4).classList.add('stream');
  }
  // Шина, стрелки и анимация передачи начинаются только от последнего узла.
  rows[0]=plan.outgoing;
  const buses:number[]=[];
  for(let i=1;i<rows.length;i++){
    const left=rows[i-1],right=rows[i];
    const mid=(Math.max(...left.map(p=>p.end))+Math.min(...right.map(p=>p.start)))/2;
    buses.push(mid);
    const ys=left.concat(right).map(p=>p.mid);
    line('M'+point(mid,Math.min(...ys))+' L'+point(mid,Math.max(...ys)));
    for(const a of left)line('M'+point(a.end,a.mid)+' L'+point(mid,a.mid));
    for(const b of right){
      line('M'+point(mid,b.mid)+' L'+point(b.start-4,b.mid));
      arrow(b.start-4,b.mid);
    }
    if(i<3){
      const cross=i===1?left[0].mid:right[0].mid;
      const hub=dot('white',vertical?3:4.7);
      hub.setAttribute('stroke',i===1&&el('loop').classList.contains('used')?'#b6530c':'#90a8ce');
      hub.setAttribute('cx',String(vertical?cross:mid));hub.setAttribute('cy',String(vertical?mid:cross));
    }
    for(let k=0;k<Math.max(left.length,right.length);k++){
      const a=left[k%left.length],b=right[k%right.length];
      const d='M'+point(a.end,a.mid)+' L'+point(mid,a.mid)+' L'+point(mid,b.mid)+' L'+point(b.start-5,b.mid);
      const busy=phases[i].querySelector('.active');
      if(busy&&streaming&&
        (i!==1||phases[i].querySelectorAll('button')[k].classList.contains('active'))){
        line(d,'#4166e8',2.4).classList.add('stream');
      }
      if(route&&phase(route.from)===i-1&&phase(route.to)===i)
        travel(d,route.kind==='experience'?'#7546c7':'#3155e6');
    }
  }
  const origin=rows[phase(feedbackOrigin)];
  const source=origin.find(p=>p.failed)??origin.at(-1)!;
  const edge=vertical?svg.clientWidth-9:svg.clientHeight-45;
  const junction=buses[0],dest=rows[0][0].mid;
  const u=(source.start+source.end)/2;
  const d='M'+point(u,source.outer)+' L'+point(u,edge)+' L'+point(junction,edge)+' L'+point(junction,dest+7);
  const used=el('loop').classList.contains('used');
  const tint=used?'#bd570e':'#acbfdc';
  const drawReturn=used||mode==='design';
  if(drawReturn)line(d,tint,used?2.3:1.6).setAttribute('stroke-dasharray','5 7');
  if(vertical){
    const loop=el('loop');
    loop.style.top=(junction+7)+'px';
    loop.style.height=Math.max(0,u-junction-14)+'px';
  }else{
    el('loop').style.removeProperty('height');
    el('loop').style.removeProperty('top');
  }
  const tip=point(junction,dest+7);
  if(drawReturn)line('M'+point(junction-5,dest+14)+' L'+tip+' L'+point(junction+5,dest+14),tint);
  if(route?.kind==='rework')travel(d,'#c15708');
  if(!markers.length)return;
  const startTime=performance.now(),duration=mode==='replay'?1120/Number(select('speed').value):950;
  function tick(now:number){
    const t=Math.min(1,Math.max(0,(now-startTime)/duration));
    for(const {path,length,tail,halo,head} of markers){
      const distance=length*t*t*(3-2*t);
      const p=path.getPointAtLength(distance);
      path.setAttribute('stroke-dasharray',distance+' '+(length+1));
      tail.setAttribute('stroke-dasharray','0 '+Math.max(0,distance-38)+' '+Math.min(distance,38)+' '+(length+1));
      for(const n of [path,tail,halo,head])n.setAttribute('visibility','visible');
      for(const circle of [head,halo]){
        circle.setAttribute('cx',String(p.x));circle.setAttribute('cy',String(p.y));
      }
    }
    if(t<1)animation=requestAnimationFrame(tick);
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
verticalLayout.onchange=()=>paint();

function contents(button:HTMLButtonElement,c:Card,i:number,j?:Job){
  const signal=node('span','','signal');
  signal.setAttribute('aria-hidden','true');
  if(phase(i)===2){
    button.replaceChildren(signal,node('span',c.title));
    button.setAttribute('aria-label',c.title+' · '+c.status);
    button.title=c.title+' · '+c.status;
    return;
  }
  const local=j?.improvement&&!j.improvement.auto_merge;
  const title=i===5&&!local?'GitHub':c.title;
  const sub=c.key===baselineKey?'Тестировщик · до разработки':
    i===0?(j?.stage==='assess'?'Оценка улучшения':'План и критерии'):
    i===5?(local?'Ветка improvement':j?.pr?'PR #'+j.pr:'Pull request'):
    c.invited?'Приглашён':'В команде';
  const status=c.state==='passed'?(c.key==='lead'?'План готов':c.key===baselineKey?'Завершена':i===5&&j?label(j):'Готово'):c.status.replace(/^↶ /,'');
  button.replaceChildren(node('strong',title),node('span',sub,'sub'),node('small',status));
  if(i===1)button.prepend(signal);
  button.title=[title,sub,status].join(' · ');
}
function draw(rows:Card[][],j?:Job){
  const tiers=el('flow').querySelectorAll<HTMLElement>('.tier');
  rows.forEach((row,i)=>{
    const group=tiers[i];
    if(i===0){
      const sequential=row.length>1;
      group.style.display=sequential?'grid':'';
      group.style.gridTemplateColumns=sequential?'minmax(0, 1fr)':'';
      group.style.gridAutoFlow=sequential?'row':'';
      group.style.justifyItems=sequential?'center':'';
      group.style.rowGap=sequential?'28px':'';
    }
    const existing=new Map([...group.querySelectorAll('button')].map(b=>[b.dataset.id,b]));
    for(const [k,c] of row.entries()){
      const id=i+'/'+c.key;
      const button=existing.get(id)??document.createElement('button');
      existing.delete(id);
      button.dataset.id=id;
      button.className=c.state;
      button.setAttribute('aria-pressed',String(selected===id));
      const usage=badge(j,c.key);
      const key=JSON.stringify([usage,c,i===5?j?.state:i===0?j?.stage:null]);
      if(button.dataset.view!==key){
        button.dataset.view=key;
        button.removeAttribute('aria-label');
        contents(button,c,i,j);
        if(usage){
          (button.querySelector('small')??button).append(node('b',usage,'nodeUsage'));
          button.setAttribute('aria-label',[c.title,c.invited?'Приглашён':'',c.status,usage].filter(Boolean).join(' · '));
        }
      }
      button.onclick=()=>{
        selected=selected!==id?id:'';
        paint();
        if(selected)el('detail').scrollIntoView({block:'nearest'});
      };
      const target=group.children[k];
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
  const calls=j?.usage?j.usage.ops.filter(op=>op.role===c.key)
    .map(op=>({op,time:op.time,iteration:op.iteration??'—'})):
    (j?.timeline??[]).flatMap(f=>(f.operations??[])
      .filter(op=>op.role===c.key).map(op=>({op,time:f.time,iteration:f.iteration})));
  const key=JSON.stringify([selected,t.id,j?.id,mode,c,events.length,calls.at(-1),t.roles[role]]);
  if(box.dataset.key===key&&box.childElementCount)return;
  box.dataset.key=key;
  box.replaceChildren(node('strong',c.title+' · '+c.status));
  if(!['system','github','check'].includes(role)){
    const lead=j?j.lead_model:t.lead_model;
    const strong=role==='lead'||role==='critic'||(role==='developer'&&j?.adaptation?.strong_parts?.includes(Number(c.key.split('#')[1]??1)));
    if(mode==='replay'&&lead&&role==='developer')box.append(node('p','Модель исполнителя не записана в истории'));
    else box.append(node('p',strong&&lead?lead:[t.model.client,t.model.model].filter(Boolean).join(' · ')));
    if(mode!=='replay'&&t.roles[role])box.append(node('p','Текущая роль · '+t.roles[role]));
  }
  if(c.files.length)box.append(node('p',c.files.join('\n')));
  if(!j)return;
  const operations=node('div','');operations.id='operations';
  for(const {op,time,iteration} of calls.reverse()){
    const entry=node('details','');
    const name=op.name==='model'?'Запрос модели':op.name==='diff'?'Проверка патча':op.name==='github'?'GitHub API':'Проверка проекта';
    const result=op.ok?(op.name==='model'?'Ответ получен':'Пройдено'):'Ошибка';
    const ms=(op.elapsed_us/1000).toLocaleString('ru',{maximumFractionDigits:2});
    entry.append(node('summary',new Date(time).toLocaleTimeString('ru')+' · '+name+' · '+ms+' мс'),
      node('p','Итерация '+iteration+' · '+result));
    if(op.name==='model'){
      entry.append(node('p','Токены · '+(op.tokens??'нет данных')+' · вход '+(op.input_tokens??'—')+
        ' · из кэша '+(op.cached_tokens??'—')+' · выход '+(op.output_tokens??'—')));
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
function paint(animate:boolean|Frame=false){
  if(!team||creating||el('diagram').hidden)return;
  const replay=mode==='replay',design=mode==='design';
  const t=team, source=replay?recording:design?undefined:job;
  const events=source?.timeline??[],index=replay?cursor:events.length-1;
  const frame=events[index],prev=events[index-1];
  const j=replay&&source&&frame?atFrame(source,frame):source;
  if(j&&replay&&source?.usage)j.usage=projection({...j,usage:source.usage},true);
  const roles=j?.role_keys?.length?j.role_keys:Object.keys(t.roles);
  const action=movement(frame);
  const recent=action==='rework'?frame:undefined;
  feedbackOrigin=recent?.from&&column(recent.from)>=1?column(recent.from):4;
  const rows=handoffRows(roles,j);
  el('flow').querySelectorAll('.phase').forEach((group,i)=>{
    group.classList.toggle('returning',action==='rework'&&phase(feedbackOrigin)===i);
    group.classList.toggle('finished',i===3&&!!j&&['merged','ready'].includes(j.state));
  });
  for(const id of ['design','current','replay'])btn(id).setAttribute('aria-pressed',String(id===mode));
  btn('current').disabled=!job;
  btn('replay').disabled=!job?.timeline?.length;
  btn('replay').title=btn('replay').disabled?'Нет записанных событий':'Воспроизвести события задачи';
  el('chatTitle').textContent=replay?'Чат задачи · текущие данные':'Чат задачи';
  btn('editDesign').hidden=!design;
  btn('editDesign').disabled=t.jobs.some(x=>!['merged','stopped'].includes(x.state));
  el('player').hidden=!replay;
  el('repo').textContent=[j?.target?.repository??t.repository,j?.target?.base??t.base,t.model.model,t.source?t.source.name+' · v'+t.source.revision:''].filter(Boolean).join(' · ');
  const actor=rows.flat().find(c=>c.key===j?.history.at(-1)?.role)?.title;
  const step=action==='retry'?'↻ Повтор'+(actor?' · '+actor:''):
    action==='handoff'?'Руководитель → '+(actor??'Специалист'):
    action==='rework'?(actor??labels[frame?.from??'']??'Проверка')+' → Доработка':'';
  el('state').textContent=step||(j?label(j):'Состав команды');
  el('jobRef').hidden=!j;
  el('jobRef').textContent=j?'#'+j.id.slice(0,6):'';
  el('iteration').textContent=j?.iteration?'Итерация '+String(j.iteration).padStart(2,'0'):'';
  el('counter').hidden=!replay;
  el('taskDetails').hidden=design;
  el('mapTask').textContent=design?'Маршрут задачи':j?.messages[0]?.slice(0,100)??'Фоновая задача';
  staffing(t,j);
  renderTask(j,t.id,replay);
  const used=j?.history.some(e=>e.kind==='experience');
  el('applied').hidden=!used;
  el('learning').hidden=replay;
  el('briefs').parentElement!.hidden=replay;
  el('briefs').replaceChildren(...Object.entries(t.roles).map(([id,brief])=>node('p',(names[id]??id)+' — '+brief)));
  el('flow').classList.toggle('frozen',replay&&!timer);
  draw(rows,j);
  inspect(t,j,rows);
  const info=el('eventLine');
  info.className=frame?.kind??'';
  info.replaceChildren();
  if(design){
    info.append(node('p','Выберите роль, чтобы посмотреть её обязанности. Пунктир показывает путь возврата на доработку.'));
    if(btn('editDesign').disabled)info.append(node('small','Редактирование доступно после завершения всех открытых задач.'));
  }else if(j&&frame){
    const title=step||(frame.kind==='experience'?'Применён опыт команды':label(frame));
    const seconds=Math.max(0,Math.floor((Date.parse(frame.time)-Date.parse(events[0].time))/1000));
    const clock=replay&&events[0].kind==='start'?
      String(Math.floor(seconds/60)).padStart(2,'0')+':'+String(seconds%60).padStart(2,'0'):
      new Date(frame.time).toLocaleTimeString('ru');
    const heading=node('strong',title);
    heading.prepend(node('time',clock));
    info.classList.toggle('complete',['merged','ready'].includes(frame.state));
    info.append(heading);
    const logs=j.history.slice(prev?.history_len??0,frame.history_len);
    const note=logs.find(e=>e.kind===frame.kind)??logs.at(-1);
    const active=rows.flat().filter(c=>c.state==='active').map(c=>c.title);
    const failed=rows.flat().filter(c=>c.state==='failed').map(c=>c.title);
    const status=failed.length?'Ошибка · '+failed.join(', '):active.length?'В работе · '+active.join(', '):label(j);
    const description=note?.kind==='rework'?note.text.replace(/^На доработку[.]\s*/,''):note?.text;
    const noteText=description||status;
    if(noteText!==title)info.append(node('p',noteText));
    if(replay&&events[0].kind!=='start')info.append(node('small','Показана только доступная часть истории.'));
    if(replay){
      seek.max=String(events.length-1);seek.value=String(index);
      const ticks=el('ticks'),total=Math.max(1,events.length-1);
      ticks.style.setProperty('--played',(index/total*100)+'%');
      seek.style.setProperty('--pointer',getComputedStyle(heading).color);
      const stride=Math.ceil(events.length/(verticalLayout.matches?14:36));
      ticks.replaceChildren(...events.flatMap((e,n)=>{
        if(n%stride&&n!==total&&e.kind!=='rework'&&e.kind!=='experience')return [];
        const dot=node('i','',e.kind+(n<=index?' visited':''));
        dot.style.left=(n/total*100)+'%';
        return [dot];
      }));
      el('counter').textContent=(index+1)+' / '+events.length;
      btn('back').disabled=index===0;btn('next').disabled=index===events.length-1;
      btn('play').disabled=events.length<2;
      btn('play').textContent=timer?'Пауза':index===events.length-1?'Сначала':'Пуск';
    }
  }
  const canvas=el('flow').parentElement!;
  if(frame&&canvas.scrollWidth>canvas.clientWidth&&(!selected||animate)){
    const focus=action==='rework'?feedbackOrigin:frame.stage==='done'?(frame.state==='skipped'?0:5):column(frame.stage);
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
btn('editDesign').onclick=openEdit;
function scale(value:number){
  zoom=Math.max(60,Math.min(180,value));
  el('flow').style.zoom=String(zoom/100);btn('fit').textContent=zoom+'%';
  requestAnimationFrame(()=>connect());
}
btn('zoomIn').onclick=()=>scale(zoom+10);
btn('zoomOut').onclick=()=>scale(zoom-10);
btn('fit').onclick=()=>scale(100);
function navigate(id:string){
  creating=false;
  btn('navigation').setAttribute('aria-expanded','false');
  if(location.hash!=='#'+id)location.hash=id;
  else void refresh();
  showPanel('diagram');
  if(el('workspace').getBoundingClientRect().top<0)el('workspace').scrollIntoView();
}
function showPanel(panel:'diagram'|'overview'|'statsPanel'){
  if(timer)step(cursor);
  if(panel!=='diagram')cancelMotion();
  for(const name of ['diagram','overview','statsPanel'])el(name).hidden=name!==panel;
  btn('allTeams').setAttribute('aria-pressed',String(panel==='overview'));
  btn('statistics').setAttribute('aria-pressed',String(panel==='statsPanel'));
  if(panel==='diagram')paint();
  else if(panel==='overview')overview();
  else showStatistics();
}
function overview(){
  el('overview').replaceChildren(...teams.map(t=>{
    const button=document.createElement('button');
    const jobs=t.jobs;
    const count=(state:string)=>jobs.filter(j=>j.state===state).length;
    button.append(node('strong',t.title),node('small',t.repository),
      node('span','В работе '+count('running')+' · На паузе '+count('paused')+' · Слито '+count('merged')),
      node('small','Фоновые улучшения в работе · '+(t.improvements??[]).filter(j=>j.state==='running').length));
    button.onclick=()=>navigate(t.id);
    return button;
  }));
}
btn('allTeams').onclick=()=>showPanel(el('overview').hidden?'overview':'diagram');
btn('statistics').onclick=()=>showPanel(el('statsPanel').hidden?'statsPanel':'diagram');
btn('closeStats').onclick=()=>{showPanel('diagram');btn('statistics').focus()};
btn('navigation').onclick=()=>{
  const button=btn('navigation');
  button.setAttribute('aria-expanded',String(button.getAttribute('aria-expanded')!=='true'));
};
function conversation(t:Team,j?:Job){
  const newJob=!j||['merged','stopped','ready','skipped'].includes(j.state);
  el('candidate').hidden=!j?.patch;
  el('candidate').querySelector('pre')!.textContent=j?.patch??'';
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
  const intent=select('intent'),picker=select('destination');
  const scope=JSON.stringify([t.id,j?.id,newJob]);
  const same=picker.dataset.scope===scope;
  const previous=same?picker.value:'';
  picker.dataset.scope=scope;
  if(!same)intent.value=newJob?'start':'message';
  const projects=t.projects;
  const canStart=projects?projects.length>0:t.id===projectOwner;
  el('intentField').hidden=newJob||!canStart;
  if(!canStart)intent.value='message';
  el('send').hidden=Boolean(j?.improvement||newJob&&!canStart);
  picker.replaceChildren(...(projects??[]).map(p=>new Option(p.id+' · '+p.repository+' · '+p.base,p.id)));
  if(projects&&projects.length>1)picker.prepend(new Option('Выберите проект','',true,true));
  if(projects?.some(p=>p.id===previous))picker.value=previous;
  const choose=()=>{
    const start=intent.value==='start';
    picker.disabled=!start||!projects?.length;
    picker.required=!picker.disabled;
    el('projectField').hidden=picker.disabled;
    const target=projects?.find(p=>p.id===picker.value);
    const locked=!start&&!!j&&['publish','merge'].includes(j.stage);
    input('message').placeholder=start?'Опишите требования для новой задачи…':'Уточните требования к текущей задаче…';
    el('categoryLabel').hidden=!start;
    el('submit').textContent=start?'Поставить задачу':'Уточнить';
    btn('submit').disabled=picker.required&&!target||locked;
    el('consent').textContent=locked?'При публикации уточнения недоступны.':!start?'Команда пересмотрит критерии с учётом сообщения.':
      picker.required&&!target?'Выберите проект для новой задачи.':
      'Передать требования и нужные файлы '+(t.lead_model?'моделям '+t.model.model+' и '+t.lead_model:'модели')+', открыть PR и автоматически слить в '+(target??t).repository+' · '+(target??t).base;
  };
  intent.onchange=picker.onchange=choose;
  choose();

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
  const buttons=document.querySelectorAll<HTMLButtonElement>('button:enabled');
  buttons.forEach(b=>b.disabled=true);
  el('live').textContent='Сохраняю…';
  try{
    await request('factories/update',{team:team!.id,title,roles});
    closeEdit();
  }catch(e){err.textContent=String(e)}
  finally{busy=false;buttons.forEach(b=>b.disabled=false);await refresh()}
}
let linked:{team:string;id:string}|undefined;
function showStatistics(){
  if(!team)return;
  pause();
  const t=team;
  openStats(t,id=>{
    linked={team:t.id,id};
    navigate(id);
    setMode('current');
  });
}
el('diagram').addEventListener('click',e=>{
  if(timer&&e.target instanceof Element&&e.target.closest('#loop,[data-formula]'))step(cursor);
});
initAnalytics();
let projectOwner:string|undefined;
const repositoryKey=(name:string)=>name.toLowerCase().replace(/\.git$/,'');
async function refresh(){
  const ticket=++epoch;
  try{
    const data=await request<Index>('factories');
    if(ticket!==epoch)return;
    const id=location.hash.slice(1);
    const t=data.teams.find(x=>x.id===id||(linked?.id===id&&x.id===linked.team)||x.improvements?.some(j=>j.id===id)||x.jobs.some(j=>j.id===id))??data.teams[0];
    const pinned=recording?.team===t?.id?recording?.id:undefined;
    const historical=linked?.id===id&&linked.team===t?.id?{id,rev:-1,measurements:undefined}:undefined;
    const current=t?.jobs.find(j=>j.id===id)??t?.improvements?.find(j=>j.id===id)??historical??
      t?.jobs.find(j=>j.id===pinned)??t?.jobs[0];
    let j=job;
    if(!current)j=undefined;
    else if(!j||j.id!==current.id||(current.rev>=0&&(j.rev!==current.rev||!j.usage||current.measurements!==j.measurements))){
      const path='factories/'+encodeURIComponent(current.id);
      const [updated,usage]=await Promise.all([request<Job>(path),request<Report>(path+'/usage').catch(()=>undefined)]);
      // Job and usage reads may straddle a concurrent worker checkpoint.
      if(updated.rev===usage?.rev)updated.usage=usage;
      updated.measurements=current.measurements;
      j=updated;
    }
    if(ticket!==epoch)return;
    const overviewChanged=!el('overview').hidden&&JSON.stringify(teams)!==JSON.stringify(data.teams);
    teams=data.teams;
    const previousOwner=projectOwner;
    const target=data.target;
    projectOwner=target?[...data.teams].reverse().find(x=>repositoryKey(x.repository)===repositoryKey(target.repository)&&x.base===target.base)?.id:undefined;
    const free=!!target&&!projectOwner;
    el('new').hidden=el('clone').hidden=!free;
    if(target)btn('clone').title='Клонировать в '+target.repository+' · '+target.base;
    if(!free)creating=false;
    const setup=creating||!t;
    const entering=el('workspace').hidden;
    if(setup){pause();recording=undefined;mode='current'}
    if(setup||editing&&team?.id!==t.id)closeEdit();
    el('teams').replaceChildren(...data.teams.map(x=>item(x.id,x.title,x.jobs.length?label(x.jobs[0]):x.repository,!setup&&x.id===t.id)));
    if(!data.teams.length)el('teams').textContent='Пока нет фабрик';
    el('jobsCard').hidden=el('conversation').hidden=setup;
    el('workspace').hidden=setup;
    el('backgroundCard').hidden=setup||!t?.improvements?.length;
    el('background').replaceChildren(...(t?.improvements??[]).map(x=>item(x.id,x.title,label(x),x.id===j?.id)));
    el('create').hidden=!setup;
    el('target').textContent=data.target?[data.target.repository,data.target.base,data.target.paths.join(', ')].join(' · '):'Серверу требуется FABRIC_DEVELOPMENT_FILE с настройками проекта.';
    (el('build') as HTMLButtonElement).disabled=!free||busy;
    if(!setup){
      if(team?.id!==t.id||job?.id!==j?.id)input('message').value='';
      el('jobs').replaceChildren(...t.jobs.map(x=>item(x.id,x.title,(x.project?x.project+' · ':'')+label(x),x.id===j?.id)));
      if(!t.jobs.length)el('jobs').textContent='Поставьте задачу в чате';
      const changed=entering||job?.id!==j?.id||team?.id!==t.id;
      const update=job!==j||changed||previousOwner!==projectOwner||JSON.stringify(team?.projects)!==JSON.stringify(t.projects)||JSON.stringify(team?.jobs)!==JSON.stringify(t.jobs)||team?.title!==t.title||JSON.stringify(team?.roles)!==JSON.stringify(t.roles);
      const experience=JSON.stringify(team?.experience)!==JSON.stringify(t.experience);
      const last=job?.timeline?.at(-1)?.seq;
      if(update){el('title').textContent=t.title;conversation(t,j)}
      team=t;job=j;
      if(changed){
        el('taskMetrics').removeAttribute('open');
        setMode(j?'current':'design');
        if(el('diagram').hidden)showPanel('diagram');
      }else if(overviewChanged)overview();
      else if(mode!=='replay'&&(update||experience)){
        paint(mode==='current'&&liveHandoff(j?.timeline??[],last));
      }
    }
    el('live').textContent='Обновлено '+new Date().toLocaleTimeString('ru');
  }catch(e){el('live').textContent='Связь прервана';el('error').textContent=String(e)}
}
async function send(action:string,body:object){
  if(busy)return;
  busy=true;++epoch;
  el('error').textContent='';
  const buttons=document.querySelectorAll<HTMLButtonElement>('button:enabled');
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
  const project=select('destination').value||undefined;
  if(select('intent').value==='start')void send('start',{team:team!.id,message,project,category:select("category").value});
  else if(job)void send('message',{job:job.id,rev:job.rev,message});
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
