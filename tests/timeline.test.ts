import test from 'node:test';
import assert from 'node:assert/strict';
import {atFrame,graph,handoffRows,phase,liveHandoff,transition} from '../dist/timeline.js';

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

test('directed transitions use recorded causes only',()=>{
  assert.equal(transition(frame).kind,'experience');
  const back={...frame,from:'critic',kind:'rework'};
  assert.deepEqual(transition(back),{from:4,to:1,kind:'rework'});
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
  assert.deepEqual(rows[1].map(c=>c.state),['hold','hold']);
  assert.equal(rows[5][0].state,'');
  assert.equal(prev.workers.critic[1].status,'failed');
  const solo=handoffRows(roles,atFrame(source,{...reject,parts:0}));
  assert.equal(solo[1][0].state,'hold');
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
