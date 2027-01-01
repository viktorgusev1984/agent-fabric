import {planning} from './planning.js';
import {badge,checksTotal,contextGrowth,missingUsage,initAnalytics,openStats,renderTask,retryDetail,roleTokenCosts,sessionEstimate,turnDetail} from './analytics.js';
import {projection,type Report} from './metrics.js';
import {findingDetails,tune,ruleDetails,roleCounts,sessionCounts,TurnFeed,type TurnEvent,cardEvents,returnedToLead,reworkRoute,latestAssignments,matchesAssignment,assignmentChains,type Link,atFrame,baselineKey,column,phase,planRoute,handoffRows,label,labels,liveHandoff,transition,movement,movementTitle,type Card,type Frame,type Job} from './timeline.js';
import {observed,pausedRecommendation,budgetBadges,budgetTerms,type Budget,deliveryTerms,type MergePolicy,type Summary,assignmentView,liveAction,liveDetail,toolTrace,incidentText,jobJournal,operationError,withSessionDetails,type Setup} from './timeline.js';
type Experience={learned:string[];samples:number;saved:number;reviewed:number};
type FixChecks=Record<string,{method:'paired'|'independent';criteria:string[]}>;
type Team={setups?:Record<string,Setup>;lead_model?:string;developer_model?:string;projects?:{id:string;repository:string;base:string;merge:MergePolicy;max_iterations:number|null;budget?:Budget|null;fix_checks?:FixChecks}[];experience?:Experience;id:string;repository:string;base:string;title:string;source:{name:string;revision:number}|null;roles:Record<string,string>;model:{model:string;client?:string};jobs:Summary[];improvements?:Summary[]};
type FactoryTemplate={id:string;title:string;description:string;example:string;result:string;roles:Record<string,string>;setups:Record<string,Setup>};
type TemplateCatalog={check:string|null;items:FactoryTemplate[];clients:{client:string;model:string}[];default:string|null;requirements:string;blocked:string|null;warning:string|null};
type Emergency={blocked:boolean;pending:boolean;rev:number;paused:number;changed:string};
type Queue={rev:number;limit:number;max:number;running:number;pending:string[]};
type BoardEvent={job:string;external:string;event:string;created:string;status?:string;verified?:string;pending:boolean;error?:string;attempts:number};
type Adapter={id:string;enabled?:boolean;phase?:string;checked?:string;failures?:number;open?:number;max_open?:number;
  recent?:BoardEvent[];routes?:{team:string;project?:string;prefix:string;prompt:string}[];failed?:number;kind?:'agent'|'jira';pending?:number;error?:string;};
type Index={queue:Queue;adapters:Adapter[];emergency:Emergency;templates:TemplateCatalog;target:{repository:string;base:string;paths:string[];merge:MergePolicy;max_iterations:number|null;budget?:Budget|null;fix_checks?:FixChecks}|null;teams:Team[]};
const el=(id:string)=>document.getElementById(id)!;
const select=(id:string)=>el(id) as HTMLSelectElement;
const input=(id:string)=>el(id) as HTMLTextAreaElement;
const names:Record<string,string>={'planner#lead':'Планировщик','advisor#recovery':'Приглашённый специалист',lead:'Руководитель',tester:'Тестировщик',[baselineKey]:'Входная проверка',developer:'Разработчик',critic:'Критик',owner:'Вы',github:'GitHub',system:'Система'};
let job:Job|undefined,team:Team|undefined,creating=false,busy=false,epoch=0;
function node(tag:string,text:string,cls=''){
  const n=document.createElement(tag); n.textContent=text; n.className=cls; return n;
}
async function request<T>(path:string,body?:object):Promise<T>{
  const poll=path==='factories'||path.endsWith('/live');
  const response=await fetch('/api/'+path,body?{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)}:poll?{signal:AbortSignal.timeout(25000)}:{});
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
function renderMemory(j:Job|undefined,rows:Card[][]){
  const box=el('projectMemory') as HTMLDetailsElement;
  const memory=j?.project_memory;
  box.hidden=!memory;
  if(!j||!memory)return;
  if(box.dataset.job!==j.id)box.open=false;
  box.dataset.job=j.id;
  const {saved,inherited}=memory;
  const counts=[
    inherited.length?'получено '+inherited.length:'',
    saved.length?'сохранено '+saved.length:'',
  ].filter(Boolean);
  const title='Память проекта · '+(counts.join(' · ')||'пока пусто');
  const summary=box.querySelector('summary')!;
  if(summary.textContent!==title)summary.textContent=title;
  const body=box.querySelector('div')!;
  body.replaceChildren();
  if(!counts.length)body.append(node('p','Здесь появятся заметки агентов и вывод критика после подтверждения слияния.'));
  for(const note of [...saved,...inherited]){
    const current=note.job===j.id;
    const author=(current?rows.flat().find(c=>c.key===note.role)?.title:undefined)??names[note.role]??note.role;
    const origin=note.source==='merge'?'После слияния · '+author:'По инициативе агента · '+author;
    const line=node('small',origin+' · '+new Date(note.time).toLocaleString('ru',{dateStyle:'short',timeStyle:'short'}));
    if(!current){
      const link=node('a',note.pr?'PR #'+note.pr:'Задача #'+note.job.slice(0,6)) as HTMLAnchorElement;
      link.href='#'+note.job;
      line.prepend('Передано команде · ',link,' · ');
    }else if(note.pr)line.append(' · PR #'+note.pr);
    body.append(line,node('p',note.text));
  }
}
function staffing(t:Team,j?:Job){
  const a=j?.adaptation;
  const parts=a?.parts??[];
  const history=j?.history??[];
  const events=history.filter(e=>e.parts||e.role==='lead'&&/Назначил разработчиков|подключил помощь|Разделил работу/.test(e.text));
  const hired=Math.max(0,parts.length-1);
  const source=el('sourceJob') as HTMLAnchorElement;
  source.hidden=!j?.improvement;
  if(j?.improvement){
    source.href='#'+j.improvement.source;
    source.textContent='← Исходная задача';
  }
  el('taskName').textContent=j?.improvement?'В фоне · '+(j.messages[0]??'Оценка улучшения'):history.find(e=>e.role==='owner')?.text??'Состав фабрики';
  el('progress').textContent=parts.length>1?'Готово частей '+a!.current+' из '+parts.length+' · Приглашено '+hired:'';
  const back=returnRoute?.event;
  el('loop').classList.toggle('used',returnedToLead(j?.timeline??[]));
  el('loop').textContent=!back?'На доработку':back.seq===j?.rev?'↶ На доработку':'↶ Идёт доработка';
  el('appointments').hidden=!events.length;
  el('hires').replaceChildren(...events.map(e=>node('p',new Date(e.time).toLocaleString('ru')+' · '+e.text+
    (e.parts??[]).map((files,i)=>'\nРазработчик'+(e.parts!.length===1?'':' '+(i+1))+' — '+files.join(', ')).join(''))));
  const e=t.experience;
  const box=el('experience');
  const badge=node('strong','Опыт команды · '+(e?.learned.length??0)+' файлов');
  badge.id='learned';
  box.replaceChildren(badge);
  const rule=ruleDetails(j);
  if(rule){
    const pinned=node('div','');
    pinned.append(node('strong','Подсказка руководителю при запуске · '+rule.version),
      node('p',rule.scope),node('p',rule.paths.join(' · ')),
      node('p',rule.basis+' Текущая задача сохраняет свой снимок.'));
    if(!rule.sources.length)pinned.append(node('p','Источники не записаны.'));
    for(const id of rule.sources){
      const link=node('a','Исходная задача #'+id.slice(0,8)) as HTMLAnchorElement;
      link.href='#'+id;
      pinned.append(link,node('br',''));
    }
    pinned.append(node('p','Для отмены в новых задачах проверьте текущую версию и подставьте значение rev вместо N.'),
      node('code',rule.status),node('br',''),node('code',rule.cancel));
    box.prepend(pinned);
  }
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
const preparation=planning(request);
const svg=el('flow').querySelector('svg')!;
const verticalLayout=matchMedia('(max-width:760px)');
const motion=matchMedia('(prefers-reduced-motion: reduce)');
let animation=0;
function cancelMotion(){
  cancelAnimationFrame(animation);
  svg.querySelectorAll('.moving,.halo').forEach(n=>n.remove());
}
let workLinks:Link[]=[];
let returnRoute:ReturnType<typeof reworkRoute>;
let recovering=false;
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
  function boundsOf(b:Element){
    const rect=b.getBoundingClientRect();
    const x=(rect.left-bounds.left)*scale,y=(rect.top-bounds.top)*scale;
    const w=rect.width*scale,h=rect.height*scale;
    return {
      key:b.getAttribute('data-id')?.slice(2),
      start:vertical?y:x,end:vertical?y+h:x+w,
      left:x,right:x+w,centerY:y+h/2,
      mid:vertical?x+w/2:y+h/2,outer:vertical?x+w:y+h,
      centerX:x+w/2,top:y,bottom:y+h,active:b.matches('.active,:has(.active)'),failed:b.matches('.failed,:has(.failed)'),
      passed:b.matches('.passed,.finished > .check-panel')
    };
  }
  const rows=phases.map(group=>[...group.querySelectorAll(':scope > .tier > :is(button,.snapshot),:scope > .check-panel')].map(boundsOf));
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
  function arrow(u:number,v:number,color='#97acce'){
    const size=vertical?4:6;
    line('M'+point(u-size,v-size*.64)+' L'+point(u,v)+' L'+point(u-size,v+size*.64),color,2);
  }
  const streaming=!motion.matches&&!el('flow').classList.contains('frozen');
  const colors={waiting:'#97acce',passed:'#159575',active:'#3155e6'};
  type Progress=keyof typeof colors;
  function progress(target:ReturnType<typeof boundsOf>,blocked=false):Progress{
    return blocked?'waiting':target.active?'active':target.passed?'passed':'waiting';
  }
  function connection(d:string,from:string,to:string,state:Progress,focused=false){
    const path=line(d,colors[state],focused?3.5:state==='waiting'?1.8:2.5);
    path.dataset.from=from;path.dataset.to=to;path.dataset.state=state;
    if(state==='active'&&streaming)line(d,'#adceff',2.5).classList.add('stream');
    return path;
  }
  const plan=planRoute(rows[0]);
  // Внутри первой фазы направление всегда вертикальное, даже на широком экране.
  for(const {from,to} of plan.links){
    if(to.key==='planner#lead'&&to.passed){
      const x=from.centerX,tip=from.bottom+4;
      const d='M'+to.centerX+' '+to.top+' V'+(to.top+tip)/2+' H'+x+' V'+tip;
      connection(d,to.key,'lead','passed');
      line('M'+(x-4)+' '+(tip+6)+' L'+x+' '+tip+' L'+(x+4)+' '+(tip+6),colors.passed,2);
      continue;
    }
    // The lead orders the baseline check. Bypass the planner on the side
    // opposite the consultation route when all three cards are visible.
    if(to.key===baselineKey&&rows[0].some(p=>p.key==='planner#lead')){
      const side=vertical?1:-1;
      const start=vertical?from.right:from.left;
      const edge=vertical?Math.max(...rows[0].map(p=>p.right)):Math.min(...rows[0].map(p=>p.left));
      const x=(vertical?to.right:to.left)+side*4,y=to.centerY;
      const d='M'+start+' '+from.centerY+' H'+(edge+side*10)+' V'+y+' H'+x;
      const state=progress(to);
      connection(d,'lead',baselineKey,state);
      line('M'+(x+side*6)+' '+(y-4)+' L'+x+' '+y+' L'+(x+side*6)+' '+(y+4),colors[state],2);
      continue;
    }
    const x=to.centerX,tip=to.top-4;
    const d='M'+from.centerX+' '+from.bottom+' V'+(from.bottom+tip)/2+' H'+x+' V'+tip;
    const state=progress(to);
    connection(d,from.key??'lead',to.key??baselineKey,state);
    line('M'+(x-4)+' '+(tip-6)+' L'+x+' '+tip+' L'+(x+4)+' '+(tip-6),colors[state],2);
  }
  const acceptance=rows.length-2;
  const nodes=new Map<string,{pos:ReturnType<typeof boundsOf>;lane:number}>();
  const entry=recovering?rows[0][0]:plan.outgoing[0];
  nodes.set('plan',{pos:entry,lane:0});
  nodes.set('acceptance',{pos:rows[acceptance][0],lane:acceptance});
  nodes.set('github',{pos:rows.at(-1)![0],lane:acceptance+1});
  phases.forEach((group,lane)=>{
    if(!lane||lane>=acceptance)return;
    group.querySelectorAll<HTMLElement>('button,.snapshot').forEach((b,k)=>{
      nodes.set(b.dataset.id?.slice(2)??'snapshot',{pos:rows[lane][k],lane});
    });
  });
  const selectedKey=selected.startsWith('1/')?selected.slice(2):'';
  const links=[...workLinks,{from:'acceptance',to:'github'}];
  // Draw a dependency only when both endpoints exist in this frame.
  // Bypass intermediate columns in the empty margin above/below the nodes.
  const joins=new Map<string,[number,number,string]>();
  const junction=((vertical?rows[0].at(-1)!:entry).end+rows[1][0].start)/2;
  // Stacked phone cards use side ports. Route between groups in the gap,
  // never through other specialists in the same column.
  const stacked=(lane:number)=>vertical&&lane>0&&lane<acceptance&&
    rows[lane].some(p=>p.top>rows[lane][0].bottom);
  const split=links.filter(l=>l.from==='plan').length>1;
  // Shared branches are drawn back to front so a waiting sibling cannot mask live work.
  const rank={waiting:0,passed:1,active:2};
  const routes=links.flatMap(link=>{
    const a=nodes.get(link.from),b=nodes.get(link.to);
    if(!a||!b||a.lane>=b.lane)return [];
    return [{link,a,b,state:progress(b.pos,a.pos.failed&&link.from!=='plan')}];
  });
  for(const {link,a,b,state} of routes.sort((a,b)=>rank[a.state]-rank[b.state])){
    const {from,to}=link;
    const incoming=links.filter(l=>l.to===to);
    const offset=to==='acceptance'?0:(incoming.indexOf(link)-(incoming.length-1)/2)*10;
    const out=stacked(a.lane),into=stacked(b.lane);
    const viaLead=vertical&&from==='plan'&&entry!==rows[0].at(-1);
    const x=a.pos.end,y=a.pos.mid,u=b.pos.start-5,v=b.pos.mid+offset;
    const fork=from==='plan'&&split,merge=to==='acceptance'&&incoming.length>1;
    const branch=fork?junction:(Math.max(...rows[b.lane-1].map(p=>p.end))+b.pos.start)/2;
    const adjacent=b.lane===a.lane+1;
    let d='M'+point(x,y);
    if(out||into||viaLead){
      const gap=adjacent?branch:(rows[a.lane].at(-1)!.end+rows[a.lane+1][0].start)/2;
      if(out||viaLead){
        const right=a.pos.right,exit=a.pos.centerY+(viaLead?14:0);
        d='M'+point(exit,right)+' L'+point(exit,right+9)+' L'+point(gap,right+9);
      }else d+=' L'+point(gap,y);
      if(into){
        const left=b.pos.left;
        d+=' L'+point(gap,left-12)+' L'+point(b.pos.centerY+offset,left-12)+' L'+point(b.pos.centerY+offset,left-3);
      }else{
        if(!adjacent)d+=' L'+point(gap,svg.clientWidth-30)+' L'+point(branch,svg.clientWidth-30);
        d+=' L'+point(branch,v)+' L'+point(u,v);
      }
    }else if(!adjacent){
      const bypass=from==='plan'?(vertical?35:46):(vertical?svg.clientWidth-29:svg.clientHeight-66);
      const end=merge?branch:u-10;
      d+=' L'+point(x+10,y)+' L'+point(x+10,bypass)+' L'+point(end,bypass)+' L'+point(end,v)+' L'+point(u,v);
    }else if(y!==v){
      d+=' L'+point(branch,y)+' L'+point(branch,v)+' L'+point(u,v);
    }else{
      d+=' L'+point(u,y);
    }
    const color=colors[state];
    if(fork&&!viaLead)joins.set('fork',[branch,y,color]);
    if(merge)joins.set('merge',[branch,v,color]);
    const focused=!!selectedKey&&(from===selectedKey||to===selectedKey);
    const path=connection(d,from,to,state,focused);
    if(selectedKey&&!focused&&state==='waiting')path.setAttribute('opacity','.35');
    if(into){
      const tip=b.pos.left-3,mid=b.pos.centerY+offset;
      line('M'+(tip-4)+' '+(mid-3)+' L'+tip+' '+mid+' L'+(tip-4)+' '+(mid+3),color);
    }else if(!merge||incoming[0]===link)arrow(u,v,color);
    if(route&&state==='active'&&((route.from===0&&from==='plan')||(route.from===1&&to==='acceptance')||
        (route.from===4&&to==='github'))&&route.kind!=='rework'&&!a.pos.failed)
      travel(d,route.kind==='experience'?'#7546c7':'#3155e6');
  }
  for(const [x,y,color] of joins.values()){
    const circle=dot('white',4);
    circle.setAttribute('stroke',color);
    circle.setAttribute('cx',String(vertical?y:x));
    circle.setAttribute('cy',String(vertical?x:y));
  }
  // Consultations enter the lead opposite the review return. Route around
  // the outside of the check panel, aligned with the individual requester.
  const lead=rows[0][0];
  const topRail=Math.min(...rows.flat().map(p=>p.top))-23;
  const flow=el('flow');
  const requests=[...flow.querySelectorAll<HTMLElement>('button[data-question]')];
  // Keep the unused routes visible without assigning a question to a worker.
  if(!flow.querySelector('.work [data-question]'))requests.push(flow.querySelector<HTMLElement>('.work .tier')!);
  if(!flow.querySelector('.check-panel [data-question]'))requests.push(flow.querySelector<HTMLElement>('.check-panel')!);
  const unused=new Set(flow.querySelectorAll<HTMLButtonElement>('.questionTag'));
  function tag(group:string,x:number,y:number,source:HTMLElement,side=false){
    let b=flow.querySelector<HTMLButtonElement>('.questionTag[data-group="'+group+'"]');
    if(!b){
      b=document.createElement('button');
      b.type='button';b.className='questionTag';b.dataset.group=group;
      b.textContent='Уточнение';
      flow.append(b);
    }else unused.delete(b);
    b.disabled=!source.dataset.question;
    b.classList.toggle('side',side);
    b.classList.toggle('pending',source.dataset.question==='active');
    b.style.left=x+'px';b.style.top=y+'px';
    const shared=vertical&&requests.filter(r=>r.dataset.question).length>1;
    b.title='Уточнение · '+(b.disabled?'Обращений пока нет':shared?'Все обращения':source.title.split(' · ')[0]);
    b.setAttribute('aria-label',b.title);
    b.onclick=()=>{
      pause();
      selected=shared?'0/lead':source.dataset.id!;
      paint();
      const thread=el('detail').querySelector('details.consultation');
      thread?.setAttribute('open','');
      thread?.scrollIntoView({block:'nearest'});
    };
  }
  const priority=(b:HTMLElement)=>b.dataset.question==='active'?2:b.dataset.question?1:0;
  requests.sort((a,b)=>priority(a)-priority(b));
  for(const button of requests){
    const p=boundsOf(button),panel=button.closest('.check-panel');
    const key=button.dataset.id?.slice(2)??(panel?'acceptance':'work');
    const active=button.dataset.question==='active',used=!!button.dataset.question;
    const left=panel?rows[acceptance][0].left:p.left;
    const color=active?colors.active:used?'#7352bd':'#91a7ca';
    let d:string,head:string,x=left,y=p.centerY-10;
    if(vertical){
      const rail=lead.left-13,tip=lead.left-3;
      const beside=left>lead.left+4;
      if(beside){x=p.centerX;y=p.top}
      d='M'+x+' '+y+(beside?' V'+(y-8):'')+' H'+rail+' V'+lead.centerY+' H'+tip;
      head='M'+(tip-5)+' '+(lead.centerY-3)+' l5 3 -5 3';
      tag('mobile',rail,(lead.centerY+y)/2,button,true);
    }else if(key===baselineKey){
      x=p.right;
      const tip=lead.right+3;
      d='M'+x+' '+y+' H'+(x+13)+' V'+lead.centerY+' H'+tip;
      head='M'+(tip+5)+' '+(lead.centerY-3)+' l-5 3 5 3';
      tag('baseline',x+13,(lead.centerY+y)/2,button,true);
    }else{
      // Separate development and acceptance so a new live question
      // doesn't cover an earlier developer's route.
      const tip=lead.top-4,port=lead.centerX+(panel?-9:9);
      const rail=topRail-(panel?34:0);
      const first=!used||!panel&&button.parentElement?.firstElementChild===button;
      if(first){x=p.centerX;y=p.top}
      d='M'+x+' '+y+(first?'':' H'+(left-11))+' V'+rail+' H'+port+' V'+tip;
      head='M'+(port-4)+' '+(tip-6)+' l4 6 4 -6';
      tag(panel?'acceptance':'work',(port+(first?x:left-11))/2,rail,button);
    }
    const weight=used?2.2:1.8;
    const path=line(d,color,weight);
    path.dataset.from=key;path.dataset.to='lead';path.dataset.kind='consultation';
    path.dataset.state=button.dataset.question??'waiting';
    path.setAttribute('stroke-dasharray','5 7');
    if(active&&streaming)path.classList.add('stream');
    line(head,color,weight);
    const origin=dot(color,used?3.8:3);
    origin.setAttribute('cx',String(x));origin.setAttribute('cy',String(y));
  }
  unused.forEach(b=>b.remove());
  const source=rows[acceptance][0];
  const edge=vertical?svg.clientWidth-13:svg.clientHeight-36;
  const u=(source.start+source.end)/2;
  const loop=el('loop');
  const tint=loop.classList.contains('used')?'#d96a16':'#91a7ca';
  function returnArrow(x:number,y:number,side:boolean,weight:number){
    const wing=(s:number)=>side?point(x+s,y+6):point(x+6,y+s);
    line('M'+wing(-4)+' L'+point(x,y)+' L'+wing(4),tint,weight);
  }
  let nearest=0;
  // The lead receives review feedback even when a baseline follows the plan.
  // Explicit recipients from older recordings remain visible in replay.
  const weight=returnRoute?2.3:1.8;
  for(const key of returnRoute?.targets??['lead']){
    const target=key==='lead'?{pos:rows[0][0],lane:0}:nodes.get(key);
    if(!target||target.lane>=acceptance)continue;
    const {pos,lane}=target;
    // With a baseline, approach the lead from the outside so the lines don't cross.
    const direct=key==='lead'&&(vertical||rows[0].length===1);
    const outside=key==='lead'&&!direct;
    const side=direct||stacked(lane);
    const turn=outside?pos.start-16:direct?(pos.start+pos.end)/2:side?pos.centerY-12:pos.end+15;
    const x=outside?pos.start-3:side?turn:pos.end+3,y=side?pos.outer+3:outside?pos.mid:pos.mid+20;
    const d='M'+point(u,source.outer)+' L'+point(u,edge)+' L'+point(turn,edge)+' L'+point(turn,y)+(side?'':' L'+point(x,y));
    const path=line(d,tint,weight);
    path.setAttribute('stroke-dasharray','5 7');
    path.dataset.from='acceptance';path.dataset.to=key;
    path.dataset.state=returnRoute?'active':loop.classList.contains('used')?'passed':'waiting';
    if(outside)arrow(x,y,tint);
    else returnArrow(x,y,side,weight);
    if(returnRoute&&streaming)path.classList.add('stream');
    nearest=Math.max(nearest,turn);
    if(route?.kind==='rework')travel(d,tint);
  }
  loop.hidden=!nearest;
  if(!loop.hidden){
    const center=(nearest+u)/2;
    loop.style.left=(vertical?edge:center)+'px';
    loop.style.top=(vertical?center:edge)+'px';
  }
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
let geometry='';
new ResizeObserver(()=>{
  const key=[svg.clientWidth,svg.clientHeight].join('/');
  if(geometry!==key){geometry=key;connect()}
}).observe(el('flow'));
motion.onchange=()=>connect();
verticalLayout.onchange=()=>paint();

function contents(button:HTMLButtonElement,c:Card,i:number,j?:Job){
  const signal=node('span','','signal');
  const counts=c.counts??'';
  const detail=liveDetail(c.signal);
  signal.setAttribute('aria-hidden','true');
  if(phase(i)===2){
    const text=node('span',c.title);
    if(c.waitReason)text.append(node('span',c.waitReason,j?.workers?.advisory&&i===column(j.stage)?'liveAction':'waitReason'));
    if((c.state==='active'&&c.status!=='В работе')||c.status==='Ждёт руководителя')text.append(node('span',c.status,'liveAction'));
    if(counts)text.append(node('span',counts,'sessionCounts'));
    if(detail)text.append(node('span',detail,'liveDetail'));
    if(c.consultation)text.append(node('span',c.consultation,'consultation'));
    button.replaceChildren(signal,text);
    button.title=[c.title,c.waitReason??c.status,counts,detail,c.consultation].filter(Boolean).join(' · ');
    button.setAttribute('aria-label',button.title);
    return;
  }
  const local=j?.improvement&&!j.improvement.auto_merge;
  const title=i===5&&!local?'GitHub':c.title;
  const sub=counts?counts:
    c.signal?'Без инструментов':c.key===baselineKey?'До разработки':
    c.key==='advisor#recovery'?'Приглашён':
    i===0?(j?.stage==='assess'?'Оценка улучшения':'План и критерии'):
    i===5?(local?'Ветка improvement':j?.pr?'PR #'+j.pr:'Pull request'):
    c.files.length?c.files[0].split('/').at(-1)!+(c.files.length>1?' +'+(c.files.length-1):''):
    i===1&&!c.key.startsWith('developer')?'По файлам':
    c.invited?'Приглашён':'В команде';
  const status=c.state==='passed'?(c.key==='lead'?'План готов':c.key==='advisor#recovery'||c.key==='planner#lead'?c.status:c.key===baselineKey?'Готово':i===5&&j?label(j):'Готово'):(c.waitReason??c.status).replace(/^[↶!] /,'');
  const state=node('small','');
  state.append(node('span',status,'reason'));
  button.replaceChildren(node('strong',title),node('span',sub,counts?'sub sessionCounts':'sub'),state);
  if(detail)state.before(node('span',detail,'liveDetail'));
  if(c.consultation)state.before(node('span',c.consultation,'consultation'));
  if(i===1)button.prepend(signal);
  button.title=[title,sub,status,detail,c.consultation,c.session&&toolTrace(c.session)].filter(Boolean).join(' · ');
}
function draw(rows:Card[][],j?:Job){
  const flow=el('flow'),acceptance=el('acceptance');
  const {lanes,links,snapshot}=assignmentChains(rows[1],j);
  workLinks=links;
  el('checksTotal').textContent=checksTotal();
  recovering=j?.stage==='develop'&&(!!j.workers?.recovery?.length||
    !!j.workers?.revision?.length||returnRoute?.targets.includes('lead')||j.timeline?.at(-1)?.kind==='handoff');
  const layout=JSON.stringify([snapshot,...lanes.map(l=>l.title)]);
  if(flow.dataset.layout!==layout){
    flow.dataset.layout=layout;
    flow.querySelectorAll('.work').forEach(n=>n.remove());
    for(const lane of lanes){
      const group=node('div','','phase work');
      group.append(node('h3',lane.title),node('div','','tier developers'));
      if(snapshot&&lane===lanes[0]){
        const source=node('div','Снимок файлов','snapshot');
        source.title='Текущая версия файлов с сохранёнными правками прошлых попыток';
        group.lastElementChild!.append(source);
      }
      flow.insertBefore(group,acceptance);
    }
    flow.style.setProperty('--lanes',String(lanes.length));
  }
  const columns=[rows[0],...lanes.map(l=>l.cards),...rows.slice(2)];
  const tiers=flow.querySelectorAll<HTMLElement>('.tier');

  columns.forEach((row,n)=>{
    const i=n===0?0:n<=lanes.length?1:n-lanes.length+1;
    const group=tiers[n];
    group.dataset.stage=String(i);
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
      if(c.key!=='lead'&&c.consultation){
        button.dataset.question=j?.workers?.consultation?.[0]?.requester===c.key?'active':'passed';
      }else delete button.dataset.question;
      button.className=c.planned?'planned':c.state;
      button.setAttribute('aria-pressed',String(selected===id));
      const usage=badge(c.key,i);
      const key=JSON.stringify([usage,c,i===5?j?.state:i===0?j?.stage:null]);
      if(button.dataset.view!==key){
        button.dataset.view=key;
        button.removeAttribute('aria-label');
        contents(button,c,i,j);
        if(usage){
          (button.querySelector('small')??button).append(node('b',usage,'nodeUsage'));
          button.setAttribute('aria-label',[c.title,c.invited?'Приглашён':'',c.waitReason??c.status,c.counts,liveDetail(c.signal),c.consultation,usage].filter(Boolean).join(' · '));
        }
      }
      button.onclick=()=>{
        selected=selected!==id?id:'';
        paint();
        if(selected)el('detail').scrollIntoView({block:'nearest'});
      };
      const target=group.children[k+Number(snapshot&&n===1)];
      if(target!==button)group.insertBefore(button,target??null);
    }
    existing.forEach(b=>b.remove());
  });
}
function turnHistory(box:HTMLElement,session:Card['session'],open=false,partial=false){
  const turns=session?.usage_by_turn;
  if(!session)return;
  const missing=partial?missingUsage(session.turns,turns):'';
  if(missing)box.append(node('p',missing));
  if(!turns?.length)return;
  const history=document.createElement('details');
  history.className='turnHistory';
  history.open=open;
  history.append(node('summary','Расход токенов по ходам · '+turns.length+' из '+session.turns));
  const growth=contextGrowth(turns);
  if(growth)history.append(node('p',growth));
  for(const turn of [...turns].reverse()){
    const tools=session.tools.filter(tool=>tool.turn===turn.turns).map(tool=>tool.name+(tool.ok===false?' ×':''));
    history.append(node('p',[turnDetail(turn),tools.join(', ')].filter(Boolean).join(' · ')));
  }
  box.append(history);
}
function inspect(t:Team,j:Job|undefined,rows:Card[][]){
  const box=el('detail');
  const c=rows.flatMap((row,i)=>row.filter(c=>selected===i+'/'+c.key))[0];
  box.hidden=!c;
  if(!c){selected='';box.replaceChildren();return}
  const role=c.key.split('#')[0];
  const stage=Number(selected.split('/')[0]);
  const events=j?cardEvents(j,c.key,stage):[];
  const assigned=(op:{role:string;stage?:string})=>c.key==='system'?op.stage==='check':
    op.role===c.key&&matchesAssignment(c.key,stage,op.stage);
  const calls=j?.usage?j.usage.ops.filter(assigned)
    .map(op=>({op,time:op.time,iteration:op.iteration??'—'})):
    (j?.timeline??[]).flatMap(f=>(f.operations??[])
      .filter(op=>assigned({...op,stage:op.stage??f.from??f.stage})).map(op=>({op:{...op,seq:f.seq},time:f.time,iteration:f.iteration})));
  const inputs=workLinks.filter(link=>stage===1&&link.to===c.key);
  const snapshot=inputs.some(link=>link.from==='snapshot');
  const authors=inputs.map(link=>rows[1].find(item=>item.key===link.from)?.title).filter(Boolean);
  const guest=c.key.startsWith('guest#')?j?.adaptation?.specialists?.[Number(c.key.split('#')[1])-1]:undefined;
  const setup=c.session?.setup??guest?.setup??(mode==='design'?t.setups?.[role]:undefined);
  const notes=j?.project_memory?.saved.filter(n=>n.role===c.key)??[];
  const tokenCosts=roleTokenCosts(c.key,stage);
  const key=JSON.stringify([selected,t.id,j?.id,(j??t).lead_model,(j??t).developer_model,mode,c,snapshot,authors,notes,events.length,calls.length,calls.at(-1),t.roles[role],setup,tokenCosts]);
  if(box.dataset.key===key&&box.childElementCount)return;
  box.dataset.key=key;
  const threadId=JSON.stringify([j?.id,selected]);
  const threadOpen=box.dataset.thread===threadId&&!!box.querySelector('details.consultation[open]');
  const toolsOpen=box.dataset.thread===threadId&&!!box.querySelector('details.plannerTools[open]');
  const turnsOpen=box.dataset.thread===threadId&&!!box.querySelector(':scope > details.turnHistory[open]');
  box.dataset.thread=threadId;
  box.replaceChildren(node('strong',c.title+' · '+(c.waitReason??c.status)));
  if(tokenCosts)box.append(node('p',tokenCosts));
  for(const note of notes)box.append(node('p',(note.source==='merge'?'Опыт после слияния':'Заметка в памяти проекта')+' · '+note.text));
  if(c.consultation){
    const thread=document.createElement('details');
    thread.className='consultation';
    thread.open=threadOpen;
    thread.append(node('summary',c.consultation));
    for(const e of events.filter(e=>e.kind==='consultation')){
      const author=rows.flat().find(item=>item.key===e.role)?.title??e.role;
      thread.append(node('p',new Date(e.time).toLocaleTimeString('ru')+' · '+author+' · '+e.text));
    }
    box.append(thread);
  }
  if(c.key==='planner#lead')box.append(node('p','Изучает проект с помощью инструментов чтения. Руководитель утверждает план и назначает исполнителей.'));
  if(setup&&c.key==='planner#lead'){
    const tools=document.createElement('details');
    tools.className='plannerTools';
    tools.open=toolsOpen;
    tools.append(node('summary','Инструменты · '+setup.tools.length),node('p',setup.tools.join(', ')));
    box.append(node('p','Навыки · '+setup.skills.join(', ')),tools,node('p','Лимит ходов · '+setup.max_turns));
  }else if(setup)box.append(node('p','Навыки · '+setup.skills.join(', ')),node('p','Инструменты · '+setup.tools.join(', ')),node('p','Лимит ходов · '+setup.max_turns));
  if(c.signal?.session){
    const detail=liveDetail(c.signal);
    if(detail)box.append(node('p',detail));
    const u=c.signal.usage;
    if(u)box.append(node('p','Текущий сеанс · учтено ходов '+u.turns+
      ' · вход '+u.input_tokens.toLocaleString('ru')+' · из кэша '+(u.cached_tokens?.toLocaleString('ru')??'—')+
      ' · выход '+u.output_tokens.toLocaleString('ru')));
    box.append(node('p',toolTrace(c.signal.session)));
    turnHistory(box,c.signal.session,turnsOpen);
    for(const e of c.signal.session.incidents??[])box.append(node('p',new Date(e.time).toLocaleTimeString('ru')+' · '+incidentText(e)));
  }
  if(c.planned){
    box.append(node('p',['','','Проверка патча и запуск проверок проекта.','После автопроверок фабрика назначит тестирование по критериям задачи.','После тестирования фабрика назначит итоговое ревью.'][stage]));
    if(!calls.length)return;
  }
  if(!['system','github','check'].includes(role)){
    const lead=j?j.lead_model:t.lead_model;
    const strong=role==='lead'||role==='critic'||(role==='developer'&&j?.adaptation?.strong_parts?.includes(Number(c.key.split('#')[1]??1)));
    const developer=(j??t).developer_model;
    const actual=c.signal?.session?.model??c.session?.model??calls.at(-1)?.op.session?.model;
    if(actual)box.append(node('p',actual));
    else if(c.key==='planner#lead')box.append(node('p',lead??t.model.model));
    else if(role==='developer'&&developer)box.append(node('p',developer));
    else if(mode==='replay'&&lead&&role==='developer')box.append(node('p','Модель исполнителя не записана в истории'));
    else box.append(node('p',strong&&lead?lead:[t.model.client,t.model.model].filter(Boolean).join(' · ')));
    if(mode!=='replay'&&t.roles[role])box.append(node('p','Текущая роль · '+t.roles[role]));
  }
  if(selected.startsWith('1/')&&!c.key.startsWith('developer')){
    box.append(node('p',snapshot?
      'Проверяет текущую версию назначенных файлов с учётом сохранённых правок. В этой попытке их никто не меняет.':
      'Проверяет назначенные файлы до общей приёмки.'+(authors.length?' Источники правок — '+authors.join(', ')+'.':'')));
  }
  if(c.key===baselineKey)box.append(node('p','Входной тестировщик воспроизводит проблему до разработки.'));
  if(selected.startsWith('3/'))box.append(node('p','Проверяет решение после общих проверок проекта.'));
  if(c.files.length)box.append(node('p',c.files.join('\n')));
  if(!j)return;
  const operations=node('div','');operations.id='operations';
  const requests=calls.filter(({op})=>op.name==='model');
  if(requests.length){
    const measured=requests.filter(({op})=>op.input_tokens!=null&&op.output_tokens!=null).length;
    operations.append(node('p','Сеансов — '+requests.length+', успешных — '+requests.filter(({op})=>op.ok).length+
      (measured<requests.length?' · Вход и выход известны для '+measured+' из '+requests.length:'')));
  }
  for(const {op,time,iteration} of calls.reverse()){
    const entry=node('details','');
    const name=op.session?'Сеанс агента':op.name==='model'?'Запрос модели':op.name==='diff'?'Проверка патча':op.name==='github'?'GitHub API':op.name==='check'&&op.stage==='develop'?'Проверка черновика':'Проверка проекта';
    const result=op.ok?(op.name==='model'?'Ответ получен':'Пройдено'):operationError(j,op,time);
    const incident=op.session?.incidents?.filter(e=>e.kind==='tool_error').at(-1);
    const issue=op.ok?(incident?' · '+incidentText(incident):''):
      (result==='Остановлено владельцем'?' · ':' · Ошибка · ')+result;
    const ms=(op.elapsed_us/1000).toLocaleString('ru',{maximumFractionDigits:2});
    const gap=op.name==='model'&&(op.input_tokens==null||op.output_tokens==null)?' · Нет данных о токенах для расчёта':'';
    const estimate=sessionEstimate(op);
    entry.append(node('summary',new Date(time).toLocaleTimeString('ru')+' · '+name+(estimate?' · '+estimate:'')+' · '+ms+' мс'+issue+gap),
      node('p','Итерация '+iteration+' · '+result));
    if(op.name==='model'){
      if(op.session?.model)entry.append(node('p',op.session.model));
      for(const e of op.session?.incidents??[])entry.append(node('p',new Date(e.time).toLocaleTimeString('ru')+' · '+incidentText(e)));
      if(op.session)entry.append(node('p',sessionCounts(op.session)),node('p',toolTrace(op.session)),node('p','Навыки · '+op.session.setup.skills.join(', ')));
      entry.append(node('p',(op.partial_tokens?'Учтена часть токенов · ':'Токены · ')+(op.tokens??'нет данных')+' · вход '+(op.input_tokens??'—')+
        ' · из кэша '+(op.cached_tokens??'—')+' · выход '+(op.output_tokens??'—')));
      const remainder=retryDetail(op);
      if(remainder)entry.append(node('p',remainder));
      turnHistory(entry,op.session,false,op.partial_tokens);
      const cost=op.cost_micros;
      entry.append(node('p','Стоимость провайдера · '+(cost==null?'нет данных':String(cost))+' · миллионные доли расчётной единицы провайдера'));
    }
    operations.append(entry);
  }
  if(!events.length&&!calls.length)operations.append(node('small','Нет отдельных записей этого исполнителя.'));
  for(const e of [...events].reverse()){
    if(c.consultation&&e.kind==='consultation')continue;
    const entry=node('details','');
    entry.append(node('summary',new Date(e.time).toLocaleTimeString('ru')+' · Итерация '+e.iteration+' · '+e.text.slice(0,72)),
      node('p',e.text));
    operations.append(entry);
  }
  box.append(operations);
}
function setExpanded(info:HTMLElement, expanded:boolean){
  const text=info.querySelector<HTMLElement>('p');
  const textProps:Record<string,string>={'white-space':'normal','overflow':'visible','text-overflow':'clip','max-height':'none','display':'block','-webkit-line-clamp':'unset','line-clamp':'unset'};
  const boxProps:Record<string,string>={'overflow':'visible','max-height':'none','height':'auto'};
  info.classList.toggle('expanded',expanded);
  for(const [prop,value] of Object.entries(textProps)){
    if(expanded&&text)text.style.setProperty(prop,value,'important');
    else text?.style.removeProperty(prop);
  }
  for(const [prop,value] of Object.entries(boxProps)){
    if(expanded)info.style.setProperty(prop,value,'important');
    else info.style.removeProperty(prop);
  }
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
  returnRoute=reworkRoute(j?.timeline??[]);
  const live=mode==='current'&&j?.state==='running'&&(!refreshError||streaming);
  const current=live?(t.jobs.find(x=>x.id===j.id)??t.improvements?.find(x=>x.id===j.id)):undefined;
  const activity=live?feed.activity(j,current?.rev===j.rev?current.activity:undefined):undefined;
  const rows=handoffRows(roles,j&&{...j,activity});
  for(const id of ['design','current','replay'])btn(id).setAttribute('aria-pressed',String(id===mode));
  btn('current').disabled=!job;
  btn('assignments').hidden=mode!=='current'||latestAssignments(events)<0;
  btn('replay').disabled=!job?.timeline?.length;
  btn('replay').title=btn('replay').disabled?'Нет записанных событий':'Воспроизвести события задачи';
  el('chatTitle').textContent=replay?'Чат задачи · история':'Чат задачи';
  btn('editDesign').hidden=!design;
  btn('editDesign').disabled=t.jobs.some(x=>!['merged','stopped'].includes(x.state));
  el('player').hidden=design||!events.length;
  el('repo').textContent=[j?.target?.repository??t.repository,j?.target?.base??t.base,t.model.model,t.source?t.source.name+' · v'+t.source.revision:''].filter(Boolean).join(' · ');
  const step=movementTitle(rows,j);
  el('state').textContent=returnRoute?.targets.includes('lead')?'Разбор замечаний':j?label(j):'Состав команды';
  el('jobRef').hidden=!j;
  el('jobRef').textContent=j?'#'+j.id.slice(0,6):'';
  el('iteration').textContent=j?.iteration?'Итерация '+String(j.iteration).padStart(2,'0'):'';
  el('counter').hidden=!replay;
  el('taskDetails').hidden=design;
  el('mapTask').textContent=design?'Маршрут задачи':j?.messages[0]?.split('\n')[0]??'Фоновая задача';
  el('mapTask').title=el('mapTask').textContent;
  staffing(t,j);
  renderMemory(j,rows);
  const waiting=current?.rev===j?.rev&&current?.waiting_for?label(current):undefined;
  if(waiting)el('state').textContent=waiting;
  const report=renderTask(j,t.id,replay,activity,live?[...feed.pending.values()]:undefined);
  if(replay)conversation(t,j,true);
  const used=j?.history.some(e=>e.kind==='experience');
  el('applied').hidden=!used;
  el('learning').hidden=replay;
  el('briefs').parentElement!.hidden=replay;
  el('briefs').replaceChildren(...Object.entries(t.roles).map(([id,brief])=>node('p',(names[id]??id)+' — '+brief)));
  if(j)rows.forEach((row,i)=>row.forEach(card=>{
    if(live&&card.state==='active'){
      card.signal=activity?.[card.key];
      card.status=waiting??liveAction(card,j,card.signal);
      if(waiting)card.waitReason=waiting;
    }
    Object.assign(card,roleCounts(report?.ops??[],card.key,i,card.signal));
  }));
  el('liveFlag').hidden=!live;
  el('flow').classList.toggle('frozen',replay?!timer:!live||!!waiting);
  draw(rows,j);
  el('flow').querySelectorAll('.phase').forEach(group=>{
    group.classList.toggle('returning',action==='rework'&&group.matches('#acceptance'));
    group.classList.toggle('finished',!!group.querySelector('button')&&!group.querySelector('button:not(.passed)'));
  });
  inspect(t,j,rows);
  const info=el('eventLine');
  info.className=frame?.kind??'';
  info.replaceChildren();
  if(design){
    info.append(node('p','Выберите роль, чтобы посмотреть её обязанности. Пунктиром показаны обращения к руководителю и возврат на доработку.'));
    if(btn('editDesign').disabled)info.append(node('small','Редактирование доступно после завершения всех открытых задач.'));
  }else if(j&&frame){
    const title=step||(frame.kind==='experience'?'Применён опыт команды':label(frame));
    const seconds=Math.max(0,Math.floor((Date.parse(frame.time)-Date.parse(events[0].time))/1000));
    const clock=replay&&events[0].kind==='start'?
      [...(seconds>=3600?[Math.floor(seconds/3600)]:[]),Math.floor(seconds/60)%60,seconds%60]
        .map(n=>String(n).padStart(2,'0')).join(':'):
      new Date(frame.time).toLocaleTimeString('ru');
    const heading=node('strong','');
    heading.prepend(node('time',clock));
    info.classList.toggle('complete',['merged','ready'].includes(frame.state));
    info.append(heading);
    const logs=j.history.slice(prev?.history_len??0,frame.history_len);
    const note=logs.find(e=>e.kind===frame.kind)??logs.at(-1);
    const active=rows.flat().filter(c=>c.state==='active').map(c=>c.title);
    const failed=rows.flat().filter(c=>c.state==='failed').map(c=>c.title);
    const status=failed.length?'Ошибка · '+failed.join(', '):active.length?'В работе · '+active.join(', '):label(j);
    const description=note?.kind==='rework'?note.text.replace(/^На доработку[.]\s*/,''):note?.text;
    const rework=action==='rework'&&note?.kind==='rework';
    const noteText=waiting??((rework||['retry','consultation','redirect'].includes(frame.kind)||frame.state==='paused')&&step&&description?step+' · '+description:step||description||status||title);
    const visibleText=(replay&&events[0]?.kind!=='start'?'Начало истории недоступно · ':'')+noteText;
    info.append(node('p',visibleText));
    info.title=waiting||rework&&description&&step?noteText:description||noteText;
    info.tabIndex=0;
    seek.title=events[0].kind==='start'?'Событие':'Показана только доступная часть истории';
    seek.max=String(events.length-1);seek.value=String(index);
    const ticks=el('ticks'),total=Math.max(1,events.length-1);
    ticks.style.setProperty('--played',(index/total*100)+'%');
    seek.style.setProperty('--pointer',getComputedStyle(heading).color);
    const stride=Math.ceil(events.length/(verticalLayout.matches?14:36));
    ticks.replaceChildren(...events.flatMap((e,n)=>{
      const event=movement(e);
      if(n%stride&&n!==total&&event!=='rework')return [];
      const dot=node('i','',(event??e.kind)+(n<=index?' visited':''));
      dot.style.left=(n/total*100)+'%';
      return [dot];
    }));
    el('counter').textContent=(index+1)+' / '+events.length;
    btn('back').disabled=index===0;btn('next').disabled=index===events.length-1;
    btn('play').disabled=events.length<2;
    btn('play').textContent=timer?'Ⅱ':'▶';
    btn('play').title=timer?'Пауза':index===events.length-1?'Воспроизвести сначала':'Продолжить';
    btn('play').setAttribute('aria-label',btn('play').title);
  }
  if(document.activeElement===info)setExpanded(info,true);
  else setExpanded(info,false);
  const canvas=el('flow').parentElement!;
  if(frame&&canvas.scrollWidth>canvas.clientWidth&&(!selected||animate)){
    const focus=frame.stage==='done'?(frame.state==='skipped'?0:5):column(frame.stage);
    const recipient=returnRoute?.targets[0];
    const tier=el('flow').querySelector('.tier[data-stage="'+focus+'"]');
    const id=(recipient==='lead'?'0/':'1/')+recipient;
    const target=recipient&&el('flow').querySelector('[data-id="'+CSS.escape(id)+'"]')||tier?.querySelector('.active')||tier;
    if(target)canvas.scrollLeft+=target.getBoundingClientRect().left-canvas.getBoundingClientRect().left-22;
  }
  geometry=[svg.clientWidth,svg.clientHeight].join('/');
  connect(animate===true?(returnRoute?.seq===frame?.seq?returnRoute?.event:frame):animate||undefined);
}
function pause(){
  clearTimeout(timer);timer=0;cancelMotion();
}
function setMode(next:Mode,start=0){
  if(next==='replay'&&!job?.timeline?.length)return;
  pause();mode=next;cursor=start;selected='';
  recording=next==='replay'?job:undefined;
  paint();
  if(next!=='replay'&&team&&el('feed').classList.contains('historical'))conversation(team,job);
}
function step(n:number){
  if(mode==='current')return setMode('replay',Math.max(0,n));
  const count=recording?.timeline?.length??0;
  if(!count)return;
  pause();cursor=Math.max(0,Math.min(n,count-1));paint();
}
function play(){
  if(mode==='current')setMode('replay');
  const count=recording?.timeline?.length??0;
  if(!count)return;
  if(cursor===count-1)cursor=0;
  function schedule(animate:boolean){
    timer=cursor===count-1?0:window.setTimeout(()=>{cursor++;schedule(true)},1600/Number(select('speed').value));
    paint(animate);
  }
  schedule(false);
}
btn('assignments').onclick=()=>{
  const index=latestAssignments(job?.timeline??[]);
  if(index>=0)setMode('replay',index);
};
btn('play').onclick=()=>timer?step(cursor):play();
btn('back').onclick=()=>step(seek.valueAsNumber-1);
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
  const panel=el('overview');
  const cards=teams.map(t=>{
    const button=document.createElement('button');
    const jobs=t.jobs;
    const count=(state:string)=>jobs.filter(j=>j.state===state).length;
    const stages=new Map<string,number>();
    for(const j of jobs)if(j.state==='running')stages.set(j.stage,(stages.get(j.stage)??0)+1);
    const load=[...stages].map(([stage,n])=>(Object.hasOwn(labels,stage)?labels[stage]:stage)+' · '+n).join(', ');
    const parts=[node('strong',t.title),node('small',t.repository),
      node('span','В работе '+count('running')+' · В очереди '+count('queued')+' · На паузе '+count('paused')+' · Слито '+count('merged'))];
    if(load)parts.push(node('small',load));
    parts.push(node('small','Фоновые улучшения в работе · '+(t.improvements??[]).filter(j=>j.state==='running').length));
    button.append(...parts);
    button.onclick=()=>navigate(t.id);
    return button;
  });
  const items:HTMLElement[]=[];
  const next=pausedRecommendation(teams);
  if(next){
    const action=node('button','','recommendation');
    action.append(node('strong','Открыть задачу · '+next.teamTitle),
      node('span',next.jobTitle),node('small',next.reason));
    action.onclick=()=>navigate(next.jobId);
    items.push(action);
    // Остальные обычные задачи на паузе — группами по фабрикам, только навигация.
    for(const t of teams){
      const paused=t.jobs.filter(j=>j.state==='paused'&&j.id!==next.jobId);
      if(!paused.length)continue;
      const group=node('div','','pausedGroup');
      group.append(node('strong',t.title));
      for(const j of paused){
        const task=document.createElement('button');
        task.append(node('strong',j.title),node('small',labels[j.stage]??j.stage));
        task.onclick=()=>navigate(j.id);
        group.append(task);
      }
      items.push(group);
    }
  }
  // Компактные группы активных обычных задач по командам — быстрый переход к запущенным задачам.
  const runningGroups:HTMLElement[]=[];
  for(const t of teams){
    const active=t.jobs.filter(j=>j.state==='running');
    if(!active.length)continue;
    const group=node('div','','pausedGroup');
    group.append(node('strong',t.title));
    for(const j of active){
      const task=node('button','');
      task.append(node('strong',j.title),node('small',label(j)));
      task.onclick=()=>navigate(j.id);
      group.append(task);
    }
    runningGroups.push(group);
  }
  panel.replaceChildren(...items,...cards,...runningGroups);
}
btn('allTeams').onclick=()=>showPanel(el('overview').hidden?'overview':'diagram');
btn('statistics').onclick=()=>showPanel(el('statsPanel').hidden?'statsPanel':'diagram');
btn('closeStats').onclick=()=>{showPanel('diagram');btn('statistics').focus()};
btn('navigation').onclick=()=>{
  const button=btn('navigation');
  button.setAttribute('aria-expanded',String(button.getAttribute('aria-expanded')!=='true'));
};
function showBadges(j?:Job){
  const values=j?['Итерация '+j.iteration,...budgetBadges(j),(j.merged||j.head)?.slice(0,8)]:[];
  if(j?.evaluator)values.push("Проверка · "+j.evaluator.slice(0,12));
  if(j?.improvement)values.push(j.improvement.auto_merge?j.target?.merge?.mode==='manual'?'Слияние владельцем':'Автослияние в GitHub включено':'Только локальный коммит');
  el('badges').replaceChildren(...values.filter(Boolean).map(s=>node('span',s)));
}
const observationForm=el('observe') as HTMLFormElement;
function observationFields(){
  const result=select('observedResult').value;
  const period=el('observedWindow') as HTMLFieldSetElement;
  period.disabled=period.hidden=!['healthy','incident'].includes(result);
  input('observedNote').required=['incident','feedback'].includes(result);
}
select('observedResult').onchange=observationFields;
function deliveryView(j?:Job){
  const source=el('reportSource') as HTMLAnchorElement;
  source.hidden=!j?.reported_from;
  if(j?.reported_from){
    source.textContent='Исходная поставка #'+j.reported_from.slice(0,6);
    source.href='#'+j.reported_from;
  }
  const box=el('delivery') as HTMLDetailsElement;
  box.hidden=!j||j.state!=='merged'||!j.merged||!j.pr||!!j.improvement;
  if(box.dataset.job!==j?.id){
    box.dataset.job=j?.id??'';
    box.open=false;
    observationForm.reset();
    observationFields();
    el('observedStatus').textContent='';
  }
  if(!j||box.hidden||box.dataset.version===j.id+'/'+j.rev)return;
  box.dataset.version=j.id+'/'+j.rev;
  const mode=j.target?.merge?.mode;
  const decision=mode==='manual'?'ручное слияние':mode==='github'?'допуск по CI':mode==='local'?'локальный допуск':'условия не записаны';
  const rows=[node('strong','Задача #'+j.id.slice(0,6)+' · '+decision+' · PR #'+j.pr),
    node('small','Квитанция GitHub · '+j.merged),node('strong',observed(j.observation))];
  for(const record of j.observations??[]){
    const line=node('div','');
    const report=({feedback:'Отзыв',incident:'Инцидент',healthy:'Работа подтверждена',deployed:'Выкладка'} as Record<string,string>)[record.result];
    const title=record.outcome==='review'?report+' · '+observed(record):observed(record);
    line.append(node('strong',title),node('div',record.event+' · '+record.receipt+' · '+record.version),
      node('small','Записано '+new Date(record.recorded).toLocaleString('ru')));
    if(record.from&&record.until)line.append(node('div',record.from+' — '+record.until));
    if(record.note)line.append(node('div',record.note));
    if(record.outcome==='incident'){
      const link=node('a','Подготовить контрольный пример','link') as HTMLAnchorElement;
      link.href='/opportunities#'+new URLSearchParams({incident:record.event,job:j.id,version:record.version});
      line.append(link);
    }
    if(record.followup){
      const link=node('a','Открыть задачу #'+record.followup.slice(0,6),'link') as HTMLAnchorElement;
      link.href='#'+record.followup;
      line.append(link);
    }
    rows.push(line);
  }
  el('evidence').replaceChildren(...rows);
}
observationForm.onsubmit=async e=>{
  e.preventDefault();
  if(!job||busy||mode==='replay'||job.state!=='merged'||job.id!==el('delivery').dataset.job)return;
  const target=job.id,values=new FormData(observationForm);
  if(!values.get('note'))values.delete('note');
  for(const key of ['from','until'])if(values.has(key))values.set(key,new Date(String(values.get(key))).toISOString());
  const body:Record<string,string>={};
  values.forEach((v,k)=>body[k]=String(v));
  busy=true;++epoch;
  const status=el('observedStatus');
  status.textContent='Записываю…';
  try{
    await request('factories/observe',{...body,job:target,rev:job.rev});
    if(target===el('delivery').dataset.job){
      observationForm.reset();
      observationFields();
      status.textContent='Событие сохранено';
    }
  }catch(error){if(target===el('delivery').dataset.job)status.textContent=String(error)}
  finally{busy=false;await refresh()}
};
function tuneView(j?:Job){
  const box=el('tune') as HTMLDetailsElement;
  box.hidden=!j;
  if(!j)return;
  if(box.dataset.job!==j.id)box.open=false;
  box.dataset.job=j.id;
  const reports=tune(j);
  el('tuneNotes').replaceChildren(...reports.map(text=>node('p',text)));
  box.hidden=!reports.length||(!j.tuning&&!j.observations?.length&&!j.history.some(e=>e.kind==='rework'));
}

function conversation(t:Team,j?:Job,historical=false){
  tuneView(historical?undefined:j);
  deliveryView(historical?undefined:j);
  const newJob=!j||['merged','stopped','ready','skipped'].includes(j.state);
  el('candidate').hidden=historical||!j?.patch;
  el('candidate').querySelector('pre')!.textContent=j?.patch??'';
  el('stop').hidden=historical||newJob;el('resume').hidden=historical||j?.state!=='paused'||!!j.needs_clarification;
  const link=el('pr') as HTMLAnchorElement;link.hidden=historical||!j?.url;
  if(j?.url&&!historical){link.href=j.url;link.textContent='PR #'+j.pr+' ↗'}
  else{link.removeAttribute('href');link.textContent=''}
  if(historical)el('badges').replaceChildren();
  else showBadges(j);
  const feed=el('feed');
  feed.classList.toggle('historical',historical);
  const end=feed.scrollHeight-feed.clientHeight-feed.scrollTop<35||job?.id!==j?.id;
  const current=j&&!historical&&j.state==='running'?(t.jobs.find(x=>x.id===j.id)??t.improvements?.find(x=>x.id===j.id)):undefined;
  const entries=j?jobJournal(j,current?.rev===j.rev?current.activity:undefined):[];
  feed.replaceChildren(...entries.map(e=>{
    const article=node('article','',e.role==='owner'?'owner':e.role==='system'||e.kind==='diagnostic'?'system':'');
    article.append(node('small',e.kind==='recommendation'?'Рекомендация · '+new Date(e.time).toLocaleTimeString('ru'):(names[e.role]??e.role.replace(/^developer#(\d+)$/,'Разработчик $1').replace(/^tester#(\d+)$/,'Тестировщик $1'))+' · '+new Date(e.time).toLocaleTimeString('ru')),node('p',e.text));
    const trace=findingDetails(e);
    if(trace.length){
      const details=document.createElement('details');
      details.append(node('summary','Что проверяли'),...trace.map(text=>node('p',text)));
      article.append(details);
    }
    return article;
  }));
  if(end)feed.scrollTop=feed.scrollHeight;
  if(historical){
    el('send').hidden=true;
    return;
  }
  const intent=select('intent'),picker=select('destination');
  const scope=JSON.stringify([t.id,j?.id,newJob]);
  const same=picker.dataset.scope===scope;
  const previous=same?picker.value:'';
  picker.dataset.scope=scope;
  if(!same)intent.value=newJob?'start':'message';
  const projects=t.projects;
  const fix=select('fixCheck');
  if(!same)fix.value='';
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
    const destination=target??defaultTarget;
    const diagnosis=el('diagnosis'),doctor=btn('doctor');
    el('preflight').hidden=!start;
    const key=JSON.stringify([t.id,target?.id,start]);
    preparation.select(JSON.stringify([scope,key]),start&&(!picker.required||target)?{team:t.id,project:target?.id}:undefined);
    if(diagnosis.dataset.key!==key){
      diagnosis.dataset.key=key;
      diagnosis.replaceChildren();
      doctor.disabled=picker.required&&!target;
    }
    doctor.onclick=async()=>{
      doctor.disabled=true;
      diagnosis.textContent='Проверяю локальную конфигурацию…';
      try{
        const data=await request<{local_ok:boolean;checks:{name:string;ok:boolean;action:string;role?:string;observed_at?:string}[];unknown:string[]}>(
          'factories/doctor',{team:t.id,project:target?.id});
        if(diagnosis.dataset.key!==key)return;
        diagnosis.replaceChildren(node('strong',data.local_ok?'Локальная конфигурация проверена':'Нужна настройка'),
          ...data.checks.map(c=>node('div',[c.role,c.name,c.observed_at&&new Date(c.observed_at).toLocaleString(),c.ok?'готово':c.action].filter(Boolean).join(' · '))),
          node('div','Не проверялись · '+data.unknown.join(', '),'muted'));
      }catch{
        if(diagnosis.dataset.key===key)diagnosis.textContent='Не удалось проверить настройки команды';
      }finally{if(diagnosis.dataset.key===key)doctor.disabled=false}
    };
    const active=start&&select('category').value==='fix';
    const checks=destination?.fix_checks??{};
    const previousCheck=fix.value;
    fix.replaceChildren(new Option('Выберите проверку',''),...Object.entries(checks).map(([id,c])=>
      new Option(id+' · '+(c.method==='paired'?'Две версии':'Независимая проверка'),id)));
    if(fix.dataset.project===picker.value&&Object.hasOwn(checks,previousCheck))fix.value=previousCheck;
    fix.dataset.project=picker.value;
    fix.disabled=!active;
    fix.required=active;
    el('fixField').hidden=!active;
    const selected=active&&fix.value?checks[fix.value]:undefined;
    const locked=!start&&!!j&&['publish','merge'].includes(j.stage);
    const advice=!start&&!locked&&!j?.improvement&&j?.state==='paused';
    el('resumeAdvice').hidden=!advice;
    el('clarification').hidden=!advice||!j?.needs_clarification;
    const last=j?.history.at(-1);
    el('clarification').textContent=last?.kind==='advisory_question'?last.text:
      'Бюджет возвратов исчерпан. Какой результат считать правильным? Опишите ожидаемое поведение или приведите пример для проверки.';
    const adaptive=el('adaptiveRecovery') as HTMLInputElement;
    const limit=el('returnLimit') as HTMLInputElement;
    const limitScope=JSON.stringify([scope,start,start?null:j?.return_limit,start?null:j?.adaptive_recovery]);
    if(limit.dataset.scope!==limitScope){
      adaptive.checked=start||!!j?.adaptive_recovery;
      limit.value=String(start?3:(j?.return_limit??3));
      limit.dataset.scope=limitScope;
    }
    adaptive.disabled=locked;
    el('recoveryField').hidden=locked;
    limit.disabled=locked;
    el('returnField').hidden=locked;
    input('message').placeholder=start?'Опишите требования для новой задачи…':advice?
      'Дайте рекомендацию для продолжения с текущего этапа…':'Уточните требования к текущей задаче…';
    el('categoryLabel').hidden=!start;
    el('submit').textContent=start?'Поставить задачу':'Пересмотреть план';
    el('submit').classList.toggle('primary',!advice);
    btn('submit').disabled=picker.required&&!target||locked||active&&!selected;
    const models=[...new Set([t.model.model,t.developer_model,t.lead_model].filter(Boolean))];
    el('consent').textContent=locked?'При публикации уточнения недоступны.':advice?
      'Рекомендация сохраняет этап, правки и замечания. Пересмотр плана запускает планирование заново.':!start?'Команда пересмотрит критерии с учётом сообщения.':
      picker.required&&!target?'Выберите проект для новой задачи.':
      active&&!Object.keys(checks).length?'В проекте нет проверок исправлений. Добавьте согласованную проверку в fix_checks.':
      (selected?'Критерии · '+selected.criteria.join(' · ')+'. ':'')+'Передать требования и нужные файлы '+((models.length>1?'моделям ':'модели ')+models.join(', '))+'. '+(target??t).repository+' · '+(target??t).base+'. '+deliveryTerms(destination?.merge)+budgetTerms(destination?.budget)+(destination?.max_iterations?' Лимит итераций · '+destination.max_iterations:'');
  };
  intent.onchange=picker.onchange=select('category').onchange=select('fixCheck').onchange=choose;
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
  const buttons=document.querySelectorAll<HTMLButtonElement>('button:enabled:not(#stopAll,#allowStarts)');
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
initAnalytics(()=>{delete el('detail').dataset.key;paint()});
const eventLine=el('eventLine');
eventLine.addEventListener('focus',()=>setExpanded(eventLine,true));
eventLine.addEventListener('blur',()=>setExpanded(eventLine,false));
let projectOwner:string|undefined,defaultTarget:Index["target"]=null;
const repositoryKey=(name:string)=>name.toLowerCase().replace(/\.git$/,'');
const feed=new TurnFeed();
// The emergency button must work even while another request is waiting for a model.
let emergency:Emergency|undefined;
function showEmergency(state:Emergency){
  if(emergency&&state.rev<=emergency.rev)return;
  emergency=state;
  document.body.classList.toggle('halted',state.blocked);
  el('stopAll').hidden=state.blocked&&!state.pending;
  el('allowStarts').hidden=state.pending;
  el('haltBanner').hidden=!state.blocked;
  el('haltError').textContent=state.pending?'Не все задачи удалось сохранить на паузе. Повторите остановку.':'';
  if(state.blocked){
    el('haltTitle').textContent='Аварийная остановка · '+new Date(state.changed).toLocaleTimeString('ru')+' · приостановлено задач — '+state.paused;
  }
}
async function setEmergency(blocked:boolean){
  const button=btn(blocked?'stopAll':'allowStarts');
  const label=button.textContent;
  button.disabled=true;
  button.textContent=blocked?'Останавливаю…':'Разблокирую…';
  el('haltError').textContent='';
  try{
    const body=blocked?{blocked}:{blocked,rev:emergency?.rev};
    const state=await request<Emergency>('factories/emergency',body);
    showEmergency(state);
  }catch(e){
    el('haltError').textContent=(blocked?'Остановка не подтверждена. ':'Разблокировка не подтверждена. ')+String(e);
  }finally{
    button.disabled=false;
    button.textContent=label;
    if(!busy)void refresh();
  }
}
el('stopAll').onclick=()=>void setEmergency(true);
el('allowStarts').onclick=()=>void setEmergency(false);

let queueRev=-1, changingLimit=false;
const eventLabel:Record<string,string>={queued:'В очереди',started:'Запуск',resumed:'Продолжение',development:'Разработка',
  checking:'Проверка',testing:'Тестирование',review:'Ревью',rework:'Доработка',pr_opened:'Открыт PR',
  paused:'Пауза',merged:'Слито',stopped:'Остановлено'};
let boardChoice:boolean|undefined,boardSnapshot='';
function expandQueue(open:boolean){
  el('dispatchBoard').hidden=!open;
  btn('dispatchToggle').setAttribute('aria-expanded',String(open));
}
btn('dispatchToggle').onclick=()=>expandQueue(boardChoice=el('dispatchBoard').hidden);
btn('dispatchClose').onclick=()=>expandQueue(boardChoice=false);
btn('openQueue').onclick=()=>{
  if(btn('navigation').getAttribute('aria-expanded')==='true')btn('navigation').click();
  expandQueue(boardChoice=true);
  window.scrollTo(0,0);
};
function showQueue({queue:q,adapters,teams,emergency}:Index){
  const limit=select('queueLimit');
  if(!changingLimit&&q.rev>=queueRev){
    if(!limit.options.length)for(let i=1;i<=q.max;i++)limit.add(new Option(String(i),String(i)));
    queueRev=q.rev;
    limit.value=String(q.limit);
    limit.disabled=false;
  }
  el('queueCount').textContent='В работе '+q.running+' из '+q.limit+' · Ожидают '+q.pending.length+
    (q.running>q.limit?' · Текущие задачи завершатся без прерывания':'');
  const jira=adapters.find(a=>a.kind==='jira');
  const snapshot=JSON.stringify([q,adapters,teams.map(t=>[t.title,t.jobs.map(j=>[j.id,j.title,j.state,j.stage])]),emergency.blocked,location.hash]);
  if(snapshot===boardSnapshot)return;
  boardSnapshot=snapshot;
  expandQueue(boardChoice??(!!jira?.enabled||q.pending.length>0));
  btn('dispatchToggle').textContent='Очередь · '+q.pending.length+' / В работе · '+q.running;
  el('waitingTitle').textContent='Ожидают · '+q.pending.length;
  el('runningTitle').textContent='В работе · '+q.running+' из '+q.limit;
  const byId=new Map(teams.flatMap(t=>t.jobs.map(j=>[j.id,{j,t}] as const)));
  const link=(id:string,title:string,note:string)=>{
    const row=item(id,title,note,false);
    row.onclick=()=>{expandQueue(boardChoice=false);navigate(id)};
    return row;
  };
  const time=(ts:string)=>new Date(ts).toLocaleTimeString('ru-RU');
  const lane=(name:string,rows:HTMLElement[],empty:string)=>{
    el(name).replaceChildren(...(rows.length?rows:[node('small',empty)]));
  };
  const waiting=q.pending.flatMap((id,n)=>{
    const task=byId.get(id);
    return task?[link(id,(n+1)+'. '+task.j.title,task.t.title)]:[];
  });
  lane('waitingTasks',waiting,'Нет ожидающих задач');
  lane('runningTasks',[...byId.values()].filter(({j})=>j.state==='running').map(({j,t})=>
    link(j.id,j.title,t.title+' · '+(labels[j.stage]??j.stage))),'Нет активных задач');
  lane('recentMoves',(jira?.recent??[]).map(e=>{
    const row=link(e.job,time(e.created)+' · '+e.external+' · '+(eventLabel[e.event]??e.event),
        byId.get(e.job)?.t.title??e.job);
    if(e.status)row.append(node('small','Сейчас в Jira · '+e.status+(e.verified?' · сверено в '+time(e.verified):'')));
    if(e.pending)row.append(node('small',e.error?e.error+(e.attempts>=3?' · повторы остановлены':' · попытка '+e.attempts+'/3'):'Ожидает обработки',e.error?'warning':''));
    return row;
  }),'Пока нет событий Jira');
  el('routeList').replaceChildren(...(jira?.routes??[]).map(r=>{
    const title=teams.find(t=>t.id===r.team)?.title??r.team;
    const route=node('small',r.prefix+' → '+title+(r.project?' / '+r.project:'')+' · '+r.prompt.slice(0,100)+(r.prompt.length>100?'…':''));
    route.title=r.prompt;
    return route;
  }));
  el('queueList').replaceChildren(...q.pending.flatMap((id,n)=>{
    const task=byId.get(id);
    return task?[item(id,(n+1)+'. '+task.j.title,task.t.title,location.hash==='#'+id)]:[];
  }));
  el('queueSources').replaceChildren(...adapters.flatMap(a=>{
    if(a.kind==='jira'){
      const mode=!a.enabled?(a.routes?.length?'Выключен':'Настройте через MCP fabric') :
        emergency.blocked?'Приостановлен':a.phase||((a.failures??0)>=3?'Поиск приостановлен после трёх ошибок':
        a.open===a.max_open?'Достигнут лимит открытых задач':'Ожидание');
      const status=node('small','Jira · '+mode+(a.checked?' · Последний поиск '+new Date(a.checked).toLocaleString('ru-RU'):'')+
        (a.enabled?' · Открыто '+a.open+' из '+a.max_open:'')+(a.pending?' · Ждут сверки '+a.pending:''));
      return [status,...(a.error?[node('small',a.error,'warning')]:[]),...(a.failed?[node('small','Ошибка сверки с Jira · '+a.failed,'warning')]:[])];
    }
    return [node('small',(a.kind==='agent'?'Агент · ':'')+a.id),...(a.error?[node('small',a.error,'warning')]:[])];
  }));
}
select('queueLimit').onchange=async()=>{
  const limit=select('queueLimit');
  changingLimit=limit.disabled=true;
  el('queueError').textContent='';
  try{
    const q=await request<Queue>('factories/queue',{limit:Number(limit.value),rev:queueRev});
    queueRev=q.rev;
  }catch(e){el('queueError').textContent=String(e)}
  finally{changingLimit=false;void refresh()}
};

let streaming=false;
let refreshing=0,refreshQueued=false,refreshError='';
async function refresh(){
  const ticket=++epoch;
  refreshing=ticket;
  // Disk access can stall during a local build. Keep the turn stream alive
  // and coalesce updates while this one snapshot is still loading.
  const slow=window.setTimeout(()=>{
    if(ticket!==epoch)return;
    el('live').textContent=streaming?'Поток ходов подключён · ожидаю обновление этапов':'Ожидаю обновление этапов…';
  },2000);
  try{
    const data=await request<Index>('factories');
    if(ticket!==epoch)return;
    showEmergency(data.emergency);
    showQueue(data);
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
      const updated=await request<Job & {usage:Report}>(path+'/live');
      if(updated.id!==current.id||updated.usage.id!==updated.id||updated.rev!==updated.usage.rev)
        throw new Error('Изменилась версия задачи. Повторяю обновление.');
      updated.usage=withSessionDetails(updated,updated.usage);
      updated.measurements=current.measurements;
      j=assignmentView(updated);
    }
    if(ticket!==epoch)return;
    const reconnected=!!refreshError;
    if(reconnected&&el('error').textContent===refreshError)el('error').textContent='';
    refreshError='';
    const overviewChanged=!el('overview').hidden&&JSON.stringify(teams)!==JSON.stringify(data.teams);
    teams=data.teams;
    const previousOwner=projectOwner;
    const target=data.target;
    const targetChanged=JSON.stringify(defaultTarget)!==JSON.stringify(target);
    defaultTarget=target;
    projectOwner=target?[...data.teams].reverse().find(x=>repositoryKey(x.repository)===repositoryKey(target.repository)&&x.base===target.base)?.id:undefined;
    const free=!!target&&!projectOwner;
    el('clone').hidden=!free;
    if(target)btn('clone').title='Клонировать в '+target.repository+' · '+target.base;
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
    el('new').hidden=setup;
    btn('new').textContent=free?'Создать фабрику':'Шаблоны фабрик';
    if(setup){
      el('backTeam').hidden=!t;
      el('target').textContent=target?[target.repository,target.base,'Разрешённые пути',target.paths.join(', ')].join(' · '):'Проект не выбран';
      el('creationPolicy').textContent=target?'Проверка · '+data.templates.check+'. '+deliveryTerms(target.merge):'';
      showCatalog(data.templates);
    }
    if(!setup){
      if(team?.id!==t.id||job?.id!==j?.id)input('message').value='';
      el('jobs').replaceChildren(...t.jobs.map(x=>item(x.id,x.title,(x.origin?x.origin.adapter+' · '+x.origin.external+' · ':'')+(x.project?x.project+' · ':'')+label(x),x.id===j?.id)));
      if(!t.jobs.length)el('jobs').textContent='Поставьте задачу в чате';
      const changed=entering||job?.id!==j?.id||team?.id!==t.id;
      const update=job!==j||changed||targetChanged||previousOwner!==projectOwner||JSON.stringify(team?.projects)!==JSON.stringify(t.projects)||JSON.stringify(team?.jobs)!==JSON.stringify(t.jobs)||JSON.stringify(team?.improvements)!==JSON.stringify(t.improvements)||JSON.stringify(team?.setups)!==JSON.stringify(t.setups)||team?.title!==t.title||JSON.stringify(team?.roles)!==JSON.stringify(t.roles);
      const experience=JSON.stringify(team?.experience)!==JSON.stringify(t.experience);
      const last=job?.timeline?.at(-1)?.seq;
      if(update){
        el('title').textContent=t.title;
        if(mode!=='replay')conversation(t,j);
      }
      team=t;job=j;
      feed.reconcile(j);
      if(changed){
        el('taskMetrics').removeAttribute('open');
        setMode(j?'current':'design');
        if(el('diagram').hidden)showPanel('diagram');
      }else if(overviewChanged)overview();
      else if(mode!=='replay'&&(update||experience||reconnected)){
        paint(mode==='current'&&liveHandoff(j?.timeline??[],last));
      }
    }
    el('live').textContent='Обновлено '+new Date().toLocaleTimeString('ru');
  }catch(e){
    if(ticket!==epoch)return;
    refreshError='Не удалось обновить фабрику. '+String(e);
    if(!streaming){
      el('liveFlag').hidden=true;
      if(mode==='current')el('flow').classList.add('frozen');
    }
    el('live').textContent=streaming?'Поток ходов подключён · повторяю загрузку этапов':'Показаны последние данные · повторяю обновление';
    el('error').textContent=refreshError;
  }finally{
    window.clearTimeout(slow);
    if(refreshing===ticket){
      refreshing=0;
      const again=refreshQueued&&!busy&&!document.hidden;
      refreshQueued=false;
      if(again)void refresh();
    }
  }
}
async function send(action:string,body:object){
  if(busy||emergency?.blocked&&['start','resume','message','create'].includes(action))return;
  busy=true;++epoch;
  el('error').textContent='';
  const buttons=document.querySelectorAll<HTMLButtonElement>('button:enabled:not(#stopAll,#allowStarts)');
  buttons.forEach(b=>b.disabled=true);
  el('live').textContent=action==='create'?'Собираю команду…':'Отправляю…';
  try{
    const data=await request<{id:string}>('factories/'+action,body);
    creating=false;location.hash=data.id;input('message').value='';
  }catch(e){el('error').textContent=String(e)}
  finally{busy=false;buttons.forEach(b=>b.disabled=false);await refresh()}
}
let choice:string|undefined,catalogKey='';
function showCatalog(catalog:TemplateCatalog){
  const key=JSON.stringify(catalog);
  if(key===catalogKey)return;
  catalogKey=key;
  const {items,clients,blocked,requirements,warning}=catalog;
  const profile=select('client');
  const previous=profile.value;
  const selected=clients.some(p=>p.client===previous)?previous:catalog.default;
  profile.replaceChildren(...clients.map(p=>new Option(p.client+' · '+p.model,p.client,false,p.client===selected)));
  if(!clients.length)profile.add(new Option('Нет доступных профилей',''));
  el('requirements').textContent=requirements;
  el('blocked').textContent=[warning,blocked].filter(Boolean).join(' ');
  btn('build').disabled=!!blocked;
  function choose(template?:FactoryTemplate){
    choice=template?.id??'';
    for(const b of el('choices').querySelectorAll('button'))b.setAttribute('aria-pressed',String(b.dataset.template===choice));
    btn('custom').setAttribute('aria-pressed',String(!template));
    el('sourceAgent').hidden=el('customPrompt').hidden=input('prompt').disabled=select('agent').disabled=!!template;
    btn('build').textContent=template?'Создать по шаблону':'Собрать фабрику';
    el('creationNote').textContent=template?'Без вызова модели и запуска задач.':'Описание и специализация агента будут переданы модели.';
    const brief=el('brief');
    brief.replaceChildren();
    if(!template)return;
    const core=['lead','developer','tester','critic'];
    for(const role of [...core,...Object.keys(template.roles).filter(id=>!core.includes(id))]){
      const mission=template.roles[role];
      const setup=template.setups[role];
      const details=node('details','');
      const rights=role==='developer'?'изменения в пределах назначения':'только чтение';
      details.append(node('summary',(names[role]??role)+' · '+rights),node('p',mission),
        node('p','Навыки · '+setup.skills.join(', ')),node('p','Инструменты · '+setup.tools.join(', ')),
        node('p','До '+setup.max_turns+' ходов.'));
      brief.append(details);
    }
  }
  el('choices').replaceChildren(...items.map(t=>{
    const button=document.createElement('button');
    button.type='button';
    button.dataset.template=t.id;
    button.append(node('strong',t.title),node('span',t.description));
    for(const [label,value] of [['Пример',t.example],['Результат',t.result]]){
      const line=node('span','');
      line.append(node('b',label+' · '),value);
      button.append(line);
    }
    button.onclick=()=>choose(t);
    return button;
  }));
  btn('custom').onclick=()=>choose();
  choose(choice==null?items[0]:items.find(t=>t.id===choice));
}
el('new').onclick=()=>{creating=true;void refresh()};
el('backTeam').onclick=()=>{creating=false;void refresh()};
el('create').onsubmit=e=>{
  e.preventDefault();
  if(btn('build').disabled)return;
  const client=select('client').value;
  void send('create',choice?{template:choice,client}:{message:input('prompt').value,client,agent:select('agent').value||undefined});
};
el('editBtn').onclick=()=>openEdit();
el('cancel').onclick=()=>closeEdit();
el('addRole').onclick=()=>addRole();
el('edit').onsubmit=e=>{e.preventDefault();void saveEdit()};
el('send').onsubmit=e=>{
  e.preventDefault();
  if(mode==='replay')return;
  const message=input('message').value;
  const adaptive_recovery=(el('adaptiveRecovery') as HTMLInputElement).checked;
  const return_limit=(el('returnLimit') as HTMLInputElement).valueAsNumber;
  const project=select('destination').value||undefined;
  if(select('intent').value==='start'){
    const part=preparation.selected(team!.id,project);
    if(!part){el('error').textContent='Назначение изменилось. Выберите часть заново.';return}
    void send('start',{team:team!.id,message,adaptive_recovery,return_limit,project,...part,category:select("category").value,fix_check:select('fixCheck').disabled?undefined:select('fixCheck').value});
  }
  else if(job){
    const advice=!el('resumeAdvice').hidden&&(e as SubmitEvent).submitter!==btn('submit');
    void send(advice?'resume':'message',{job:job.id,rev:job.rev,message,adaptive_recovery,return_limit});
  }
};
el('stop').onclick=()=>{if(mode!=='replay'&&job)void send('stop',{job:job.id,rev:job.rev})};
el('resume').onclick=()=>{
  if(mode==='replay'||!job)return;
  if(!el('resumeAdvice').hidden&&input('message').value.trim()){
    btn('resumeAdvice').click();
    return;
  }
  void send('resume',{job:job.id,rev:job.rev});
};
el('clone').onclick=()=>team&&void send('clone',{team:team.id});
async function init(){
  const agents=await request<{active:boolean;name:string;id:string;revision:number}[]>('agents');
  for(const a of agents.filter(x=>x.active))select('agent').add(new Option(a.name+' · v'+a.revision,a.id));
  const source=new URLSearchParams(location.search).get('agent');
  if(source){choice='';select('agent').value=source;creating=true}
  window.onhashchange=()=>{if(!busy)void refresh()};
  await refresh();
  // Reconcile streamed turns with the ledger on reconnect and retain
  // polling for out-of-process CLI changes, background learning and older servers.
  let pending=0;
  function notify(){
    if(busy||document.hidden||pending)return;
    pending=window.setTimeout(()=>{
      pending=0;
      if(busy||document.hidden)return;
      // A checkpoint can arrive after the index read but before the job loads.
      if(refreshing)refreshQueued=true;
      else void refresh();
    },100);
  }
  if('EventSource' in window){
    const changes=new EventSource('/api/factories/watch/events?turns=1');
    changes.onmessage=notify;
    changes.onopen=()=>{streaming=true;notify()};
    changes.onerror=()=>{streaming=false;notify()};
    changes.addEventListener('turn',e=>{
      if(!job||!feed.receive(job,JSON.parse(e.data) as TurnEvent))return;
      if(mode==='current'&&!document.hidden)paint();
    });
  }
  document.addEventListener('visibilitychange',()=>{
    if(!document.hidden)notify();
    else if(timer)step(cursor);
  });
  setInterval(()=>{
    if(!document.hidden&&mode!=='replay'&&job?.deadline_ms&&['running','paused'].includes(job.state))showBadges(job);
    notify();
  },2500);
}
void init().catch(e=>el('error').textContent=String(e));
