import test from 'node:test';
import assert from 'node:assert/strict';
import {assignmentView,returnedToLead,liveAction,cardEvents} from '../dist/timeline.js';
import {budgetBadges,budgetTerms,deliveryTerms,correction,reworkRoute,assignmentChains,latestAssignments,matchesAssignment,atFrame,graph,label,handoffRows,phase,planRoute,liveHandoff,transition,movement,movementTitle} from '../dist/timeline.js';

const roles=['lead','developer','tester','critic','audit'];
const team=['a.ts','b.ts'].map(path=>[path]);
const frame={
  seq:2,history_len:2,from:'plan',stage:'develop',state:'running',kind:'experience',
  parts:2,completed:[0],running:[1],failed:[],iteration:1,pr:null,workers:{}
};
const job={
  id:'job',team:'team',messages:['first','later'],history:[
    {role:'owner',text:'first'},{role:'lead',text:'divide',parts:team},{role:'owner',text:'later'}
  ],adaptation:{parts:[],current:0},merged:'sha',state:'merged',stage:'done',rev:42,pr:7,
  url:'https://example.invalid/7',files:['later.ts'],patch:'private'
};

test('a guest appears at planning and keeps a single card on review',()=>{
  const guest={title:'Аудитор',setup:{skills:['security'],tools:['read_file'],max_turns:5,max_tools:4}};
  const planned={...job,...frame,adaptation:{...job.adaptation,specialists:[guest]}};
  const reviewers=graph(roles,planned)[4];
  assert.ok(reviewers.some(c=>c.key==='guest#1'&&c.invited&&c.planned&&c.title===guest.title));
  const review={...planned,stage:'critic',workers:{critic:[{key:'guest#1',title:guest.title,status:'running'}]}};
  assert.deepEqual(graph(roles,review)[4].map(c=>[c.key,c.state]),[['guest#1','active']]);
});

test('live cards describe assigned work and keep explicit statuses',()=>{
  const active={key:'developer#1',state:'active',status:'В работе'};
  const running={...job,...frame,timeline:[frame]};
  assert.equal(liveAction(active,running),'Готовит правки');
  assert.equal(liveAction(active,running,{phase:'testing'}),'Проверяет черновик');
  const back={...frame,from:'critic',kind:'rework'};
  assert.equal(liveAction(active,{...running,timeline:[back,frame]}),'Дорабатывает код');
  for(const status of ['↻ Повтор','Разбирает замечания','↶ На доработку']){
    assert.equal(liveAction({...active,status},running),status);
  }
  assert.equal(liveAction({...active,state:'passed',status:'Готово'},running),'Готово');
  assert.equal(liveAction(active,{...running,state:'paused'}),'В работе');
  for(const [stage,key,action] of [
    ['plan','lead','Составляет план'],['check','check#project','Проверяет проект'],
    ['test','tester#1','Сверяет критерии'],['critic','critic','Проверяет решение'],
    ['publish','github','Публикует PR'],['merge','github','Проверяет слияние']
  ])assert.equal(liveAction({...active,key},{...running,stage}),action);
});

test('the baseline card changes action after its own check completes',()=>{
  const card={key:'tester#baseline',state:'active',status:'В работе'};
  const check={...frame,operations:[{role:'check#project',name:'check'}]};
  const running={state:'running',stage:'plan',timeline:[check]};
  assert.equal(liveAction(card,running),'Проверяет исходный код');
  check.operations[0].role=card.key;
  running.timeline.push(frame);
  assert.equal(liveAction(card,running),'Сверяет результат');
});

test('retry, reassignment and review return have distinct paths in live view and replay',()=>{
  const retry={...frame,from:'develop',kind:'retry',failed:[1],running:[]};
  assert.equal(transition(retry),undefined);
  assert.equal(movement({...retry,kind:'rework'}),'retry');
  const lead={key:'lead',title:'Руководитель',status:'running'};
  const choice={...retry,seq:3,kind:'workers',workers:{recovery:[lead]}};
  const assign={...choice,seq:4,kind:'handoff',workers:{recovery:[{...lead,status:'passed'},
    {key:'developer#4',title:'Разработчик 4',status:'unchanged'},
    {key:'tester#1',title:'Тестировщик 1',status:'running',files:['b.ts']}]}};
  const source={...job,timeline:[retry,choice,assign]};
  assert.equal(graph(roles,atFrame(source,retry))[1][1].status,'↻ Повтор');
  assert.equal(graph(roles,atFrame(source,choice))[0][0].state,'active');
  const rows=graph(roles,atFrame(source,assign));
  assert.equal(movement(assign),'handoff');
  assert.equal(rows[1].find(c=>c.key==='developer#4')?.status,'Без правок');
  assert.deepEqual(rows.flat().filter(c=>c.state==='active').map(c=>c.key),['tester#1']);
  assert.equal(rows[3][0].status,'Ожидает');
  assert.equal(movement({...retry,from:'test',kind:'rework'}),'rework');
  const legacy={...atFrame(source,retry),history:[{role:'system'}]};
  assert.equal(movementTitle(handoffRows(roles,legacy),legacy),'↻ Повтор · Разработчик 2');
  assert.equal(movementTitle(rows,{...atFrame(source,assign),history:[{role:'tester#1'}]}),'Руководитель → Тестировщик 1');
  const check={...legacy,timeline:[{...retry,kind:'rework',from:'check'}],history:[{role:'tester'}]};
  assert.equal(movementTitle(handoffRows(roles,check),check),'Общие проверки → Руководитель');
});

test('completed return stays visible only after a review sent work to the lead',()=>{
  const retry={...frame,from:'develop',kind:'rework'};
  const back={...retry,seq:3,from:'critic'};
  const next={...frame,seq:4,from:'develop',stage:'check',kind:'stage'};
  const source={...job,timeline:[retry,back,next]};
  assert.equal(returnedToLead(atFrame(source,retry).timeline),false);
  assert.equal(returnedToLead(atFrame(source,next).timeline),true);
  assert.equal(reworkRoute(source.timeline),undefined);
  assert.equal(returnedToLead([{...back,rework_to:['developer']},next]),false);
});

test('rework points to the lead before the baseline, or only to the assigned developers',()=>{
  const history=[...job.history.slice(0,2),{role:'tester#baseline',text:'Проверено'},{role:'critic',kind:'rework'}];
  const back={...frame,seq:3,from:'critic',kind:'rework',history_len:4,running:[]};
  for(const [targets,titles] of [
    [['lead'],'Руководитель'],
    [['developer#2'],'Разработчик 2'],
    [['developer#1','developer#2'],'Разработчик 1, Разработчик 2']
  ]){
    const event={...back,rework_to:targets,completed:targets.length===2?[]:[0]};
    const replay=atFrame({...job,history,timeline:[event]},event);
    const rows=handoffRows(roles,replay);
    assert.deepEqual(reworkRoute(replay.timeline).targets,targets);
    assert.equal(movementTitle(rows,replay),'Критик → '+titles);
    assert.deepEqual(rows.flat().filter(c=>c.state==='hold').map(c=>c.key),targets);
    assert.equal(rows[0][1].state,'passed');
    if(targets[0]==='lead')assert.equal(rows[1][1].waitReason,'Ждёт решения руководителя');
  }
  const solo={...back,parts:0,completed:[],rework_to:['developer']};
  const j=atFrame({...job,history,timeline:[solo]},solo);
  assert.equal(movementTitle(handoffRows(roles,j),j),'Критик → Разработчик');
});

test('developer activity cannot redirect or replay a return to the lead',()=>{
  const back={...frame,seq:3,from:'check',kind:'rework',running:[],completed:[]};
  const start={...back,seq:4,from:'develop',kind:'workers',running:[0,1]};
  for(const event of [back,{...back,rework_to:['lead']}]){
    const events=[event,start];
    assert.deepEqual(reworkRoute(events).targets,['lead']);
    assert.equal(liveHandoff(events,3),undefined);
    assert.equal(reworkRoute([...events,{...start,kind:'handoff'}]),undefined);
    assert.equal(reworkRoute([...events,{...start,kind:'retry'}]),undefined);
  }
});

test('the boundary review lights up the tester without advancing the acceptance stage',()=>{
  const review={...frame,seq:3,from:'develop',kind:'workers',parts:0,running:[],completed:[],
    workers:{revision:[{key:'tester',title:'Проверка границ',status:'running'}]}};
  const source={...job,timeline:[frame,review]};
  const rows=graph(roles,atFrame(source,review));
  assert.deepEqual(rows.flat().filter(c=>c.state==='active').map(c=>c.key),['tester']);
  assert.equal(rows[3][0].status,'Проверяет границы');
  assert.equal(liveAction(rows[3][0],atFrame(source,review),{phase:'tool',session:{tools:[{name:'read_file'}]}}),'Читает файл');
  assert.equal(rows[1][0].waitReason,'Ждёт проверки границ');
  assert.equal(rows[2][0].state,'');
});

test('the lead receives the rejection before handing it to the developer',()=>{
  const back={...frame,seq:3,from:'test',kind:'rework',parts:0,running:[],completed:[],rework_to:['lead']};
  const reviewing={...back,seq:4,from:'develop',kind:'workers',
    workers:{revision:[{key:'lead',title:'Руководитель',status:'running'}]}};
  const handoff={...back,seq:5,from:'develop',kind:'handoff',history_len:3};
  const source={...job,history:[...job.history.slice(0,2),{role:'lead',kind:'handoff'}],timeline:[back,reviewing,handoff]};
  const rows=graph(roles,atFrame(source,reviewing));
  assert.deepEqual(rows.flat().filter(c=>c.state==='active').map(c=>c.key),['lead']);
  assert.equal(rows[1][0].waitReason,'Ждёт решения руководителя');
  const sent=atFrame(source,handoff);
  assert.equal(movementTitle(graph(roles,sent),sent),'Руководитель → Разработчик');
  assert.equal(reworkRoute(sent.timeline),undefined);
});

test('a solo retry never leaves a phantom developer beside the recovery worker',()=>{
  const parts=[['adaptation.rs','recovery_plan.rs']];
  const history=[{role:'lead',parts},{role:'developer#1',kind:'handoff'}];
  const retry={...frame,parts:1,history_len:1,completed:[],running:[],failed:[0],kind:'retry'};
  const source={...job,history,timeline:[retry]};
  const usage={ops:[{role:'developer'},{role:'developer#2'},{role:'developer#1'}]};
  const view=assignmentView({...source,history:[],usage});
  assert.deepEqual(view.usage.ops.map(o=>o.role),['developer','developer','developer']);
  assert.equal(usage.ops[1].role,'developer#2');
  const multi={...source,timeline:[frame,retry]};
  assert.equal(assignmentView(multi),multi);
  assert.deepEqual(graph(roles,atFrame(source,retry))[1].map(c=>c.title),['Разработчик']);
  for(const key of ['developer#1','developer']){
    const recovery=[{key:'lead',title:'Руководитель',status:'passed'},
      {key,title:'Разработчик 1',status:'running',files:['recovery_plan.rs']}];
    const handoff={...retry,seq:3,kind:'handoff',history_len:2,workers:{recovery}};
    const replay=atFrame({...source,timeline:[retry,handoff]},handoff);
    const live={...replay,adaptation:{...replay.adaptation,parts:key==='developer'?[]:parts}};
    for(const j of [replay,live]){
      const cards=graph(roles,j)[1];
      assert.deepEqual(cards.map(c=>[c.key,c.title,c.state,c.invited]),[[key,'Разработчик','active',false]]);
      assert.deepEqual(cards[0].files,['recovery_plan.rs']);
    }
  }
});

test('waiting and blocked reviewers refer to the unnumbered developer',()=>{
  for(const status of ['waiting','blocked']){
    const recovery=[
      {key:'developer',title:'Разработчик',status:'running',files:['module.ts']},
      {key:'tester#1',title:'Тестировщик 1',status,waiting_for:['developer'],files:['module.ts']}
    ];
    const current={...frame,parts:0,workers:{recovery}};
    const cards=graph(roles,atFrame({...job,timeline:[current]},current))[1];
    assert.equal(cards.length,2);
    const reviewer=cards.find(c=>c.key==='tester#1');
    assert.equal(reviewer.waitReason??reviewer.status,status==='waiting'?'Ждёт разработчика':'Нет результата от разработчика');
  }
});

test('seeking restores the original split and hides future results without mutating live state',()=>{
  const before=structuredClone(job);
  const old=atFrame(job,frame);
  assert.deepEqual(old.messages,['first']);
  assert.deepEqual(old.adaptation.parts,team);
  assert.equal(old.url,null);
  assert.equal(old.patch,undefined);
  assert.equal(old.merged,'');
  const rows=graph(roles,old);
  assert.deepEqual(rows[1].map(c=>c.state),['passed','active']);
  assert.deepEqual(rows[4].map(c=>c.key),['critic','audit']);
  assert.doesNotMatch(rows[5][0].title,/#7/);
  assert.deepEqual(graph(roles,job)[1].map(c=>c.key),['developer']);
  assert.deepEqual(job,before);
});

test('без назначения входной проверки руководитель связан со всеми разработчиками напрямую',()=>{
  const rows=graph(roles,atFrame(job,frame));
  assert.deepEqual(rows[0].map(c=>c.key),['lead']);
  const route=planRoute(rows[0]);
  assert.deepEqual(route.links,[]);
  assert.deepEqual(route.outgoing.map(c=>c.key),['lead']);
  assert.deepEqual(rows[1].map(c=>c.key),['developer#1','developer#2']);
  assert.deepEqual(rows[3].map(c=>c.key),['tester']);
  assert.ok(!rows.flat().some(c=>c.key==='tester#baseline'));
  assert.deepEqual(graph(roles)[0].map(c=>c.key),['lead']);
});

test('назначение входной проверки перестраивает маршрут только с соответствующего кадра',()=>{
  const worker={key:'tester#baseline',title:'Входная проверка',status:'running'};
  const before={...frame,seq:1,from:null,stage:'plan',kind:'start',completed:[],running:[]};
  const assigned={...before,seq:2,from:'plan',kind:'workers',history_len:3,workers:{reproduce:[worker]}};
  const finished={...assigned,seq:3,history_len:4,workers:{reproduce:[{...worker,status:'passed'}]}};
  const develop={...frame,seq:4,history_len:4,kind:'stage',completed:[],running:[0,1]};
  const source={...job,workers:finished.workers,timeline:[before,assigned,finished,develop],history:[
    ...job.history.slice(0,2),
    {role:'tester#baseline',text:'Начата входная проверка'},
    {role:'tester#baseline',text:'Дефект не подтверждён'}
  ]};
  const original=structuredClone(source);
  const initial=graph(roles,atFrame(source,before));
  assert.deepEqual(initial[0].map(c=>c.key),['lead']);
  assert.equal(initial[0][0].state,'active');
  const checking=graph(roles,atFrame(source,assigned));
  assert.deepEqual(checking[0].map(c=>c.key),['lead','tester#baseline']);
  assert.deepEqual(checking[0].map(c=>c.state),['passed','active']);
  assert.equal(checking[0][1].title,'Входная проверка');
  assert.ok(checking[1].every(c=>!c.state));
  const route=planRoute(checking[0]);
  assert.deepEqual(route.links.map(({from,to})=>[from.key,to.key]),[['lead','tester#baseline']]);
  assert.deepEqual(route.outgoing.map(c=>c.key),['tester#baseline']);
  assert.deepEqual(graph(roles,atFrame(source,finished))[0].map(c=>c.state),['passed','passed']);
  const developing=graph(roles,atFrame(source,develop));
  assert.deepEqual(developing[0].map(c=>c.state),['passed','passed']);
  assert.deepEqual(developing[1].map(c=>c.state),['active','active']);
  assert.deepEqual(planRoute(developing[0]).outgoing.flatMap(from=>developing[1].map(to=>[from.key,to.key])),[
    ['tester#baseline','developer#1'],['tester#baseline','developer#2']
  ]);
  assert.deepEqual(source,original);
});

test('входная проверка сохраняется по журналу при доработке и не заменяет финальных тестировщиков',()=>{
  const history=[...job.history.slice(0,2),
    {role:'tester#baseline',text:'Назначена входная проверка'},
    {role:'tester#baseline',text:'Дефект подтверждён'},
    {role:'tester#2',kind:'rework',text:'На доработку.'}
  ];
  const testing={...frame,seq:5,history_len:4,stage:'test',from:'test',kind:'workers',
    completed:[0,1],running:[],workers:{test:[
      {key:'tester#1',title:'Тестировщик 1',status:'passed'},
      {key:'tester#2',title:'Тестировщик 2',status:'failed'}
    ]}};
  const returned={...frame,seq:6,history_len:5,from:'test',kind:'rework',completed:[],running:[],workers:{}};
  const retry={...returned,seq:7,from:'develop',kind:'workers',iteration:2,running:[0,1]};
  const source={...job,history,timeline:[testing,returned,retry],workers:{}};
  const final=graph(roles,atFrame(source,testing));
  assert.deepEqual(final[0].map(c=>c.key),['lead','tester#baseline']);
  assert.equal(final[0][1].state,'passed');
  assert.deepEqual(final[2].map(c=>c.key),['system']);
  assert.deepEqual(final[3].map(c=>c.key),['tester#1','tester#2']);
  assert.deepEqual(final[3].map(c=>c.state),['passed','failed']);
  const rework=handoffRows(roles,atFrame(source,returned));
  assert.deepEqual(rework[0].map(c=>c.state),['hold','passed']);
  assert.equal(rework[3][1].state,'returned');
  assert.equal(correction([testing]),undefined);
  assert.equal(correction([testing,returned,retry]),returned);
  for(const kind of ['retry','handoff','rework']){
    assert.equal(correction([returned,retry,{...retry,kind}]),undefined);
  }
  assert.equal(correction([returned,retry,testing]),undefined);
  const next=handoffRows(roles,atFrame(source,retry));
  assert.deepEqual(next[0].map(c=>c.key),['lead','tester#baseline']);
  assert.equal(next[0][1].state,'passed');
  assert.deepEqual(planRoute(next[0]).outgoing.map(c=>c.key),['tester#baseline']);
  assert.deepEqual(next[1].map(c=>c.state),['active','active']);
  assert.deepEqual(next[3].map(c=>c.key),['tester']);
  assert.equal(next.flat().filter(c=>c.key==='tester#baseline').length,1);
});

test('входная проверка видна в текущем состоянии по назначению и по событиям без workers',()=>{
  const worker={key:'tester#baseline',title:'Входная проверка',status:'running'};
  const live={...job,state:'running',stage:'plan',history:[],workers:{reproduce:[worker]}};
  assert.deepEqual(graph(roles,live)[0].map(c=>c.state),['passed','active']);
  const started={...live,workers:{},history:[{role:'tester#baseline',text:'Начало'}]};
  assert.deepEqual(graph(roles,started)[0].map(c=>c.state),['passed','active']);
  const complete={...started,history:[...started.history,{role:'tester#baseline',text:'Недостаточно данных'}]};
  assert.deepEqual(graph(roles,complete)[0].map(c=>c.state),['passed','passed']);
});

test('directed transitions use recorded causes only',()=>{
  assert.equal(transition(frame).kind,'experience');
  const back={...frame,from:'critic',kind:'rework'};
  assert.deepEqual(transition(back),{from:4,to:0,kind:'rework'});
  assert.equal(transition({...back,kind:'snapshot'}),undefined);
  assert.equal(transition({...back,kind:'stage'}),undefined);
  assert.equal(transition({...back,state:'paused'}),undefined);
  assert.equal(transition({...frame,from:'plan',stage:'test'}),undefined);
});

test('design, stopped, failed, skipped and local-only runs are distinct',()=>{
  assert.ok(graph(roles).flat().every(c=>!c.state));
  const paused=atFrame(job,{...frame,state:'paused'});
  assert.deepEqual(graph(roles,paused)[1].map(c=>c.state),['passed','hold']);
  const failed=atFrame(job,{...frame,running:[],failed:[1]});
  assert.equal(graph(roles,failed)[1][1].state,'failed');
  assert.equal(graph(roles,{...job,state:'skipped'})[5][0].state,'');
  assert.equal(graph(roles,{...job,state:'stopped',stage:'test'})[3][0].status,'Остановлено');
  const local=graph(roles,{...job,state:'ready',improvement:{auto_merge:false}});
  assert.equal(local[5][0].title,'Локальный коммит');
});

test('R41 пауза держит статус и показывает причину только на карточке текущего этапа',()=>{
  const paused={...job,state:'paused',stage:'develop',
    history:[{role:'owner',text:'Требования'},{role:'system',text:'Пауза · Недоступна модель'}]};
  const hold=graph(roles,paused)[1][0];
  assert.equal(hold.state,'hold');
  assert.equal(hold.status,'Пауза');
  assert.equal(hold.waitReason,'Пауза · Недоступна модель');
  // Пауза не подсвечивает работу как активную, завершённые карточки целы.
  const rows=graph(roles,paused);
  assert.deepEqual(rows.flat().filter(c=>c.state==='active'),[]);
  assert.equal(rows[0][0].state,'passed');
  assert.equal(rows[0][0].status,'✓ Готово');
  // Причина не переносится на другие этапы и состояния.
  const later=graph(roles,{...paused,stage:'critic'});
  assert.deepEqual(later.flat().filter(c=>c.state==='hold'&&c.status==='Пауза').map(c=>c.key),['critic','audit']);
  assert.ok(later.flat().filter(c=>!(c.state==='hold'&&c.status==='Пауза'))
    .every(c=>c.waitReason!=='Пауза · Недоступна модель'));
  const stopped=graph(roles,{...job,state:'stopped',stage:'develop',
    history:[{role:'system',text:'Пауза · Недоступна модель'}]})[1][0];
  assert.equal(stopped.status,'Остановлено');
  assert.notEqual(stopped.waitReason,'Пауза · Недоступна модель');
});

test('R41 причина берётся из последней записи, обрезается и укорачивается до 160 символов',()=>{
  const card=(text:string)=>graph(roles,{...job,state:'paused',stage:'develop',history:[{role:'system',text}]})[1][0];
  assert.equal(card('  Недоступна модель  ').waitReason,'Пауза · Недоступна модель');
  assert.equal(card('Пауза · Недоступна модель').waitReason,'Пауза · Недоступна модель');
  assert.equal(card('а'.repeat(160)).waitReason,'Пауза · '+'а'.repeat(160));
  assert.equal(card('а'.repeat(161)).waitReason,'Пауза · '+'а'.repeat(159)+'…');
});

test('R41 префикс «Повтор этапа ·» сохраняется после удаления крайних пробелов',()=>{
  const card=graph(roles,{...job,state:'paused',stage:'develop',
    history:[{role:'system',text:'  Повтор этапа · Модель не ответила  '}]})[1][0];
  assert.equal(card.waitReason,'Пауза · Повтор этапа · Модель не ответила');
});

test('R41 причина считается по кодовым точкам и не разрывает эмодзи на границе',()=>{
  const card=(text:string)=>graph(roles,{...job,state:'paused',stage:'develop',history:[{role:'system',text}]})[1][0];
  const at160='а'.repeat(159)+'😀';
  assert.equal(card(at160).waitReason,'Пауза · '+at160);
  const over161='а'.repeat(158)+'😀'+'б'+'в';
  assert.equal(card(over161).waitReason,'Пауза · '+'а'.repeat(158)+'😀…');
});

test('R41 причина паузы разработки не переносится на карточку руководителя',()=>{
  const paused={...job,state:'paused',stage:'develop',
    workers:{revision:[{key:'lead',title:'Руководитель',status:'hold'}]},
    history:[{role:'system',text:'Пауза · Недоступна модель'}]};
  const rows=graph(roles,paused);
  assert.equal(rows[1][0].waitReason,'Пауза · Недоступна модель');
  assert.equal(rows[0][0].waitReason,undefined);
});

test('R41 при пустой причине остаётся только «Пауза» без подстановки прошлых записей',()=>{
  for(const history of [[],[{role:'system',text:''}],[{role:'system',text:'   '}],[{role:'system',text:'Пауза ·  '}]]){
    const card=graph(roles,{...job,state:'paused',stage:'develop',history})[1][0];
    assert.equal(card.status,'Пауза');
    assert.equal(card.waitReason,'Пауза');
  }
  const blank=graph(roles,{...job,state:'paused',stage:'develop',
    history:[{role:'system',text:'Старая причина'},{role:'system',text:'   '}]})[1][0];
  assert.equal(blank.waitReason,'Пауза');
});

test('R41 исторический кадр читает только записи в пределах history_len',()=>{
  const source={...job,state:'paused',stage:'develop',history:[
    {role:'lead',text:'План'},
    {role:'system',text:'Пауза · Текущая причина'}
  ]};
  const visible=atFrame(source,{...frame,history_len:1,state:'paused'});
  assert.deepEqual(visible.history.map(e=>e.text),['План']);
  assert.equal(graph(roles,visible)[1][0].waitReason,'Пауза · План');
  const zero=atFrame(source,{...frame,history_len:0,state:'paused'});
  assert.deepEqual(zero.history,[]);
  assert.equal(graph(roles,zero)[1][0].waitReason,'Пауза');
  const bounded=atFrame({...source,history:[...source.history,
    {role:'system',text:'Пауза · За границей'}]},{...frame,history_len:2,state:'paused'});
  assert.equal(graph(roles,bounded)[1][0].waitReason,'Пауза · Текущая причина');
});

test('R24 merged GitHub card keeps the PR, marks the merge and shows the unknown environment outcome',()=>{
  const card=graph(roles,job)[5][0];
  assert.equal(card.key,'github');
  assert.equal(card.state,'passed');
  assert.equal(label(job),'Слито · Исход в среде неизвестен');
  assert.match(card.title,/#7/);
  assert.match(card.title,/Слито/);
  assert.equal(card.status,'Исход в среде неизвестен');
  // Слияние не выдается за подтверждённую выкладку, а SHA — за версию в среде.
  assert.doesNotMatch(card.title+card.status,/\bsha\b/);
  assert.doesNotMatch(card.status,/(выкладк|развёрнут|подтвержд|успешн)/i);
  const noPr=graph(roles,{...job,pr:null})[5][0];
  assert.equal(noPr.title,'GitHub · Слито');
  assert.equal(noPr.status,'Исход в среде неизвестен');
});

test('R24 merge outcome is hidden before merge, on the local commit card and in early frames',()=>{
  const open=graph(roles,{...job,state:'running',stage:'publish'})[5][0];
  assert.equal(open.title,'GitHub · PR #7');
  assert.doesNotMatch(open.title,/Слито/);
  assert.notEqual(open.status,'Исход в среде неизвестен');
  assert.equal(label({...job,state:'running',stage:'publish'}),'Публикация');
  const local=graph(roles,{...job,state:'ready',improvement:{auto_merge:false}})[5][0];
  assert.equal(local.title,'Локальный коммит');
  assert.notEqual(local.status,'Исход в среде неизвестен');
  assert.equal(label({...job,state:'ready',improvement:{auto_merge:false}}),'Локальный коммит');
  const early=atFrame(job,frame);
  assert.equal(early.pr,null);
  assert.equal(label(early),'Разработка');
  const old=graph(roles,early)[5][0];
  assert.doesNotMatch(old.title,/#7|Слито/);
  assert.notEqual(old.status,'Исход в среде неизвестен');
});

test('coalesced live updates animate a verified handoff once, never a synthetic jump',()=>{
  const plan={seq:1,stage:'plan',from:null,kind:'start',state:'running'};
  const batch={...frame,seq:3,from:'develop',kind:'workers'};
  const stream=[plan,frame,batch];
  assert.equal(liveHandoff(stream,1),frame);
  assert.equal(liveHandoff(stream,2),undefined);
  assert.equal(liveHandoff(stream,3),undefined);
  assert.equal(liveHandoff(stream,0),undefined);
  assert.equal(liveHandoff([...stream,{...batch,seq:4,stage:'check',kind:'stage'}],1),undefined);
  assert.equal(liveHandoff([...stream,{...batch,seq:4,state:'paused'}],1),undefined);
});

test('four visual phases keep all workers and the actual rejecting reviewer',()=>{
  assert.deepEqual([0,1,2,3,4,5].map(phase),[0,1,2,2,2,3]);
  const prev={...frame,stage:'critic',kind:'workers',workers:{critic:[
    {key:'critic',title:'Критик',status:'passed'},
    {key:'audit',title:'Аудитор',status:'failed'}
  ]}};
  const reject={...frame,seq:3,from:'critic',kind:'rework',running:[],completed:[]};
  const source={...job,timeline:[prev,reject],history:[...job.history,{role:'audit',kind:'rework'}]};
  const rows=handoffRows(roles,atFrame(source,reject));
  assert.deepEqual(rows[4].map(c=>c.state),['passed','returned']);
  assert.equal(movementTitle(rows,source),'Аудитор → Руководитель');
  assert.deepEqual(rows[1].map(c=>c.state),['','']);
  assert.equal(rows[5][0].state,'');
  assert.equal(prev.workers.critic[1].status,'failed');
  const solo=handoffRows(roles,atFrame(source,{...reject,parts:0}));
  assert.equal(solo[1][0].waitReason,'Ждёт решения руководителя');
  const retry={...frame,kind:'workers',seq:4};
  assert.ok(handoffRows(roles,atFrame({...source,timeline:[prev,reject,retry]},retry))[4].every(c=>!c.state));
});

test('develop stage with two running parts renders two active developer cards and invites only the second',()=>{
  const parts=[['a.ts','c.ts'],['b.ts']];
  const source={...job,state:'running',stage:'develop',completed:[],running:[0,1],failed:[],
    adaptation:{parts,current:0,running:[0,1]}};
  const rows=graph(roles,source);
  assert.equal(rows[1].length,2);
  assert.deepEqual(rows[1].map(c=>c.state),['active','active']);
  assert.ok(!rows[1][0].invited);
  assert.equal(rows[1][1].invited,true);
  assert.deepEqual(rows[1].map(c=>c.files),[['a.ts','c.ts'],['b.ts']]);
});

test('test stage renders two separate tester cards with distinct passed and running states',()=>{
  const parts=[['a.ts','c.ts'],['b.ts']];
  const source={...job,state:'running',stage:'test',completed:[],running:[],failed:[],
    adaptation:{parts,current:0},
    workers:{test:[
      {key:'tester#1',title:'Тестировщик 1',status:'passed'},
      {key:'tester#2',title:'Тестировщик 2',status:'running'}
    ]}};
  const rows=graph(roles,source);
  assert.equal(rows[3].length,2);
  assert.deepEqual(rows[3].map(c=>c.key),['tester#1','tester#2']);
  assert.deepEqual(rows[3].map(c=>c.title),['Тестировщик 1','Тестировщик 2']);
  assert.equal(rows[3][0].state,'passed');
  assert.equal(rows[3][1].state,'active');
  assert.deepEqual(rows[3].map(c=>c.files),[['a.ts','c.ts'],['b.ts']]);
});

test('recovery shows individual blockers, handoffs and retries without changing other running cards',()=>{
  const lead={key:'lead',title:'Руководитель',status:'running'};
  const choice={...frame,completed:[],running:[],workers:{recovery:[lead]}};
  const source={...job,timeline:[choice]};
  const rows=(workers:any[],role='lead')=>graph(roles,{
    ...atFrame(source,{...choice,workers:{recovery:workers}}),timeline:[{...choice,kind:'retry'}],history:[{role,kind:'retry'}]
  });
  assert.deepEqual(rows([lead])[1].map(c=>c.waitReason),['Ждёт решения руководителя','Ждёт решения руководителя']);
  const planning=atFrame(source,choice);
  assert.deepEqual(assignmentChains(graph(roles,planning)[1],planning).links.map(l=>l.from+'>'+l.to),[
    'plan>developer#1','developer#1>acceptance','plan>developer#2','developer#2>acceptance'
  ]);
  const active=[
    {...lead,status:'passed'},
    {key:'developer#3',title:'Разработчик 3',files:['b.ts'],status:'running'},
    {key:'developer#4',title:'Разработчик 4',files:['c.ts'],status:'running'},
    {key:'tester#1',title:'Тестировщик 1',status:'waiting',waiting_for:['developer#3','developer#4']}
  ];
  const cards=rows(active,'developer#4')[1];
  assert.deepEqual(cards.map(c=>c.waitReason),['Нет назначения в этой попытке','Передано №3',undefined,undefined,'Ждёт разработчиков №3, №4']);
  assert.deepEqual(cards.filter(c=>c.state==='active').map(c=>c.status),['В работе','↻ Повтор']);
  active[1].status='passed';
  assert.equal(rows(active)[1].at(-1)?.waitReason,'Ждёт разработчика №4');
  active[2].status='failed';
  active[3].status='blocked';
  assert.equal(rows(active)[1].at(-1)?.status,'Нет результата от №4');
});

test('waiting reasons in replay use dependencies recorded at that revision',()=>{
  const split={...frame,completed:[],running:[0],depends_on:[[],[1]]};
  const source={...job,adaptation:{...job.adaptation,depends_on:[[],[]]}};
  const history=graph(roles,atFrame(source,split));
  assert.equal(history[1][1].waitReason,'Ждёт разработчика №1');
  assert.equal(history[3][0].waitReason,'Ждёт общих проверок');
  assert.equal(graph(roles,atFrame(source,{...split,depends_on:undefined}))[1][1].waitReason,'В очереди на запуск');
  assert.equal(graph(roles,atFrame(source,{...split,completed:[0],running:[1]}))[1][1].waitReason,undefined);
});

test('file checks consume only their writers or an independent snapshot before acceptance',()=>{
  const recovery=[
    {key:'developer#1',title:'Разработчик 1',status:'running',waiting_for:[]},
    {key:'developer#2',title:'Разработчик 2',status:'running',waiting_for:[]},
    {key:'tester#1',title:'Тестировщик 1',status:'waiting',waiting_for:['developer#1','developer#2']},
    {key:'critic#1',title:'Критик 1',status:'failed',waiting_for:[]}
  ];
  const f={...frame,workers:{recovery}};
  const current={...atFrame(job,f),history:[{role:'critic#1',text:'Есть замечания'}]};
  const rows=graph(roles,current);
  const result=assignmentChains(rows[1],current);
  assert.deepEqual(result.lanes.map(l=>l.cards.map(c=>c.key)),[
    ['developer#1','developer#2'],['critic#1','tester#1']
  ]);
  assert.equal(result.lanes[1].cards[0].status,'Есть замечания');
  assert.deepEqual(result.links.map(l=>l.from+'>'+l.to),[
    'plan>developer#1','plan>developer#2','developer#1>tester#1','developer#2>tester#1',
    'tester#1>acceptance','snapshot>critic#1','critic#1>acceptance'
  ]);
  assert.ok(rows.slice(2,5).flat().every(c=>c.planned&&!c.state));
  assert.deepEqual(rows.slice(2,5).map(row=>row[0].title),['Тесты CI','Тестировщик','Критик']);
  assert.equal(latestAssignments([frame,f,frame]),1);
  assert.equal(latestAssignments([frame]),-1);
  assert.equal(matchesAssignment('tester#1',3,'develop'),false);
  assert.equal(matchesAssignment('tester#1',1,'test'),false);
  assert.equal(matchesAssignment('tester#1',3,'test'),true);
});

test('recorded dependencies create sequential work lanes and do not leak across attempts',()=>{
  const current=atFrame(job,{...frame,depends_on:[[],[1]]});
  const result=assignmentChains(graph(roles,current)[1],current);
  assert.equal(result.lanes.length,2);
  assert.deepEqual(result.links.map(l=>l.from+'>'+l.to),[
    'plan>developer#1','developer#1>developer#2','developer#2>acceptance'
  ]);
  for(const waiting_for of [undefined,['developer#1']]){
    const legacy={...current,workers:{recovery:[{key:'tester#1',title:'Тестировщик',status:'blocked',waiting_for}]}};
    const old=assignmentChains(graph(roles,legacy)[1],legacy);
    assert.ok(!old.snapshot);
    assert.ok(!old.links.some(l=>l.to==='tester#1'));
  }
});

test('owner sees project-specific authority and required checks before delivery',()=>{
  const manual=deliveryTerms();
  assert.equal(deliveryTerms({mode:'manual'}),manual);
  for(const t of [manual,deliveryTerms({mode:'manual'})]){
    assert.match(t,/L2.*владелец/);
    assert.match(t,/После локальной проверки и ревью команда откроет PR/);
    assert.match(t,/не меняет общую ветку/);
    assert.match(t,/решение о слиянии принимает владелец в GitHub/);
    assert.match(t,/Риск:/);
    assert.match(t,/выкладка не разрешена/);
  }
  const local=deliveryTerms({mode:'local'});
  assert.match(local,/L3.*автоматически.*CI не задан/);
  assert.match(local,/Обязательный удалённый CI не задан/);
  const github=deliveryTerms({mode:'github',timeout_seconds:300,required:[
    {name:'build',app_id:42,paths:['web/']},
    {name:'lint',app_id:7,paths:['src/']},
    {name:'integration',app_id:99,paths:['tests/','src/']},
    {name:'nightly',app_id:3,paths:[]}
  ]});
  assert.match(github,/L3.*build.*App 42.*web\/.*300/);
  // Риск GitHub условен: успешный CI не гарантирует слияние (защита ветки).
  assert.match(github,/Риск: после успешных проверок сервер может автоматически слить PR/);
  assert.doesNotMatch(github,/после успешных проверок слияние выполнится автоматически/);
  for(const t of [local,github]){
    assert.match(t,/L3/);
    assert.match(t,/автоматически/);
    assert.match(t,/После локальной проверки и ревью команда откроет PR/);
    assert.match(t,/общая ветка изменится без дополнительного подтверждения владельца/);
    assert.match(t,/Риск:/);
    assert.match(t,/выкладка не разрешена/);
  }
  // Все обязательные проверки со своими приложениями, путями и сроком ожидания.
  const checks:[string,number,string[]][]=[
    ['build',42,['web/']],['lint',7,['src/']],['integration',99,['tests/','src/']],['nightly',3,[]]
  ];
  for(const [name,app,paths] of checks){
    assert.ok(github.includes(name+' (App '+app+')'+(paths.length?' для '+paths.join(', '):'')),name);
  }
  assert.match(github,/· до 300 с/);
});

test('R21 shows the budget before dispatch and distinguishes unknown from zero',()=>{
  assert.equal(budgetTerms(), '');
  assert.match(budgetTerms({seconds:456,model:{total_micros:500000000,reserve_micros:23000000}}), /456.*500.*23/);
  assert.deepEqual(budgetBadges({}), []);
  assert.deepEqual(budgetBadges({returns_used:2,return_limit:5}), ['Возвраты · 2 из 5']);
  assert.deepEqual(budgetBadges({returns_used:2,return_limit:2,needs_clarification:true}),
    ['Возвраты · 2 из 2','Нужно ваше уточнение']);
  assert.deepEqual(budgetBadges({deadline_ms:3000},1001), ['Осталось времени · 2 с']);
  assert.deepEqual(budgetBadges({deadline_ms:3000},3001), ['Осталось времени · 0 с']);
  assert.deepEqual(budgetBadges({remaining_micros:null}), ['Расход неизвестен']);
  assert.deepEqual(budgetBadges({remaining_micros:0,remaining_iterations:0,remaining_seconds:0,reserved_micros:50}),
    ['Осталось итераций · 0','Осталось времени · 0 с','Доступно · 0 ед.','В резерве · 0,00005 ед.']);
});

test('live shows the actual tool and its outcome without exposing input or inventing calls',async()=>{
  const {toolTrace}=await import('../dist/timeline.js');
  const card={key:'developer',state:'active',status:'В работе'};
  const j={...job,...frame};
  const session={turns:2,tools:[{name:'read_file',ok:true},{name:'edit',ok:null}]};
  const signal={phase:'tool',session};
  assert.equal(liveAction(card,j,signal),'Правит файл');
  assert.equal(toolTrace(session),'read_file → edit …');
  session.tools[1].ok=true;
  assert.equal(liveAction(card,j,signal),'Изменил файл');
  session.tools[1].ok=false;
  assert.equal(liveAction(card,j,signal),'Сбой · edit');
  assert.equal(liveAction(card,{...j,state:'paused'},signal),'В работе');
  assert.equal(liveAction(card,j,{phase:'waiting'}),'Ждёт ответа');
  assert.equal(toolTrace({turns:1,tools:[]}),'Без вызовов инструментов');
});

test('live generation takes precedence over a completed tool and a previous failed session',()=>{
  const card={key:'developer',state:'active',status:'↻ Повтор'};
  const j={...job,...frame};
  const session={turns:3,retries:4,tools:[{name:'glob',ok:true}]};
  for(const [phase,status] of [['waiting','Ждёт ответа'],['generating','Анализирует'],['answering','Формирует ответ'],['retrying','Повторяет запрос №4']]){
    assert.equal(liveAction(card,j,{phase,session}),status);
  }
  assert.equal(liveAction(card,j),card.status);
});

test('active cards keep the last tool and retry context while generation resumes',async()=>{
  const {liveDetail,incidentText}=await import('../dist/timeline.js');
  const retry={kind:'retry',turn:3,number:2,reason:'Ошибка соединения'};
  const session={turns:3,retries:2,incidents:[retry],tools:[{name:'read_file',ok:true}]};
  const signal={phase:'generating',session,last_file:'web/analytics.ts',retry_limit:3};
  assert.equal(liveDetail(signal),'read_file web/analytics.ts ✓ · Повторы 2/3 · Ошибка соединения');
  assert.equal(incidentText(retry),'Ход 3 · Повтор запроса №2 · Ошибка соединения');
  session.turns++;
  assert.equal(liveDetail(signal),'read_file web/analytics.ts ✓ · Повторы 2/3');
  assert.equal(liveDetail(undefined),'');
});

test('retry and tool errors move from live to stored journal once, scoped to role, stage and replay',async()=>{
  const {jobJournal}=await import('../dist/timeline.js');
  const at=n=>new Date(1000*n).toISOString();
  const session={turns:3,retries:1,incidents:[
    {time:at(2),turn:2,kind:'retry',number:1,delay_ms:1500},
    {time:at(3),turn:2,kind:'tool_error',tool:'edit'}
  ]};
  const op={role:'developer',name:'model',stage:'develop',time:at(4),iteration:1,session,ok:false,error:'Незавершённый сеанс агента'};
  const j={...job,...frame,history:[{role:'owner',time:at(1),text:'start'}]};
  const live=jobJournal(j,{developer:{session,phase:'generating'}});
  assert.equal(live.length,3);
  assert.match(live[1].text,/Разработка · попытка 1 · Ход 2 · Повтор запроса №1 · задержка 1500 мс/);
  assert.match(live[2].text,/Ошибка инструмента edit/);
  const saved=jobJournal({...j,usage:{ops:[op]}});
  assert.deepEqual(saved.slice(0,3).map(e=>e.text),live.map(e=>e.text));
  assert.match(saved[3].text,/Ход 3 · Незавершённый сеанс агента/);
  const next=jobJournal({...j,usage:{ops:[op,{...op,session:undefined,ok:true}]}},{developer:{session:{...session,incidents:[{...session.incidents[0],time:at(5)}]}}});
  assert.match(next.at(-1).text,/попытка 3/);
  const f={...frame,history_len:1,time:at(1)};
  const replay={...j,timeline:[f,{...f,seq:3,time:at(4),operations:[op]}],usage:{ops:[op]}};
  assert.equal(jobJournal(atFrame(replay,f)).length,1);
  assert.equal(jobJournal(atFrame(replay,replay.timeline[1])).length,4);
  assert.equal(j.history.length,1);
});

test('failed reads show a reason and project path only in the matching job and replay frame',async()=>{
  const {jobJournal,withSessionDetails,incidentText}=await import('../dist/timeline.js');
  const error={kind:'tool_error',tool:'read_file',time:new Date(1000).toISOString(),turn:3,
    reason:'Файл не найден в рабочей папке агента'};
  const op={id:'a',role:'developer',name:'model',stage:'develop',time:error.time,seq:4,iteration:2,
    session:{turns:4,incidents:[error]},ok:true};
  const full={...op,session:{turns:4,incidents:[{...error,file:'web/timeline.ts'}]}};
  const j={...job,history:[],timeline:[{...frame,seq:4,operations:[full]}]};
  const usage=withSessionDetails(j,{ops:[op]});
  assert.match(jobJournal({...j,usage})[0].text,/Ход 3 · Ошибка инструмента read_file · web\/timeline.ts · Файл не найден/);
  assert.equal(op.session.incidents[0].file,undefined);
  assert.equal(withSessionDetails({...j,timeline:[]},{ops:[op]}).ops[0],op);
  assert.match(incidentText({...error,reason:undefined}),/Причина не сохранена/);
  assert.equal(incidentText({...error,tool:'grep_search',file:'web',reason:'Некорректное регулярное выражение'}),
    'Ход 3 · Ошибка инструмента grep_search · web · Некорректное регулярное выражение');
});

test('a failed draft check appears once with its filtered diagnostic',async()=>{
  const {jobJournal}=await import('../dist/timeline.js');
  const event={role:'developer',time:new Date().toISOString(),kind:'draft_check',text:'Проверка черновика не пройдена. TS123'};
  const op={name:'check',stage:'develop',role:event.role,time:event.time,ok:false};
  assert.deepEqual(jobJournal({...job,history:[event],usage:{ops:[op]}}),[event]);
});

test('late model receipts show stop timing without inventing a cause',async()=>{
  const {jobJournal}=await import('../dist/timeline.js');
  const op={role:'lead',seq:null,name:'model',ok:false,time:'2026-12-30T00:21:59.978Z',
    error:'Не удалось получить или проверить ответ модели'};
  const j={...job,state:'stopped',history:[],usage:{ops:[op]},
    timeline:[{...frame,state:'stopped',time:'2026-12-30T00:21:59.712Z'}]};
  assert.match(jobJournal(j)[0].text,/после остановки задачи/);
  op.time='2026-12-30T00:21:59.000Z';
  assert.ok(jobJournal(j)[0].text.endsWith(op.error));
  op.time='2026-12-30T00:21:59.978Z';
  op.error='Остановлено владельцем';
  assert.ok(jobJournal(j)[0].text.endsWith(op.error));
});

test('legacy failures resolve only their own retry or pause, without future replay events',async()=>{
  const {operationError}=await import('../dist/timeline.js');
  const op={role:'tester',seq:3,name:'model',ok:false};
  const j={...job,history:[{role:'system',text:'Пауза · tester — Невалидный JSON модели'}],
    timeline:[{...frame,history_len:0},{...frame,seq:3,history_len:0,operations:[op]},
      {...frame,seq:4,from:'develop',history_len:1,state:'paused'}]};
  assert.equal(operationError(j,op),'Невалидный JSON модели');
  assert.match(operationError(j,{...op,role:'developer'}),/Причина не сохранена/);
  assert.match(operationError(atFrame(j,j.timeline[1]),op),/Причина не сохранена/);
});

test('a clarification highlights the lead and only the requester in live and replay',()=>{
  const workers={
    consultation:[{key:'lead',requester:'guest#1',title:'Руководитель',status:'running'}],
    critic:[{key:'critic',title:'Критик',status:'passed'},{key:'guest#1',title:'Аудитор',status:'running'}]
  };
  const asking={...frame,stage:'critic',from:'critic',parts:0,kind:'consultation',workers};
  const active={...job,...asking,workers,timeline:[asking]};
  for(const view of [active,atFrame(active,asking)]){
    const cards=graph(roles,view).flat();
    const card=key=>cards.find(c=>c.key===key);
    assert.equal(card('critic').state,'passed');
    assert.equal(card('guest#1').status,'Ждёт руководителя');
    assert.equal(liveAction(card('lead'),view),'Отвечает на вопрос');
    assert.equal(liveAction(card('lead'),view,{phase:'answering'}),'Формирует ответ');
  }
  const answered=graph(roles,{...active,workers:{critic:workers.critic}});
  assert.equal(answered[0][0].state,'passed');
  assert.equal(answered[4][1].state,'active');
});

test('cards keep the question count and limit change after resuming without leaking future replies',()=>{
  const ask={role:'developer',kind:'consultation',text:'Исчерпан лимит вызовов инструментов'};
  const reply={role:'lead',recipient:'developer',kind:'consultation',
    text:'Рекомендация · Разработчик. Повышаю лимит для этого назначения — вызовы 32 → 48. Продолжи.'};
  const timeline=[0,1,2,2].map((history_len,i)=>({...frame,seq:i+1,history_len,parts:0,
    stage:i===3?'check':'develop',from:'develop',kind:i===1||i===2?'consultation':'advance'}));
  const done={...job,timeline,history:[ask,reply]};
  const badge=(j,key)=>handoffRows(roles,j).flat().find(c=>c.key===key).consultation;
  assert.equal(badge(atFrame(done,timeline[0]),'developer'),undefined);
  assert.equal(badge(atFrame(done,timeline[1]),'developer'),'К руководителю · 1');
  for(const view of [done,atFrame(done,timeline[2]),atFrame(done,timeline[3])]){
    assert.equal(badge(view,'developer'),'К руководителю · 1 · вызовы 32 → 48');
    assert.equal(badge(view,'lead'),'Обращений · 1 · вызовы 32 → 48');
    assert.equal(badge(view,'tester'),undefined);
    assert.deepEqual(cardEvents(view,'lead',0),[ask,reply]);
  }
  const twice={...done,history:[ask,reply,ask,{...reply,text:'Прочитай тесты.'}]};
  assert.equal(badge(twice,'developer'),'К руководителю · 2 · Ответ получен');
  const second={...done,state:'running',stage:'test',history:[ask,reply,
    {...ask,role:'tester',text:'Невалидный JSON модели'},
    {...reply,recipient:'tester',text:'Верни один JSON-объект.'}]};
  assert.equal(badge(second,'lead'),'Обращений · 2 · Ответ дан');
  assert.equal(badge(second,'developer'),'К руководителю · 1 · вызовы 32 → 48');
  assert.equal(badge(second,'tester'),'К руководителю · 1 · Ответ получен');
  assert.equal(liveAction(graph(roles,second)[3][0],second,{phase:'waiting'}),'Ждёт ответа модели');
});

test('only the requesting reviewer gets the consultation and the answer',()=>{
  const j={...job,workers:{critic:[{key:'guest#1',title:'Аудитор',status:'passed'},{key:'critic',title:'Критик',status:'passed'}]},
    history:[{role:'guest#1',kind:'consultation',text:'Как проверить?'},
      {role:'lead',recipient:'guest#1',kind:'consultation',text:'Проверь данные.'}]};
  const [guest,critic]=graph(roles,j)[4];
  assert.equal(guest.consultation,'К руководителю · 1 · Ответ получен');
  assert.equal(critic.consultation,undefined);
});

test('project memory replay shows pinned knowledge, then agent notes and only finally the merge',()=>{
  const inherited=[{job:'prior',seq:50,source:'agent',text:'known at start'}];
  const saved=[{job:'job',seq:42,source:'merge',text:'approved'},{job:'job',seq:3,source:'agent',text:'worker'}];
  const j={...job,project_memory:{inherited,saved}};
  assert.deepEqual(atFrame(j,frame).project_memory,{inherited,saved:[]});
  assert.deepEqual(atFrame(j,{...frame,seq:3}).project_memory,{inherited,saved:[saved[1]]});
  assert.deepEqual(atFrame(j,{...frame,seq:42}).project_memory,j.project_memory);
  assert.equal(atFrame(job,frame).project_memory,undefined);
});

test('queued acceptance shows the blocking job or pull request only while waiting',()=>{
  const entry={state:'running',stage:'check',waiting_for:{id:'123456789',pr:null}};
  assert.equal(label(entry),'В очереди за задачей #123456');
  assert.equal(label({...entry,waiting_for:{id:'abc',pr:7}}),'Ожидает слияния PR #7');
  assert.equal(label({...entry,state:'paused'}),'Пауза');
  assert.equal(label({...entry,waiting_for:undefined}),'Запуск проверок');
});

test('observations apply only to merged tasks and preserve unknown outcomes',()=>{
  const job={state:'merged',stage:'done'};
  assert.equal(label(job),'Слито · Исход в среде неизвестен');
  for(const [outcome,text] of [['deployed','Выложено, наблюдений нет'],['review','Нужен разбор'],
    ['incident','Подтверждён инцидент'],['healthy','Работа подтверждена']] as const){
    const observation={environment:'stage',outcome};
    assert.equal(label({...job,observation}),'Слито · stage · '+text);
    assert.equal(label({state:'running',stage:'test',observation}),'Тестирование');
  }
});

test('queue identifies capacity and the file owner without hiding pauses',()=>{
  const base={stage:'plan',state:'running'};
  const owner={id:'abcdef1234',pr:null};
  for(const [reason,name] of [['ci','CI'],['review','проверяющие'],['capacity','лимит']] as const){
    assert.ok(label({...base,waiting_for:{...owner,reason}}).includes(name));
  }
  assert.equal(label({...base,waiting_for:{...owner,reason:'ci',seconds:120}}),'В очереди 2 мин · заняты проверки CI');
  const task={...base,stage:'develop',waiting_for:{...owner,reason:'resource' as const,path:'src/a.ts'}};
  assert.match(label(task),/src\/a\.ts.*#abcdef/);
  assert.equal(label({...task,state:'paused'}),label({...base,state:'paused'}));
});

test('live shows the change of approach, the specialist and the advice in replay',()=>{
  const choosing={...job,...frame,workers:{advisory:[{key:'lead',status:'running'}]}};
  const rows=graph(roles,choosing);
  assert.equal(rows[0][0].status,'Меняет подход');
  assert.equal(rows[1][0].waitReason,'Ждёт разбора');
  const invitation={role:'lead',recipient:'advisor#recovery',kind:'strategy_selected',title:'Диагностика',text:'why?'};
  const investigating={...choosing,history:[invitation],workers:{advisory:[{key:'advisor#recovery',status:'running'}]}};
  const [lead,advisor]=graph(roles,investigating)[0];
  assert.equal(lead.status,'Ждёт рекомендацию');
  assert.equal(advisor.title,'Диагностика');
  assert.equal(advisor.state,'active');
  assert.ok(advisor.invited);
  const advice={role:'advisor#recovery',recipient:'developer',kind:'specialist_advice',text:'step'};
  const done={...investigating,workers:{},history:[invitation,advice]};
  assert.equal(graph(roles,done)[0][1].state,'passed');
  assert.deepEqual(cardEvents(done,'advisor#recovery',0),[invitation,advice]);
  assert.deepEqual(cardEvents(done,'developer',1),[advice]);
  const fallback={role:'lead',recipient:'developer',kind:'strategy_fallback',text:'continue'};
  const continued={...done,history:[invitation,fallback]};
  assert.match(graph(roles,continued)[0][1].status,/Продолжаем по плану/);
  assert.notEqual(graph(roles,continued)[0][1].state,'passed');
  assert.deepEqual(cardEvents(continued,'developer',1),[fallback]);
});

test('delegated planning is visible live, on handoff and in replay without phantom invitations',()=>{
  const plan={...job,state:'running',stage:'plan',timeline:[]};
  const key='planner#lead';
  assert.deepEqual(graph(roles,plan)[0].map(c=>c.key),['lead']);
  const active=handoffRows(roles,{...plan,activity:{[key]:{phase:'tool'}}})[0];
  assert.equal(active[0].waitReason,'Ждёт планировщика');
  assert.equal(active[1].state,'active');
  assert.equal(active[1].invited,true);
  const op={role:key,name:'model',stage:'plan',ok:true};
  const handoff=graph(roles,{...plan,usage:{ops:[op]},activity:{lead:{phase:'waiting'}}})[0];
  assert.deepEqual(handoff.map(c=>c.state),['active','passed']);
  assert.deepEqual(planRoute(handoff).outgoing.map(c=>c.key),['lead']);
  const check=planRoute([...handoff,{key:'tester#baseline'}]);
  assert.deepEqual(check.links.map(({from,to})=>[from.key,to.key]),[['lead',key],['lead','tester#baseline']]);
  assert.deepEqual(check.outgoing.map(c=>c.key),['tester#baseline']);
  const replay=graph(roles,{...plan,stage:'develop',timeline:[{...frame,operations:[op]}]})[0];
  assert.deepEqual(replay.map(c=>c.state),['passed','passed']);
  const failed=graph(roles,{...plan,state:'paused',timeline:[{...frame,operations:[{...op,ok:false}]}]})[0];
  assert.equal(failed[1].state,'failed');
});
