import test from 'node:test';
import assert from 'node:assert/strict';
import {atFrame,graph,liveHandoff,transition} from '../dist/timeline.js';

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
