import type {Regression} from './regression.js';
import type {Shadow} from './shadow.js';
import {assess,type Trial} from './specialization.js';

// Only parse observations. Never trust a decision or a precomputed pass flag
// from an imported file.
function object(v:unknown){
  if(v===null||typeof v!=='object'||Array.isArray(v))throw Error();
  return v as Record<string,unknown>;
}
function rows(v:unknown):unknown[]{
  if(!Array.isArray(v)||v.length>10000)throw Error();
  return v;
}
function str(v:unknown){
  if(typeof v!=='string'||!v.trim())throw Error();
  return v;
}
function flag(v:unknown){
  if(typeof v!=='boolean')throw Error();
  return v;
}
function measurement(v:unknown){
  if(typeof v!=='number'||!Number.isFinite(v)||v<0)throw Error();
  return v;
}
function cost(v:unknown){return v===null?null:measurement(v)}

export class CaseConflict extends Error {}

export function parseCases(data:unknown):Regression{
  const d=object(data);
  const examples=new Map<string,string>();
  const inputs=new Map<string,string>();
  return {
    incident:str(d.incident).trim(),counterexample:str(d.counterexample).trim(),confirmed:flag(d.confirmed),
    cases:rows(d.cases).map(value=>{
      const c=object(value);
      const id=str(c.id).trim();
      // Copying a training input under a new ID cannot create independent evidence.
      const given=str(c.given);
      if(inputs.has(given)&&inputs.get(given)!==id)
        throw new CaseConflict('Один и тот же вход указан под разными ID. Добавьте независимый пример.');
      inputs.set(given,id);
      const example=JSON.stringify([given,str(c.expected),str(c.prior),str(c.candidate)]);
      if(examples.has(id)&&examples.get(id)!==example)
        throw new CaseConflict('Одному ID соответствуют разные примеры. Проверьте вход и результаты.');
      examples.set(id,example);
      const expected=str(c.expected);
      return {
        id,training:flag(c.training),required:flag(c.required),
        before:str(c.prior)===expected,after:str(c.candidate)===expected,cost:cost(c.cost)
      };
    })
  };
}

function variant(value:unknown){
  const v=object(value);
  return {
    route:str(v.route).trim(),step:str(v.step).trim(),contract:str(v.contract),
    passed:flag(v.passed),run:measurement(v.run),queue:measurement(v.queue),
    transfer:measurement(v.transfer),cost:cost(v.cost)
  };
}
export function parseSamples(data:unknown):Shadow{
  const d=object(data);
  if(d.kind!=='route'&&d.kind!=='operation'||d.metric!=='cost'&&d.metric!=='time')throw Error();
  return {
    kind:d.kind,metric:d.metric,risk:str(d.risk),window:str(d.window),rollback:str(d.rollback),
    controls:rows(d.controls).map(id=>str(id).trim()),
    samples:rows(d.samples).map(value=>{
      const s=object(value);
      return {
        id:str(s.id).trim(),required:flag(s.required),allowed:flag(s.allowed),
        before:variant(s.before),after:variant(s.after)
      };
    })
  };
}

export function sampleCases(){
  return {
    incident:'incident-1',counterexample:'case-1',confirmed:true,
    cases:[
      {id:'case-1',training:true,required:true,given:'2 + 3',expected:'5',prior:'4',candidate:'5',cost:null},
      {id:'case-2',training:false,required:true,given:'3 + 4',expected:'7',prior:'6',candidate:'7',cost:2},
      {id:'case-3',training:false,required:true,given:'1 + 1',expected:'2',prior:'2',candidate:'2',cost:1}
    ]
  };
}

export function sampleComparison(kind:'route'|'operation'){
  const before={route:'local',step:'model',contract:'sum-v1',passed:true,run:9,queue:3,transfer:0,cost:4};
  const after={...before,run:2,cost:2,...(kind==='route'?{route:'worker',transfer:2}:{step:'sum'})};
  return {
    kind,metric:'time',risk:'Только открытые данные',window:'7 дней',rollback:'local / model',
    controls:['case-2'],samples:[{id:'case-2',required:true,allowed:true,before,after}]
  };
}

export function sampleAlternatives(){
  return {
    rollback:'report-v1',
    cases:[true,false].map((inScope,i)=>({
      id:'week-'+i,training:false,inScope,expected:'120',baseline:'120',
      agent:{used:inScope,result:'120'},skill:{used:inScope,result:'120'},
      operation:{used:inScope,result:'119'}
    }))
  };
}

// A single control set prevents a candidate from quietly dropping hard cases.
export function compareAlternatives(value:unknown){
  const legacy=Array.isArray(value);
  const input=legacy?{cases:value,rollback:null}:object(value);
  const cases=rows(input.cases).map(object);
  const rollback=legacy?null:str(input.rollback);
  const kinds=legacy?['agent']:['agent','skill','operation'].filter(k=>cases.some(c=>k in c));
  if(!kinds.length)throw Error();
  const results=kinds.map(kind=>{
    const trials:Trial[]=cases.map(c=>{
      const v=legacy?{used:c.usedCandidate,result:c.candidate}:object(c[kind]);
      if(typeof v.result!=='string')throw Error();
      const usedCandidate=flag(v.used);
      return {
        id:str(c.id).trim(),training:flag(c.training),inScope:flag(c.inScope),
        expected:str(c.expected),baseline:str(c.baseline),candidate:v.result,usedCandidate
      };
    });
    return {kind,...assess(trials)};
  });
  return {rollback,results};
}
