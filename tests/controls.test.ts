import test from 'node:test';
import assert from 'node:assert/strict';
import {parseCases,parseSamples,sampleCases,sampleComparison} from '../dist/controls.js';
import {regression} from '../dist/regression.js';
import {shadow} from '../dist/shadow.js';

test('control files replay outputs and ignore imported verdicts',()=>{
  const data=sampleCases();
  const result=regression(parseCases(data));
  assert.equal(result.decision,'review');
  assert.equal(result.cost,3);
  assert.deepEqual(result.evidence,['case-2','case-3']);
  Object.assign(data.cases[2],{candidate:'2 ',after:true});
  assert.equal(regression(parseCases(data)).decision,'blocked');
  data.cases[2].id=' case-1 ';
  assert.throws(()=>parseCases(data));
  const cases=sampleCases();
  cases.cases.push({...cases.cases[1],given:'другой вход'});
  assert.throws(()=>parseCases(cases));
  const renamed=sampleCases();
  renamed.cases[1]={...renamed.cases[0],id:'independent',training:false,cost:1};
  assert.throws(()=>parseCases(renamed));
  renamed.cases.reverse();
  assert.throws(()=>parseCases(renamed));
  for(const key of ['training','given','expected','candidate','required','prior']){
    const bad=sampleCases();
    delete bad.cases[1][key];
    assert.throws(()=>parseCases(bad));
  }
});
test('pilot examples compare one dimension and use full time, including transfers',()=>{
  for(const kind of ['route','operation']){
    const data=sampleComparison(kind);
    const result=shadow(parseSamples(data));
    assert.equal(result.decision,'pilot');
    assert.equal(result.before,12);
    assert.equal(result.after,kind==='route'?7:5);
    data.samples[0].allowed=false;
    assert.equal(shadow(parseSamples(data)).decision,'blocked');
    Object.assign(data.samples[0],{allowed:'true'});
    assert.throws(()=>parseSamples(data));
  }
  for(const value of [null,NaN,Infinity,-2,'4']){
    const data=sampleComparison('route');
    data.samples[0].after.transfer=value;
    assert.throws(()=>parseSamples(data));
  }
});

test('blocking failures take precedence over incomplete pilot data',()=>{
  for(const kind of ['route','operation'])for(const metric of ['cost','time']){
    for(let flags=0;flags<256;flags++){
      const s=sampleComparison(kind);
      s.metric=metric;
      const x=s.samples[0];
      if(flags&1)x.allowed=false;
      if(flags&2)x.after.passed=false;
      if(flags&4)x.after.contract='other';
      if(flags&8)x.after[kind==='route'?'step':'route']='other';
      if(flags&16)s.controls=['wrong'];
      if(flags&32)s.window='';
      if(flags&64)x.after[metric==='cost'?'cost':'transfer']=null;
      if(flags&128)x.required=false;
      const expected=(flags&15)?'blocked':flags?'insufficient':'pilot';
      assert.equal(shadow(s).decision,expected,[kind,metric,flags].join(' '));
    }
  }
});

test('a regression proposal needs every independent admission condition',()=>{
  const base=parseCases(sampleCases());
  for(const item of [
    {...base,confirmed:false},
    {...base,incident:''},
    {...base,cases:base.cases.slice(1)},
    {...base,cases:base.cases.filter(c=>c.id!=='case-2')},
    {...base,cases:base.cases.map(c=>({...c,required:false}))},
    {...base,cases:base.cases.slice(0,1)}
  ])assert.equal(regression(item).decision,'proposal');
});

import {compareAlternatives,sampleAlternatives} from '../dist/controls.js';
test('variants share the baseline, training exclusions and rollback',()=>{
  const data=sampleAlternatives();
  const r=compareAlternatives(data);
  assert.equal(r.rollback,'report-v1');
  assert.deepEqual(r.results.map(v=>v.allowed),[true,true,false]);
  assert.deepEqual(r.results[2].failures,['week-0']);
  data.cases[0].training=true;
  assert.ok(compareAlternatives(data).results.every(v=>!v.allowed));
  delete data.cases[1].skill;
  assert.throws(()=>compareAlternatives(data));
  assert.throws(()=>compareAlternatives({...sampleAlternatives(),rollback:''}));
  const legacy=sampleAlternatives().cases.map(c=>({...c,usedCandidate:c.agent.used,candidate:c.agent.result}));
  assert.equal(compareAlternatives(legacy).results[0].allowed,true);
});
