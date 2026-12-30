import {TurnFeed,roleCounts} from '../dist/timeline.js';
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  metrics,
  cumulative,
  projection,
  retryRemainder,
  totals,
  defaults,
  estimate,
  series,
  day,
  selectPeriod,
  elapsed,
  closed,
} from '../dist/metrics.js';
import { badge, contextGrowth, missingUsage, renderTask, retryDetail, roleTokenCosts, tasks, sessionEstimate, turnDetail, avgSamples, avgLabel, lacksBreakdown, versionTable, openStats, initAnalytics } from '../dist/analytics.js';

test('context growth skips missing observations and distinguishes previous output',()=>{
  const row=(turns:number,input_tokens:number,output_tokens:number)=>({turns,input_tokens,output_tokens,cached_tokens:null,tokens:input_tokens+output_tokens,time:''});
  const data=[row(1,20,1),row(3,400,23),row(4,447,9),row(5,300,40),row(6,330,2)];
  assert.match(missingUsage(6,data),/^Нет замера за ход 2[.]/);
  assert.match(missingUsage(7,data),/^Нет замеров за ходы 2, 7[.]/);
  assert.equal(missingUsage(1,data.slice(0,1)),'');
  assert.match(contextGrowth(data),/3 → 4 · \+47 токенов\. Выход хода 3 · 23/);
  assert.equal(contextGrowth(data.slice(0,2)),'');
  assert.equal(contextGrowth(data.slice(2,4)),'');
});

const start = Date.UTC(2026, 0, 1);
const iso = (ms: number) => new Date(start + ms).toISOString();
const sample = {
  role: 'lead',
  name: 'model',
  tokens: 12000,
  input_tokens: 11000,
  cached_tokens: 2000,
  output_tokens: 1000,
  elapsed_us: 8000000,
  seq: 1,
  time: iso(1),
  ok: true,
};
const task = {
  id: 'a',
  state: 'merged',
  started: iso(0),
  last: iso(9000),
  returns: 0,
  retries: 0,
  ops: [sample],
};

test('a cache hit is not charged twice and missing counters are not free', () => {
  assert.deepEqual(estimate(task.ops, defaults), { kopecks: 240, partial: false });
  const unknown = { ...sample, cached_tokens: null };
  assert.equal(estimate([unknown], defaults).partial, true);
  assert.equal(estimate([unknown], [200, 200, 500, 0, 0, 0, 0, 0]).kopecks, 270);
  assert.equal(estimate([sample], [0, 0, 0, 0, 0, 0, 1, 0]).partial, true);
  assert.equal(estimate([{ ...sample, name: 'github' }], [0, 0, 0, 0, 0, 0, 0, 3]).kopecks, 300);
  assert.equal(
    estimate(Array(100).fill({ ...sample, input_tokens: 100, cached_tokens: 0, output_tokens: 0 }), defaults)
      .kopecks,
    200,
  );
});

test('only unsplit input varies, including reversed, zero and equal cache rates', () => {
  const unknown = { ...sample, cached_tokens: null };
  const range = { kopecks: 105, maxKopecks: 270, partial: true };
  assert.deepEqual(estimate([unknown], defaults), range);
  assert.deepEqual(estimate([unknown], [50, 200, ...defaults.slice(2)]), range);
  assert.deepEqual(estimate([unknown], [0, 200, ...defaults.slice(2)]),
    { kopecks: 50, maxKopecks: 270, partial: true });
  assert.deepEqual(estimate([unknown], [200, 200, ...defaults.slice(2)]), { kopecks: 270, partial: false });
  assert.deepEqual(estimate([{ ...sample, cached_tokens: 0 }], defaults), { kopecks: 270, partial: false });
  assert.deepEqual(estimate([sample, unknown], defaults), { kopecks: 345, maxKopecks: 510, partial: true });
  for (const op of [{ ...unknown, input_tokens: null }, { ...unknown, output_tokens: null }]) {
    const cost = estimate([op], defaults);
    assert.ok(cost.partial);
    assert.equal(cost.maxKopecks, undefined);
  }
});

test('R43 includes checks in both bounds and keeps the cumulative chart aligned with the total', () => {
  const ops = [
    ...[[7488, 250, 0], [24156, 9813, null], [7708, 3478, null], [6654, 355, 0]]
      .map(([input_tokens, output_tokens, cached_tokens], i) =>
        ({ ...sample, time: iso(i), input_tokens, output_tokens, cached_tokens })),
    { ...sample, time: iso(2), name: 'check', elapsed_us: 76144332 },
  ];
  assert.deepEqual(estimate(ops, defaults), { kopecks: 1289, maxKopecks: 1767, partial: true });
  const chart = cumulative({ ...task, ops }, defaults);
  assert.equal(chart.missing, false);
  assert.equal(chart.points.length, 4);
  assert.deepEqual(chart.points.at(-1), { at: start + 3, value: 1289, upper: 1767 });
  assert.equal(chart.points[0].upper, undefined);
});

test('the upper bound can grow alone and both endpoints round once after accumulation', () => {
  const ops = Array.from({ length: 100 }, (_, i) =>
    ({ ...sample, time: iso(i), input_tokens: 1, cached_tokens: null, output_tokens: 0 }));
  const rates = [200, 0, ...defaults.slice(2)];
  assert.deepEqual(estimate(ops, rates), { kopecks: 0, maxKopecks: 2, partial: true });
  const last = cumulative({ ...task, ops }, rates).points.at(-1);
  assert.equal(last?.value, 0);
  assert.equal(last?.upper, 2);
});

test('one accepted result absorbs retries and cancellations while wall time stays independent', () => {
  const jobs = [
    task,
    {
      ...task,
      id: 'b',
      state: 'stopped',
      returns: 1,
      last: iso(31000),
      ops: [sample, { ...sample, rework: true, ok: false }],
    },
  ];
  const s = metrics(jobs);
  assert.deepEqual(
    [s.n, s.ok, s.first, s.returned, s.perOk, s.median, s.p90],
    [2, 1, 50, 50, 36000, 9000, 31000],
  );
  assert.equal(s.rework.value, 12000);
  assert.equal(s.time, 24000000);
  assert.equal(metrics(jobs.slice(1)).perOk, null);
  assert.equal(metrics([]).median, null);
});

test('a legacy total survives missing breakdown, incomplete averages and missing CPU', () => {
  const m = metrics([
    task,
    {
      ...task,
      ops: [{ ...sample, input_tokens: null, output_tokens: null, cached_tokens: null, tokens: 3000 }],
    },
  ]);
  assert.equal(m.total.value, 15000);
  assert.deepEqual(m.avgIn, { value: 11000, n: 1 });
  assert.equal(m.input.missing, 1);
  assert.equal(m.cpu.missing, 2);
  assert.equal(totals([{ ...sample, tokens: null }]).total.value, 12000);
  assert.equal(metrics([{ ...task, partial: true }]).avg.value, null);
  assert.equal(
    metrics([{ ...task, ops: [{ ...sample, tokens: null, input_tokens: null }] }]).incomplete,
    true,
  );
});

test('UTC period boundaries separate operation time from completion and retain empty days', () => {
  const jobs = [
    { ...task, last: iso(day), ops: [sample, { ...sample, time: iso(day) }] },
    { ...task, state: 'running', ops: [sample] },
  ];
  const bins = series(jobs, start, start + 3 * day, false);
  assert.deepEqual(
    bins.map((b) => b.jobs.length),
    [0, 1, 0],
  );
  assert.equal(bins[1].jobs[0].ops.length, 2);
  assert.deepEqual(
    selectPeriod(jobs, start, start + day, true).map((x) => x.ops.length),
    [1, 1],
  );
  assert.equal(selectPeriod(jobs, start + day, start + day * 2, true)[0].ops.length, 1);
  assert.equal(jobs[0].ops.length, 2);
});
test('replay has no future or detached charges, live includes both', () => {
  const j = {
    ...task,
    rev: 1,
    history: [],
    usage: { ...task, ops: [sample, { ...sample, seq: 2 }, { ...sample, seq: null }] },
  };
  assert.deepEqual(projection(j, true).ops, [sample]);
  assert.equal(projection(j, false).ops.length, 3);
  assert.equal(cumulative(projection(j, true)).points.at(-1)?.value, 12000);
  assert.equal(cumulative(projection(j, false)).points.at(-1)?.value, 36000);
});

test('the chart groups simultaneous measurements and flags gaps without inventing zeroes', () => {
  const ops = [
    { ...sample, time: iso(3) },
    { ...sample, time: iso(2), tokens: null, input_tokens: null },
    sample, sample,
  ];
  assert.deepEqual(cumulative({ ...task, ops }), {
    points: [{ at: start + 1, value: 24000 }, { at: start + 3, value: 36000 }],
    missing: true,
  });
  assert.equal(cumulative({ ...task, ops }, defaults).missing, true);
  assert.equal(ops[0].time, iso(3));
});

test('a single poll can recover multiple turns without billing the operation twice', () => {
  const usage_by_turn = [1,2].map(turns => ({
    turns, time:iso(turns), input_tokens:5500, cached_tokens:1000, output_tokens:500, tokens:6000,
  }));
  const op = {...sample,id:'dev',time:iso(3),session:{turns:2,usage_by_turn}};
  const active = {...task,state:'running',history:[],timeline:[],usage:{...task,ops:[]}};
  const activity = {lead:{phase:'waiting',session:op.session,usage:{...sample,id:op.id,turns:2}}};
  const live = projection(active,false,activity);
  const saved = projection({...active,usage:{...task,ops:[op]}},false,activity);
  for(const report of [live,saved]) {
    assert.equal(report.ops.length,1);
    assert.deepEqual(cumulative(report,defaults).points,[{at:start+1,value:120},{at:start+2,value:240}]);
    assert.deepEqual(cumulative(report).points.map(p=>p.value),[6000,12000]);
    const fees = defaults.slice();
    fees[5] = 1;
    assert.equal(cumulative(report,fees).points.at(-1)?.value,340);
  }
  const interrupted = cumulative({...task,ops:[{...op,partial_tokens:true}]},defaults);
  assert.equal(interrupted.missing,true);
  assert.equal(interrupted.points.at(-1)?.value,240);
  const adjusted = {...op,input_tokens:12000,tokens:13000};
  assert.deepEqual(cumulative({...task,ops:[adjusted]},defaults).points,[{at:start+3,value:260}]);
});

test('a billed retry preserves the eight measured R28 turns and settles the difference once', () => {
  const usage_by_turn = [
    [8164,0,248],[8443,8192,192],[9703,0,239],[11318,8448,430],
    [12441,11520,24000],[36772,12288,3076],[39906,35328,1790],[42935,39680,446],
  ].map(([input_tokens,cached_tokens,output_tokens],i)=>({
    turns:i+1,time:iso(i+1),input_tokens,cached_tokens,output_tokens,tokens:input_tokens+output_tokens,
  }));
  const session = {turns:8,retries:1,usage_by_turn};
  const op = {...sample,time:iso(9),session,input_tokens:205219,cached_tokens:125184,output_tokens:31749,tokens:236968};
  const report = {...task,ops:[op]};
  assert.deepEqual(retryRemainder(op),{input_tokens:35537,cached_tokens:9728,output_tokens:1328,tokens:36865});
  const cost = cumulative(report,defaults);
  assert.equal(cost.points.length,9);
  assert.deepEqual(cost.points.slice(-2),[{at:start+8,value:3183},{at:start+9,value:3814}]);
  assert.equal(estimate(report.ops,defaults).kopecks,3814);
  assert.equal(cumulative(report).points.at(-1)?.value,236968);
  const fees = defaults.slice();
  fees[5] = 1;
  assert.deepEqual(cumulative(report,fees).points,[{at:start+9,value:3914}]);
  for (const change of [{cached_tokens:115455},{cached_tokens:155000},{tokens:236967},
    {partial_tokens:true},{session:{...session,turns:9}},{session:{...session,retries:0}},
    {session:{...session,usage_by_turn:usage_by_turn.map(t=>({...t,cached_tokens:null}))}}]) {
    assert.equal(retryDetail({...op,...change}),'');
    assert.equal(cumulative({...task,ops:[{...op,...change}]},defaults).points.length,1);
  }
});

test('the last cost step uses the same rounding as the task total', () => {
  const ops = Array.from({ length: 100 }, (_, i) => ({
    ...sample, time: iso(i), input_tokens: 1, cached_tokens: 0, output_tokens: 0,
  }));
  const chart = cumulative({ ...task, ops, partial: false }, defaults);
  assert.equal(chart.missing, false);
  assert.equal(chart.points.at(-1)?.value, 2);
  assert.equal(chart.points.at(-1)?.value, estimate(ops, defaults).kopecks);
});

test('projection keeps the frame boundary in history and includes every op live', () => {
  const who = (ops: { role?: string }[]) => ops.map((op) => op.role).sort();
  const first = {
    ...sample,
    role: 'developer#1',
    seq: 1,
    time: iso(100),
    tokens: 1000,
    input_tokens: 800,
    cached_tokens: 100,
    output_tokens: 200,
  };
  const second = {
    ...sample,
    role: 'developer#2',
    seq: 1,
    time: iso(200),
    tokens: 2000,
    input_tokens: 1500,
    cached_tokens: 300,
    output_tokens: 500,
  };
  const later = {
    ...sample,
    role: 'critic',
    seq: 2,
    time: iso(300),
    tokens: 3000,
    input_tokens: 2500,
    cached_tokens: 500,
    output_tokens: 500,
  };
  const j = {
    ...task,
    rev: 1,
    history: [],
    usage: { ...task, ops: [first, second, later] },
  };
  const before = j.usage.ops.map((op) => ({ ...op }));

  const historical = projection(j, true);
  assert.equal(historical.ops.length, 2);
  assert.deepEqual(who(historical.ops), ['developer#1', 'developer#2']);
  assert.equal(totals(historical.ops).total.value, 3000);

  const live = projection(j, false);
  assert.equal(live.ops.length, 3);
  assert.deepEqual(who(live.ops), ['critic', 'developer#1', 'developer#2']);
  assert.equal(totals(live.ops).total.value, 6000);

  assert.equal(j.rev, 1);
  assert.deepEqual(j.usage.ops, before);
});

test('R45 an active task lasts to the fixed current time in live and to the last event in replay', () => {
  const now = start + 12000;
  const running = { ...task, state: 'running', started: iso(0), last: iso(5000) };
  // Live: both areas measure a running task to one and the same current moment.
  assert.equal(elapsed(running, now), 12000);
  // Replay: the same task is measured strictly to its last event, even while it still runs.
  assert.equal(elapsed(running), 5000);
  assert.notEqual(elapsed(running, now), elapsed(running));
});

test('R45 a finished task keeps its duration at completion under a later fixed current time', () => {
  const now = start + 99999;
  const done = { ...task, started: iso(1000), last: iso(9000) };
  assert.equal(closed(done), true);
  // Live and replay both use the completion boundary, so the later moment never extends it.
  assert.equal(elapsed(done, closed(done) ? undefined : now), 8000);
  assert.equal(elapsed(done, closed(done) ? undefined : now), elapsed(done));
  assert.equal(elapsed(done, now), 98999); // only an explicit end would reach the fixed now
});

test('R45 missing or invalid boundaries yield no duration in either area', () => {
  assert.equal(elapsed({ ...task, started: null }), null);
  assert.equal(elapsed({ ...task, last: null }), null);
  assert.equal(elapsed({ ...task, started: iso(9000), last: iso(1000) }), null);
  assert.equal(elapsed(task, start - 1000), null);
  assert.equal(elapsed({ ...task, started: null }, start + 1000), null);
});

test('R45 duration is the boundary difference, not the sum of parallel operations', () => {
  const busy = {
    ...task,
    started: iso(0),
    last: iso(9000),
    ops: [
      { ...sample, time: iso(100) },
      { ...sample, time: iso(200) },
      { ...sample, time: iso(300) },
    ],
  };
  assert.equal(totals(busy.ops).time, 24000000); // 3 × 8 s of overlapping work
  assert.equal(elapsed(busy), 9000);
  assert.equal(elapsed(busy, start + 20000), 20000);
});

test('Live overlays each active session once, without changing replay or saved measurements', () => {
  const usage = { ...sample, id:'a', stage:'develop', turns:1, rework:true };
  const signals = {
    developer: { phase:'waiting', usage },
    'developer#2': { phase:'tool', usage:{...usage,id:'b',cached_tokens:null} },
  };
  const job = { ...task, state:'running', rev:3, iteration:1, history:[], timeline:[],
    usage:{...task,ops:[],partial:false} };
  const live = projection(job,false,signals);
  assert.equal(live.ops.length,2);
  assert.equal(totals(live.ops).rework.value,24000);
  assert.equal(totals(live.ops).cache.missing,1);
  assert.equal(estimate(live.ops,defaults).partial,true);
  assert.equal(projection(job,false,signals).ops.length,2);
  assert.equal(job.usage.ops.length,0);
  assert.equal(projection(job,true,signals).ops.length,0);
  assert.equal(projection({...job,state:'paused'},false,signals).ops.length,0);
  const saved = {...sample,id:'a',role:'developer',tokens:13000,output_tokens:2000};
  const racing = projection({...job,usage:{...job.usage,ops:[saved]}},false,signals);
  assert.deepEqual(racing.ops.map(o=>[o.role,o.tokens]),[['developer',13000],['developer#2',12000]]);
  assert.equal(racing.ops[0].liveTurns,undefined);
});

test('Live keeps the developer subtotal after a tool limit without usage and explains coverage', () => {
  const global = globalThis as { document?: unknown };
  const document = global.document;
  const storage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const nodes = new Map<string, {innerHTML:string;value:string}>();
  const getElementById = (id:string) => {
    if (!nodes.has(id)) nodes.set(id, { innerHTML:'',value:'role' });
    return nodes.get(id)!;
  };
  try {
    global.document = {getElementById};
    Object.defineProperty(globalThis, 'localStorage', {
      configurable:true, value:{ getItem:()=>JSON.stringify({show:true,rates:defaults}) },
    });
    const op = {...sample,role:'developer',stage:'develop'};
    const limit = {...op,ok:false,tokens:null,input_tokens:null,output_tokens:null,cached_tokens:null};
    const render = (ops:object[]) => renderTask({
      ...task, rev:1, iteration:1, history:[], timeline:[], usage:{...task,ops,partial:false},
    }, 'limit-cost');
    render([limit, op, op]);
    assert.match(retryDetail({...op,session:{turns:1,retries:1,usage_by_turn:[
      {turns:1,time:iso(1),input_tokens:5500,cached_tokens:1000,output_tokens:500,tokens:6000},
    ]}}),/без разбивки по ходам .*1,20 ₽/);
    assert.equal(badge('developer',1), '≥ 4,80 ₽');
    assert.match(getElementById('liveTotal').innerHTML, /Нет данных о токенах в 1 из 3 сеансов/);
    assert.match(getElementById('liveBars').innerHTML, /width:100%/);
    render([limit]);
    assert.equal(badge('developer',1), '—');
    render([{...op,cached_tokens:null}]);
    assert.equal(badge('developer',1), '1,05–2,70 ₽');
    assert.equal(roleTokenCosts('developer',1), 'Токены роли · Вход 0,55–2,20 ₽ · Выход 0,50 ₽');
    assert.equal(roleTokenCosts('critic',4), '');
    render([op]);
    assert.equal(badge('developer',1), '2,40 ₽');
    assert.equal(sessionEstimate(op), '2,40 ₽');
    assert.equal(sessionEstimate({...op, partial_tokens:true}), '≥ 2,40 ₽');
    assert.equal(sessionEstimate({...op, cached_tokens:null}), '1,05–2,70 ₽');
    const active = { ...task, state:'running', rev:1, iteration:1, history:[], timeline:[],
      usage:{...task,ops:[{...op,id:'old'}],partial:false} };
    for (const turns of [1,2,2]) {
      const usage = {id:'new',stage:'develop',rework:false,turns,time:iso(turns),
        input_tokens:11000*turns,cached_tokens:2000*turns,output_tokens:1000*turns,tokens:12000*turns};
      renderTask(active,'limit-cost',false,{developer:{phase:'waiting',usage}});
      const cost = turns===1?'4,80 ₽':'7,20 ₽';
      assert.match(turnDetail(usage),new RegExp('Ход '+turns+' · '+(turns===1?'2,40':'4,80')+' ₽'));
      assert.match(turnDetail({...usage,cached_tokens:null}),/из кэша —/);
      const parts = turns===1
        ? 'Вход без кэша 1,80 ₽ · Вход из кэша 0,10 ₽ · Выход 0,50 ₽'
        : 'Вход без кэша 3,60 ₽ · Вход из кэша 0,20 ₽ · Выход 1,00 ₽';
      assert.ok(turnDetail(usage).endsWith(parts), 'три стоимости по текущим ставкам после прежнего текста');
      assert.ok(turnDetail(usage).includes('Ход '+turns+' · '+(turns===1?'2,40':'4,80')+' ₽'), 'общая сумма сохранена');
      const unknown = turnDetail({...usage,cached_tokens:null});
      assert.equal(unknown, 'Ход '+turns+' · '+(turns===1?'1,05–2,70 ₽':'2,10–5,40 ₽')+
        ' · вход '+(11000*turns).toLocaleString('ru-RU')+' · из кэша — · выход '+
        (1000*turns).toLocaleString('ru-RU'), 'неизвестный кэш: прежний диапазон и «из кэша —»');
      assert.ok(!/Вход без кэша|Вход из кэша|Выход /.test(unknown), 'без разбивки при неизвестном кэше');
      assert.equal(badge('developer',1), cost+' · кэш роли 18,2%');
      assert.equal(roleTokenCosts('developer',1), turns===1
        ? 'Токены роли · Вход без кэша 3,60 ₽ · Вход из кэша 0,20 ₽ · Выход 1,00 ₽'
        : 'Токены роли · Вход без кэша 5,40 ₽ · Вход из кэша 0,30 ₽ · Выход 1,50 ₽');
      assert.ok(getElementById('liveTotal').innerHTML.includes(cost));
      assert.ok(getElementById('livePlot').innerHTML.includes(cost));
      assert.ok(getElementById('liveTotal').innerHTML.includes(((1+turns)*2000).toLocaleString('ru-RU')));
      const gap = {...active,usage:{...active.usage,ops:[limit]}};
      renderTask(gap,'limit-cost',false,{developer:{phase:'waiting',usage}});
      const minimum = turns===1?'≥ 2,40 ₽':'≥ 4,80 ₽';
      assert.equal(badge('developer',1), minimum+' · кэш сеанса 18,2%');
      renderTask(gap,'limit-cost',false,{developer:{phase:'generating',usage,session:{retries:1}}});
      assert.equal(badge('developer',1), minimum+' · кэш учтённых ходов 18,2%');
    }
    render([{...op,ok:false,partial_tokens:true}]);
    assert.equal(badge('developer',1), '≥ 2,40 ₽');
    const base = {id:'new',stage:'develop',rework:false,turns:1,time:iso(1),
      input_tokens:11000,cached_tokens:2000,output_tokens:1000,tokens:12000};
    assert.equal(turnDetail({...base,cached_tokens:0}),
      'Ход 1 · 2,70 ₽ · вход '+(11000).toLocaleString('ru-RU')+' · из кэша 0 · выход '+
      (1000).toLocaleString('ru-RU')+' · Вход без кэша 2,20 ₽ · Вход из кэша 0,00 ₽ · Выход 0,50 ₽',
      'нулевой кэш известен, стоимость части 0,00 ₽');
    assert.equal(turnDetail({...base,input_tokens:0,cached_tokens:0,output_tokens:0,tokens:0}),
      'Ход 1 · 0,00 ₽ · вход 0 · из кэша 0 · выход 0 · Вход без кэша 0,00 ₽ · Вход из кэша 0,00 ₽ · Выход 0,00 ₽',
      'нулевые токены дают 0,00 ₽ во всех частях');
    Object.defineProperty(globalThis, 'localStorage', {
      configurable:true, value:{ getItem:()=>JSON.stringify({show:true,rates:[0,50,500,...defaults.slice(3)]}) },
    });
    renderTask(active,'zero-rate',false,{developer:{phase:'waiting',usage:base}});
    assert.equal(turnDetail(base),
      'Ход 1 · 0,60 ₽ · вход '+(11000).toLocaleString('ru-RU')+' · из кэша '+(2000).toLocaleString('ru-RU')+
      ' · выход '+(1000).toLocaleString('ru-RU')+' · Вход без кэша 0,00 ₽ · Вход из кэша 0,10 ₽ · Выход 0,50 ₽',
      'нулевая ставка части показывается как 0,00 ₽');
    Object.defineProperty(globalThis, 'localStorage', {
      configurable:true, value:{ getItem:()=>JSON.stringify({show:false,rates:defaults}) },
    });
    renderTask(active,'no-cash',false,{developer:{phase:'waiting',usage:base}});
    assert.equal(turnDetail(base),
      'Ход 1 · вход '+(11000).toLocaleString('ru-RU')+' · из кэша '+(2000).toLocaleString('ru-RU')+
      ' · выход '+(1000).toLocaleString('ru-RU'),
      'без денежной оценки нет суммы и разбивки');
  } finally {
    global.document = document;
    if (storage) Object.defineProperty(globalThis, 'localStorage', storage);
    else Reflect.deleteProperty(globalThis, 'localStorage');
  }
});

test('R45 renderTask draws one shared duration above the chart and in the summary', () => {
  const now = start + 12000;
  const realNow = Date.now;
  const global = globalThis as { document?: unknown };
  const realDocument = global.document;
  const element = () => ({
    hidden: false,
    disabled: false,
    value: 'role',
    textContent: '',
    innerHTML: '',
  });
  const nodes = new Map(
    [
      'liveStats',
      'taskMetrics',
      'loop',
      'liveUnit',
      'liveTime',
      'livePlot',
      'liveTotal',
      'liveBars',
      'liveGroup',
      'taskSummary',
      'taskBreakdown',
    ].map((id) => [id, element()]),
  );
  Date.now = () => now;
  global.document = {
    getElementById: (id: string) => nodes.get(id) ?? element(),
  };
  const chart = () => nodes.get('liveTime')!.textContent;
  const summary = () => nodes.get('taskSummary')!.innerHTML;
  const job = (state: string, started: string | null, last: string | null, ops: object[] = [sample]) => ({
    id: 'a',
    state,
    rev: 1,
    iteration: 1,
    history: [],
    timeline:
      last == null
        ? []
        : [{ kind: 'frame', time: last, seq: 1, iteration: 1, from: 'lead', stage: 'lead', operations: [] }],
    usage: { started, last, ops, partial: false, retries: 0, category: 'general', version: null },
  });
  const both = (
    state: string,
    started: string | null,
    last: string | null,
    replay: boolean,
    expected: string,
    ops: object[] = [sample],
  ) => {
    renderTask(job(state, started, last, ops), 'a', replay);
    assert.equal(chart(), expected, state + ' liveTime at now=' + (now - start) / 1000 + 's');
    assert.ok(
      summary().includes('Длительность</small><b>' + expected + '</b>'),
      state + ' Длительность in taskSummary: ' + summary(),
    );
  };
  try {
    // Live: a running task lasts from its start to the fixed current moment (12 s) in both areas.
    both('running', iso(0), iso(5000), false, '00:12');
    // Replay: the same running task stops strictly at the selected event (5 s).
    both('running', iso(0), iso(5000), true, '00:05');
    // A finished task keeps its completion duration (5 s) under a later fixed now.
    both('merged', iso(0), iso(5000), false, '00:05');
    both('merged', iso(0), iso(5000), true, '00:05');
    // Missing or invalid boundaries leave '—' in both areas.
    both('running', null, iso(5000), false, '—'); // no start, live
    both('running', null, iso(5000), true, '—'); // no start, replay
    both('merged', iso(0), null, false, '—'); // no end, closed task
    both('running', iso(0), null, true, '—'); // no end, replay
    both('merged', iso(9000), iso(1000), false, '—'); // end before start, closed
    both('running', iso(9000), iso(1000), true, '—'); // end before start, replay
    both('running', iso(15000), iso(15000), false, '—'); // now before start, live
    // Parallel operations never sum up: 3 × 8 s of overlapping work stay a boundary difference.
    const busy = [
      { ...sample, time: iso(100) },
      { ...sample, time: iso(200) },
      { ...sample, time: iso(300) },
    ];
    assert.equal(totals(busy).time, 24000000);
    both('running', iso(0), iso(9000), false, '00:12', busy);
    assert.ok(!summary().includes('00:24'), 'summary must not sum parallel operations: ' + summary());
    both('running', iso(0), iso(9000), true, '00:09', busy);
    assert.ok(!summary().includes('00:24'), 'replay summary must not sum parallel operations: ' + summary());
  } finally {
    Date.now = realNow;
    if (realDocument === undefined) delete global.document;
    else global.document = realDocument;
  }
});

test('R46 tasks rows mark incomplete history and keep unmeasured cells distinct from zero', () => {
  const global = globalThis as { document?: unknown };
  const realDocument = global.document;
  global.document = { getElementById: () => ({ value: 'date' }) };
  const withOp = (over: object) => ({ ...sample, ...over });
  const jobs = [
    // Stopped partial task with known tokens.
    { id: 'stop', state: 'stopped', partial: true, ops: [withOp({ tokens: 120, input_tokens: 110, cached_tokens: 20, output_tokens: 10 })] },
    // Background improvement with a known cache hit of zero.
    { id: 'imp', state: 'ready', category: 'improvement', partial: true, ops: [withOp({ tokens: 300, input_tokens: 200, cached_tokens: 0, output_tokens: 100 })] },
    // Partial task with known rework tokens.
    { id: 'part', state: 'merged', partial: true, ops: [withOp({ tokens: 500, input_tokens: 400, cached_tokens: 100, output_tokens: 100, rework: true })] },
    // Partial report without any recorded operation.
    { id: 'empty', state: 'stopped', partial: true, ops: [] },
    // Full report whose measured consumption is a real zero.
    { id: 'zero', state: 'merged', partial: false, ops: [withOp({ tokens: 0, input_tokens: 0, cached_tokens: 0, output_tokens: 0 })] },
    // Full report with an unknown cache share for a single call.
    { id: 'cach', state: 'merged', partial: false, ops: [withOp({ tokens: 700, input_tokens: 700, cached_tokens: null, output_tokens: 0 })] },
    // Full report whose cache is only partly measured across two calls.
    { id: 'half', state: 'merged', partial: false, ops: [
      withOp({ tokens: 500, input_tokens: 400, cached_tokens: 300, output_tokens: 100 }),
      withOp({ tokens: 100, input_tokens: 100, cached_tokens: null, output_tokens: 0 }),
    ] },
  ].map((j) => ({
    id: 'a', state: 'merged', rev: 1, started: iso(0), last: iso(9000), category: 'feature',
    version: null, partial: false, ops: [], returns: 0, retries: 0, iterations: 1, ...j,
  }));
  const mark = ' <b class="warn">Неполная история</b>';
  const link = (id: string, title: string) =>
    '<button class="jobLink" data-job="' + id + '">#' + id + ' · ' + title + '</button>';
  const row = (...v: string[]) => '<tr>' + v.map((x) => '<td>' + x + '</td>').join('') + '</tr>';
  const tableHtml = (timeCol: string, rows: string[]) =>
    '<div class="scroll"><table><thead>' +
    '<tr>' + ['Задача', 'Тип', 'Состояние', timeCol, 'Вход', 'В т. ч. кэш', 'Выход', 'Токены', 'Доработка']
      .map((x) => '<th>' + x + '</th>').join('') + '</tr>' +
    '</thead><tbody>' + rows.join('') + '</tbody></table></div>';
  const closedRows = [
    row(link('stop', 'Новая функция'), 'Новая функция', 'Остановлено' + mark, '00:09', '110', '20', '10', '120', '0'),
    row(link('imp', 'Фоновое улучшение'), 'Фоновое улучшение', 'Локальный коммит' + mark, '00:09', '200', '0', '100', '300', '0'),
    row(link('part', 'Новая функция'), 'Новая функция', 'Слито' + mark, '00:09', '400', '100', '100', '500', '500'),
    row(link('empty', 'Новая функция'), 'Новая функция', 'Остановлено' + mark, '00:09', '—', '—', '—', '—', '—'),
    row(link('zero', 'Новая функция'), 'Новая функция', 'Слито', '00:09', '0', '0', '0', '0', '0'),
    row(link('cach', 'Новая функция'), 'Новая функция', 'Слито', '00:09', '700', '—', '0', '700', '0'),
    row(link('half', 'Новая функция'), 'Новая функция', 'Слито', '00:09', '500', '≥ 300', '100', '600', '0'),
  ];
  try {
    // The interval list shows every row; the factory table slices to its limit.
    assert.equal(tasks(jobs, jobs.length), tableHtml('Время', closedRows));
    assert.equal(tasks(jobs, 4), tableHtml('Время', closedRows.slice(0, 4)));
    // By operation date the same rows carry operation time instead of duration.
    const live = tasks(jobs, jobs.length, true);
    assert.ok(live.includes('<th>Время операций</th>'));
    assert.ok(live.includes('<th>В т. ч. кэш</th>'));
    assert.ok(live.includes(row(
      link('stop', 'Новая функция'), 'Новая функция', 'Остановлено' + mark,
      '00:08', '110', '20', '10', '120', '0',
    )));
    assert.ok(live.includes(row(
      link('empty', 'Новая функция'), 'Новая функция', 'Остановлено' + mark,
      '—', '—', '—', '—', '—', '—',
    )));
    assert.ok(live.includes(row(
      link('zero', 'Новая функция'), 'Новая функция', 'Слито', '00:08', '0', '0', '0', '0', '0',
    )));
    assert.ok(live.includes(row(
      link('cach', 'Новая функция'), 'Новая функция', 'Слито', '00:08', '700', '—', '0', '700', '0',
    )));
    assert.ok(live.includes(row(
      link('half', 'Новая функция'), 'Новая функция', 'Слито', '00:16', '500', '≥ 300', '100', '600', '0',
    )));
  } finally {
    if (realDocument === undefined) delete global.document;
    else global.document = realDocument;
  }
});

test('R47 per-task averages keep separate input and output samples across intervals', () => {
  const unsplit = { ...sample, input_tokens: null, output_tokens: null, cached_tokens: null, tokens: 3000 };
  const mismatched = { ...sample, tokens: 3000, input_tokens: 1100, output_tokens: 100 };
  const zeroIn = { ...sample, tokens: 50, input_tokens: 0, cached_tokens: 0, output_tokens: 50 };
  const jobs = [
    { ...task, id: 'a', last: iso(day), ops: [sample] },
    { ...task, id: 'b', last: iso(day), ops: [unsplit] },
    { ...task, id: 'c', last: iso(2 * day), ops: [mismatched] },
    { ...task, id: 'd', last: iso(2 * day), ops: [zeroIn] },
  ];
  const bins = series(jobs, start, start + 3 * day, false);
  const points = avgSamples(bins);
  // An empty interval keeps both averages unknown and no coverage.
  assert.deepEqual(points[0], { input: null, inputN: 0, output: null, outputN: 0, total: 0 });
  // A task without a breakdown does not remove the known other series.
  assert.deepEqual(points[1], { input: 11000, inputN: 1, output: 1000, outputN: 1, total: 2 });
  // A mismatched total and a measured zero both feed their own averages.
  assert.deepEqual(points[2], { input: 550, inputN: 2, output: 75, outputN: 2, total: 2 });
  // Each average matches metrics() over the interval's completed tasks.
  const m = metrics(bins[1].jobs);
  assert.equal(points[1].input, m.avgIn.value);
  assert.equal(points[1].inputN, m.avgIn.n);
  assert.equal(points[1].output, m.avgOut.value);
  assert.equal(points[1].outputN, m.avgOut.n);
  assert.equal(points[1].total, m.n);
});

test('R47 per-task labels show averages with coverage, dashes and zeros distinctly', () => {
  const full = avgLabel({ input: 11000, inputN: 1, output: 1000, outputN: 1, total: 2 });
  assert.ok(full.includes('Входные'));
  assert.ok(full.includes('Выходные'));
  assert.ok(full.includes('1 из 2'));
  assert.ok(!full.includes('Всего'));
  const gap = avgLabel({ input: null, inputN: 0, output: 0, outputN: 2, total: 2 });
  assert.ok(gap.includes('Входные —'));
  assert.ok(gap.includes('Выходные 0'));
  assert.ok(gap.includes('0 из 2'));
  assert.ok(gap.includes('2 из 2'));
  assert.ok(!gap.includes('Всего'));
  assert.equal(
    avgLabel({ input: null, inputN: 0, output: null, outputN: 0, total: 0 }),
    'Входные — · 0 из 0 · Выходные — · 0 из 0',
  );
});

test('R47 only summed modes fall back to exact totals, per-task keeps both series', () => {
  const unsplit = { ...sample, input_tokens: null, output_tokens: null, cached_tokens: null, tokens: 3000 };
  const mismatched = { ...sample, tokens: 3000, input_tokens: 1100, output_tokens: 100 };
  assert.equal(lacksBreakdown([{ ...task, ops: [sample] }]), false);
  assert.equal(lacksBreakdown([{ ...task, ops: [unsplit] }]), true);
  assert.equal(lacksBreakdown([{ ...task, ops: [mismatched] }]), true);
  const jobs = [
    { ...task, id: 'a', ops: [sample] },
    { ...task, id: 'b', ops: [unsplit] },
    { ...task, id: 'c', ops: [mismatched] },
  ];
  const t = metrics(jobs);
  // The exact total survives a missing or inconsistent breakdown and is never
  // replaced by the sum of the incomplete input and output components.
  assert.equal(t.total.value, 18000);
  assert.notEqual(t.total.value, t.input.value + t.output.value);
  const points = avgSamples(series(jobs, start, start + day, false));
  assert.equal(points.length, 1);
  assert.deepEqual(points[0], { input: 6050, inputN: 2, output: 550, outputN: 2, total: 3 });
});

test('R47 one-sided gaps drop only the missing side and stay inside their interval', () => {
  const inputOnly = { ...sample, tokens: 400, input_tokens: 400, cached_tokens: 0, output_tokens: null };
  const outputOnly = { ...sample, tokens: 60, input_tokens: null, output_tokens: 60 };
  const full = { ...sample, tokens: 110, input_tokens: 100, cached_tokens: 0, output_tokens: 10 };
  const unsplit = { ...sample, tokens: 999, input_tokens: null, output_tokens: null, cached_tokens: null };
  const next = { ...sample, tokens: 220, input_tokens: 200, cached_tokens: 0, output_tokens: 20 };
  const jobs = [
    { ...task, id: 'x', last: iso(day), ops: [inputOnly] },
    { ...task, id: 'y', last: iso(day), ops: [outputOnly] },
    { ...task, id: 'z', last: iso(day), ops: [full] },
    { ...task, id: 'u', last: iso(2 * day), ops: [unsplit] },
    { ...task, id: 'w', last: iso(2 * day), ops: [next] },
  ];
  const points = avgSamples(series(jobs, start, start + 3 * day, false));
  // A missing side never excludes the known side from its own sample.
  assert.deepEqual(points[1], { input: 250, inputN: 2, output: 35, outputN: 2, total: 3 });
  // A one-sided gap does not affect the neighbouring interval.
  assert.deepEqual(points[2], { input: 200, inputN: 1, output: 20, outputN: 1, total: 2 });
  // The averages match metrics() over the same completed tasks.
  const m = metrics(jobs.slice(0, 3));
  assert.equal(points[1].input, m.avgIn.value);
  assert.equal(points[1].inputN, m.avgIn.n);
  assert.equal(points[1].output, m.avgOut.value);
  assert.equal(points[1].outputN, m.avgOut.n);
  // A measured zero still counts towards coverage and renders as 0, not a dash.
  const zero = avgSamples(series(
    [{ ...task, id: 'o', last: iso(day - 1), ops: [{ ...sample, tokens: 30, input_tokens: 30, cached_tokens: 0, output_tokens: 0 }] }],
    start,
    start + day,
    false,
  ))[0];
  assert.deepEqual(zero, { input: 30, inputN: 1, output: 0, outputN: 1, total: 1 });
  assert.equal(avgLabel(zero), 'Входные 30 · 1 из 1 · Выходные 0 · 1 из 1');
  // An unmeasured side keeps its dash even when the other side is known.
  const one = avgSamples(series(
    [
      { ...task, id: 'p', last: iso(day - 1), ops: [inputOnly] },
      { ...task, id: 'q', last: iso(day - 1), ops: [unsplit] },
    ],
    start,
    start + day,
    false,
  ))[0];
  assert.deepEqual(one, { input: 400, inputN: 1, output: null, outputN: 0, total: 2 });
  assert.equal(avgLabel(one), 'Входные 400 · 1 из 2 · Выходные — · 0 из 2');
});

test('R48 version rows show return and first-try shares over the known sample', () => {
  // Small counters keep the locale-formatted cells free of thousand separators.
  const small = { ...sample, tokens: 120, input_tokens: 110, cached_tokens: 20, output_tokens: 10 };
  const v = (id: string, version: string, returns: number, partial?: boolean) => ({
    ...task,
    id,
    version,
    returns,
    partial: partial ?? false,
    ops: [small],
  });
  const jobs = [
    // v1 mixes known and incomplete history: two returns count once and the
    // partial tasks stay in the total but out of both share denominators.
    v('a', 'v1', 0, false),
    v('b', 'v1', 2, false),
    v('c', 'v1', 0, true),
    v('d', 'v1', 1, true),
    // v2 has no task with known history: both shares are dashes, sample 0 из 2.
    v('e', 'v2', 0, true),
    v('f', 'v2', 1, true),
    // v3 is fully known with a real zero return share: 0%, not a dash.
    v('g', 'v3', 0, false),
  ];
  const row = (...cells: string[]) =>
    '<tr>' + cells.map((x) => '<td>' + x + '</td>').join('') + '</tr>';
  const html = versionTable(jobs, 'version', false);
  assert.ok(html.includes('<th>Сразу</th>'));
  assert.ok(html.includes('<th>С возвратом</th>'));
  assert.ok(html.includes('<th>Известно</th>'));
  assert.ok(html.includes('<th>Со временем</th>'));
  // The shares match the equal-period metrics over the same completed tasks.
  const m = metrics(jobs.filter((j) => j.version === 'v1'));
  assert.equal(m.first, 50);
  assert.equal(m.returned, 50);
  assert.equal(m.known, 2);
  assert.equal(m.n, 4);
  assert.equal(m.timed, 4);
  assert.ok(html.includes(row(
    'v1', '4', '4', '50%', '50%', '2 из 4', '00:09', '00:09', '4 из 4', '110', '10', 'Неполно', '480',
  )));
  // Incomplete history is not absence of returns: the fully incomplete row
  // keeps the dashes and a zero known sample of the completed total, while
  // the duration sample still covers both completed tasks.
  assert.ok(html.includes(row(
    'v2', '2', '2', '—', '—', '0 из 2', '00:09', '00:09', '2 из 2', '—', '—', 'Неполно', '240',
  )));
  // A measured zero share renders 0%, not a dash.
  assert.ok(html.includes(row(
    'v3', '1', '1', '100%', '0%', '1 из 1', '00:09', '00:09', '1 из 1', '110', '10', '120', '120',
  )));
  assert.ok(html.includes('<td>Итого</td><td>7</td><td>7</td>'));
});

test('R48 a mixed sample counts tasks without duration in the total but not in the timed sample', () => {
  const small = { ...sample, tokens: 120, input_tokens: 110, cached_tokens: 20, output_tokens: 10 };
  const v = (id: string, version: string, over: object, partial?: boolean) => ({
    ...task,
    id,
    version,
    partial: partial ?? false,
    ...over,
  });
  // Two partial tasks have durations, one full task has no duration at all.
  // The known-history volume (1 из 3) stays independent of the timed sample
  // (2 из 3), and the no-duration task never shifts the percentiles.
  const jobs = [
    v('a', 'v1', { ops: [small] }, true),
    v('b', 'v1', { last: iso(31000), ops: [small] }, true),
    v('c', 'v1', { started: null, ops: [small] }),
  ];
  const m = metrics(jobs);
  assert.equal(m.n, 3);
  assert.equal(m.timed, 2);
  assert.equal(m.known, 1);
  assert.equal(m.median, 9000);
  assert.equal(m.p90, 31000);
  const row = (...cells: string[]) =>
    '<tr>' + cells.map((x) => '<td>' + x + '</td>').join('') + '</tr>';
  const html = versionTable(jobs, 'version', false);
  // Group row and total row carry the same timed sample of the same tasks.
  const expected = row(
    'v1', '3', '3', '100%', '0%', '1 из 3', '00:09', '00:31', '2 из 3', '110', '10', 'Неполно', '360',
  );
  assert.ok(html.includes(expected), html);
  assert.ok(html.includes(expected.replace('>v1<', '>Итого<')), html);
});

test('R48 a sample without durations shows 0 из N and dashes, not zeros', () => {
  const small = { ...sample, tokens: 120, input_tokens: 110, cached_tokens: 20, output_tokens: 10 };
  const v = (id: string, version: string, over: object) => ({
    ...task,
    id,
    version,
    ...over,
  });
  const jobs = [
    v('a', 'v1', { started: null, last: iso(9000), ops: [small] }),
    v('b', 'v1', { started: iso(0), last: null, ops: [small] }),
  ];
  const m = metrics(jobs);
  assert.equal(m.n, 2);
  assert.equal(m.timed, 0);
  assert.equal(m.median, null);
  assert.equal(m.p90, null);
  const row = (...cells: string[]) =>
    '<tr>' + cells.map((x) => '<td>' + x + '</td>').join('') + '</tr>';
  const html = versionTable(jobs, 'version', false);
  assert.ok(html.includes(row(
    'v1', '2', '2', '100%', '0%', '2 из 2', '—', '—', '0 из 2', '110', '10', '120', '240',
  )));
  assert.ok(html.includes(row(
    'Итого', '2', '2', '100%', '0%', '2 из 2', '—', '—', '0 из 2', '110', '10', '120', '240',
  )));
});

test('R48 measurement-date version rows keep no completion metrics', () => {
  const v = (id: string, version: string, partial?: boolean) => ({
    ...task,
    id,
    version,
    partial: partial ?? false,
  });
  const html = versionTable([v('a', 'v1'), v('b', 'v1', true)], 'version', true);
  assert.ok(html.includes('<th>Вход</th>'));
  assert.ok(html.includes('<th>Выход</th>'));
  for (const absent of ['Сразу', 'С возвратом', 'Известно', 'Принято', 'Медиана', 'P90', 'Со временем', 'Ток. / результат']) {
    assert.ok(!html.includes(absent), absent + ' must be absent in measurement-date mode');
  }
});

test('R49 the period cost chart keeps the known minimum column and separates the mixed cases', async () => {
  const global = globalThis as {
    document?: unknown;
    fetch?: unknown;
    localStorage?: unknown;
    ResizeObserver?: unknown;
    Element?: unknown;
  };
  const realDocument = global.document;
  const realFetch = global.fetch;
  const realNow = Date.now;
  const storage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const realObserver = global.ResizeObserver;
  const realElement = global.Element;
  const node = () => ({
    value: '',
    textContent: '',
    innerHTML: '',
    hidden: false,
    disabled: false,
    clientWidth: 340,
    showModal: () => {},
    onclick: null,
    onchange: null,
    onkeydown: null,
    options: [] as { value: string; hidden: boolean; disabled: boolean }[],
    selectedOptions: [] as { value: string; hidden: boolean; disabled: boolean }[],
  });
  const nodes = new Map<string, ReturnType<typeof node>>();
  const listeners = new Map<string, (e: unknown) => void>();
  const getElementById = (id: string) => {
    if (!nodes.has(id)) nodes.set(id, node());
    return nodes.get(id)!;
  };
  const set = (id: string) => getElementById(id);
  const job = (id: string, offset: number, opOver: object) => ({
    id,
    state: 'merged',
    stage: 'merged',
    title: 'Новая функция',
    rev: 1,
    started: iso(offset),
    last: iso(offset),
    category: 'feature',
    version: null,
    partial: false,
    returns: 0,
    retries: 0,
    iterations: 1,
    ops: [{ ...sample, ...opOver }],
  });
  // Five intervals: exact 2,00 ₽, known minimum ≥ 20,00 ₽, unknown cost,
  // measured zero and a 0,50–2,00 ₽ range from the unknown cache share.
  const jobs = [
    job('a0', 0, { input_tokens: 10000, cached_tokens: 0, output_tokens: 0, tokens: 10000 }),
    job('a1', day, { input_tokens: 100000, cached_tokens: 0, output_tokens: null, tokens: null }),
    job('a2', 2 * day, { input_tokens: null, cached_tokens: null, output_tokens: null, tokens: null }),
    job('a3', 3 * day, { input_tokens: 0, cached_tokens: 0, output_tokens: 0, tokens: 0 }),
    job('a4', 4 * day, { input_tokens: 10000, cached_tokens: null, output_tokens: 0, tokens: null }),
  ];
  const before = JSON.stringify(jobs);
  class ElementMock {}
  try {
    global.document = {
      getElementById,
      addEventListener: (type: string, fn: (e: unknown) => void) => listeners.set(type, fn),
    };
    Object.defineProperty(globalThis, 'localStorage', {
      configurable: true,
      value: { getItem: () => JSON.stringify({ show: true, rates: defaults }) },
    });
    global.fetch = async () => ({ ok: true, json: async () => ({ team: 'R49-cost', jobs }) });
    global.ResizeObserver = class { observe() {} };
    global.Element = ElementMock;
    Date.now = () => start + 6 * day;
    set('measure').value = 'price';
    set('measure').options = [
      { value: 'price', hidden: false, disabled: false },
      { value: 'total', hidden: false, disabled: false },
      { value: 'avg', hidden: false, disabled: false },
    ];
    set('measure').selectedOptions = [set('measure').options[0]];
    set('basis').value = 'date';
    set('kind').value = 'both';
    set('period').value = '0';
    set('sort').value = 'time';
    initAnalytics(() => {});
    openStats({ id: 'R49-cost', title: 'Фабрика', jobs }, () => {});
    await new Promise((r) => setTimeout(r, 0));
    await new Promise((r) => setTimeout(r, 0));
    const html = nodes.get('plot')!.innerHTML;
    const foot = nodes.get('trendFoot')!.textContent;
    const dayLabel = (i: number) =>
      new Date(start + i * day).toLocaleDateString('ru-RU', {
        day: '2-digit',
        month: '2-digit',
        year: '2-digit',
        timeZone: 'UTC',
      });
    // The accessible label and the tooltip mark the lower bound with ≥ and
    // show exact amounts without it, distinguishing every mixed case.
    const labels = ['2,00 ₽', '≥ 20,00 ₽', '—', '0,00 ₽', '0,50–2,00 ₽'];
    labels.forEach((label, i) => {
      assert.ok(
        html.includes('aria-label="' + dayLabel(i) + ' · ' + label + '"'),
        'bin ' + i + ' accessible label: ' + label,
      );
      assert.ok(html.includes('<title>' + dayLabel(i) + ' · ' + label + '</title>'), 'bin ' + i + ' tooltip');
    });
    // Column heights: the ≥ 20,00 ₽ bar is the tallest and stands above 2,00 ₽.
    const groups = new Map(
      [...html.matchAll(
        /<g data-bin="(\d+)"[^>]*aria-label="([^"]*)"[^>]*><title>[^<]*<\/title><rect x="[^"]*" y="([\d.]+)" width="[^"]*" height="([\d.]+)"/g,
      )].map((m) => [m[1], { label: m[2], y: Number(m[3]), height: Number(m[4]) }]),
    );
    assert.equal(groups.size, 7);
    assert.ok(groups.get('1')!.y < groups.get('0')!.y, '≥ 20,00 ₽ column is above 2,00 ₽');
    assert.ok(groups.get('1')!.height > groups.get('0')!.height);
    // The scale reaches 20 ₽ instead of capping at the exact 2,00 ₽.
    assert.ok(html.includes('>20</text>'), 'scale accounts for 20 ₽');
    // Unknown and measured zero both keep no column, but their labels differ.
    assert.equal(groups.get('2')!.height, 0);
    assert.equal(groups.get('3')!.height, 0);
    // The footnote explains the minimum and keeps the range reason next to it.
    assert.ok(foot.includes('≥ — известный минимум расходов.'), 'minimum explanation');
    assert.ok(foot.includes('Доля входных токенов из кэша неизвестна'), 'range reason kept');
    assert.ok(foot.includes('По известным измерениям.'), 'partial note');
    // Both bounds of the range stay drawn and the legend keeps both series.
    assert.ok(html.includes('0,50–2,00 ₽'));
    assert.ok(nodes.get('chartLegend')!.innerHTML.includes('Минимум · ₽'));
    assert.ok(nodes.get('chartLegend')!.innerHTML.includes('До максимума · ₽'));
    // Selecting the interval still opens its breakdown; rendering never
    // changes the source measurements.
    const click = new ElementMock() as unknown as {
      closest: (s: string) => { dataset: Record<string, string> };
    };
    click.closest = () => ({ dataset: { bin: '0' } });
    listeners.get('click')!({ target: click });
    const dialog = nodes.get('interval')!.innerHTML;
    assert.ok(dialog.includes(dayLabel(0)), 'interval heading');
    assert.ok(dialog.includes('data-job="a0"'), 'interval breakdown');
    // Selecting the ≥ 20,00 ₽ interval opens its breakdown as well.
    click.closest = () => ({ dataset: { bin: '1' } });
    listeners.get('click')!({ target: click });
    const dialog1 = nodes.get('interval')!.innerHTML;
    assert.ok(dialog1.includes(dayLabel(1)), 'interval heading 1');
    assert.ok(dialog1.includes('data-job="a1"'), 'interval breakdown 1');
    assert.equal(JSON.stringify(jobs), before, 'measurements unchanged');
  } finally {
    Date.now = realNow;
    if (realDocument === undefined) delete global.document;
    else global.document = realDocument;
    if (realFetch === undefined) Reflect.deleteProperty(globalThis, 'fetch');
    else global.fetch = realFetch;
    if (storage) Object.defineProperty(globalThis, 'localStorage', storage);
    else Reflect.deleteProperty(globalThis, 'localStorage');
    if (realObserver === undefined) Reflect.deleteProperty(globalThis, 'ResizeObserver');
    else global.ResizeObserver = realObserver;
    if (realElement === undefined) Reflect.deleteProperty(globalThis, 'Element');
    else global.Element = realElement;
  }
});

test('turn stream wins over delayed polling, preserves both attempts and yields to the ledger', () => {
  const feed = new TurnFeed();
  const j = {...task,state:'running',history:[],usage:{...task,ops:[]}};
  const event = (id:string,turns:number,t:number) => ({job:j.id,role:'developer',
    signal:{updated:iso(t),phase:'waiting',usage:{...sample,id,turns,stage:'develop'},
      session:{turns,tools:[],setup:{max_turns:24,max_tools:32}}}});
  const a=event('a',1,1),b=event('a',2,2),c=event('b',1,3);
  assert.equal(feed.receive(j,{...a,job:'other'}),false);
  assert.ok(feed.receive(j,b));
  assert.equal(feed.receive(j,a),false);
  assert.equal(feed.activity(j,{developer:a.signal}).developer.usage.turns,2);
  assert.ok(feed.receive(j,c));
  const pending=[...feed.pending.values()];
  const activity=feed.activity(j,{developer:b.signal});
  assert.equal(activity.developer.usage.id,'b');
  assert.equal(projection(j,false,activity,pending).ops.length,2);
  assert.equal(projection(j,true,activity,pending).ops.length,0);
  const saved={...j,usage:{...task,ops:[{...sample,id:'a'}]}};
  feed.reconcile(saved);
  assert.equal(feed.pending.size,1);
  assert.equal(feed.receive(saved,b),false);
  feed.reconcile({...saved,state:'merged'});
  assert.equal(feed.pending.size,0);
});

test('card totals include earlier sessions, limits belong only to the active one', () => {
  const calls = [[24,32],[12,24],[17,20]].map(([turns,n])=>({
    role:'developer',name:'model',session:{turns,tools:Array(n),setup:{max_tools:32,max_turns:24}}
  }));
  const counts=roleCounts(calls,'developer',1).counts.replaceAll(' ',' ');
  assert.equal(counts,'Всего · сеансов 3 · ходов 53 · вызовов 76');
  const current=roleCounts(calls,'developer',1,{session:calls[2].session,usage:{id:'live'}});
  assert.equal(current.counts.replaceAll(' ',' '),counts+' · Сейчас · Ход 17/24 · вызовы 20/32');
  const starting=roleCounts(calls.slice(0,2),'developer',1,{session:calls[2].session});
  assert.equal(starting.counts,current.counts);
  const resumed=roleCounts(calls.slice(0,2),'developer',1,{session:{...calls[2].session,resumed:true}});
  assert.equal(resumed.counts.replaceAll(' ',' '),'Всего · сеансов 2 · ходов 53 · вызовов 76 · Сейчас · Продолжение · Ход 17/24 · вызовы 20/32');
  const reviewers=calls.map((o,i)=>({...o,role:'tester#1',stage:i?'test':'develop'}));
  assert.match(roleCounts(reviewers,'tester#1',1).counts,/ходов 24/);
  assert.match(roleCounts(reviewers,'tester#1',3).counts,/ходов 29/);
});
