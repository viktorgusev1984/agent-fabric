import test from 'node:test';
import assert from 'node:assert/strict';
import {findingDetails,tune} from '../dist/timeline.js';

const finding=(tree, text='limit ordinary jobs')=>({
  role:'critic',kind:'rework',iteration:2,
  finding:{base:'base',tree,stage:'critic',files:['src/task.rs'],criteria:[{number:2,text}]}
});

test('return shows its own criterion and explicitly identifies gaps in older records',()=>{
  const text=findingDetails(finding('rejected')).join('\n');
  assert.match(text,/№2 · limit ordinary jobs/);
  assert.match(text,/Git · rejected/);
  assert.match(text,/проверки · не записана/);
  assert.match(findingDetails({kind:'rework'})[0],/не записаны/);
  assert.deepEqual(findingDetails({kind:'handoff'}),[]);
});

test('tune distinguishes incident evidence, missing history and repeated independent revisions',()=>{
  const job={history:[finding('a'),finding('a'),finding('b','different'),{kind:'rework'}]};
  const initial=tune(job).join('\n');
  assert.doesNotMatch(initial,/автоматическим тестом/);
  assert.match(initial,/связи с критерием · 1/);
  assert.match(initial,/после слияния нет/);
  const expanded={history:[...job.history,finding('b')],observations:[
    {outcome:'review',receipt:'ambiguous'},{outcome:'incident',environment:'prod',receipt:'report'}
  ]};
  const notes=tune(expanded).join('\n');
  assert.match(notes,/2 \(a, b\)/);
  assert.match(notes,/prod · report/);
  assert.doesNotMatch(notes,/ambiguous/);
});

test('daily report separates possible false stops, assignment cost and confirmed incidents',()=>{
  const notes=tune({history:[],tuning:{revision:7,at:1,questions:{developer:2},reversed:1,incident:true,incomplete:true}}).join('\n');
  assert.match(notes,/ложные остановки · 1/);
  assert.match(notes,/developer · 2/);
  assert.match(notes,/инцидент за пределами/);
  assert.doesNotMatch(notes,/после слияния нет/);
  assert.match(notes,/неполный/);
});
