// Run explicitly. Only synthetic decisions and the two instructions reach the model.
import test from 'node:test';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

test('a pinned native client compares two instructions without changing the deployed plan',t=>{
  const client=process.env.FABRIC_GENERATION_CLIENT;
  assert.ok(client && client!=='http' && process.env.FABRIC_CLIENTS_FILE);
  const home=mkdtempSync(join(tmpdir(),'fabric-evolution-'));
  t.after(()=>rmSync(home,{force:true,recursive:true}));
  const cli=(...args:string[])=>JSON.parse(execFileSync('./target/debug/fabric',['--home',home,...args],
    {encoding:'utf8',timeout:600000,stdio:'pipe'}));
  const file=(name:string,data:unknown)=>{
    const path=join(home,name+'.json');
    writeFileSync(path,JSON.stringify(data));
    return path;
  };
  const draft=(instruction:string)=>cli('generate','decision','examples/agents/meeting-session.json',
    '--client',client,'--response',file('plan',{
      name:'Решение',purpose:'Определить, утверждён ли выпуск на встрече.',
      inputs:[{name:'notes',type:'text',description:'Итоги встречи'}],
      steps:[{id:'decision',op:'llm',sources:['notes'],returns:'object',evidence:[1],instruction}],
      output:'decision',example:{notes:'Выпуск одобрен.'}
    }));
  const rule='Верни только JSON {"approved":true}, если выпуск явно одобрен, иначе {"approved":false}.';
  const base=draft(rule);
  const suite=file('cases',{cases:[
    {inputs:{notes:'Команда утвердила выпуск.'},expected:{approved:true}},
    {inputs:{notes:'Выпуск отложили.'},expected:{approved:false}}
  ]});
  const proof=cli('verify',base.id,suite,'--send');
  cli('publish',base.id,'--approve',proof.approval);
  const next=draft(rule+' Перенос решения и предложение считать отказом.');
  const report=cli('experiment',next.id,suite,'--client',client,'--mode','agent','--send','--model-calls','4');
  assert.equal(report.eligible,true);
  assert.equal(report.control.model_calls,2);
  assert.equal(report.candidate.model_calls,2);
  assert.equal(cli('agents',next.id).active,false);
  const path=join(home,'project');
  const extension=cli('extension',report.id,'--out',path);
  assert.equal(extension.id,base.id);
  const skill=Object.keys(extension.files).find(x=>x.endsWith('/SKILL.md'))!;
  assert.ok(readFileSync(join(path,skill),'utf8').includes(base.id));
  t.diagnostic('control errors '+report.control.errors.length+', candidate errors '+report.candidate.errors.length);
});
