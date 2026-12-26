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
  const fresh=cli('verify',next.id,suite,'--send');
  assert.equal(fresh.usage.model_calls,2);
  assert.ok(fresh.usage.active_us>0);
  assert.deepEqual(cli('factory-map').versions.find((v:any)=>v.version===next.id).tests[0].usage,fresh.usage);
  t.diagnostic('candidate check tokens '+(fresh.usage.tokens ?? 'unreported'));
  const release=cli('publish',next.id,'--approve',fresh.approval);
  assert.equal(cli('agents',next.id).active,true);
  const old=cli('verify',base.id,suite,'--send');
  const rollback=cli('rollback',base.id,'--base',String(release.revision),'--approve',old.approval);
  assert.equal(rollback.revision,release.revision+1);
  assert.equal(cli('agents',base.id).active,true);
  assert.equal(cli('agents',next.id).active,false);
  assert.throws(()=>cli('invoke','decision',file('stale',{notes:'Выпуск одобрен.'}),
    '--expected',next.id,'--send'));
  const restored=cli('extension',report.id,'--out',join(home,'restored'));
  assert.equal(restored.id,base.id);
  assert.deepEqual(restored.files,extension.files);
  const recipient=process.env.FABRIC_RECEIVING_CLIENT;
  if(recipient){
    assert.notEqual(recipient,client);
    const peer=join(home,'recipient');
    const remote=(...args:string[])=>JSON.parse(execFileSync('./target/debug/fabric',['--home',peer,...args],
      {encoding:'utf8',timeout:400000,stdio:'pipe'}));
    const packet=cli('share-plan',base.id,'--to',remote('factory-id').id);
    const imported=remote('receive-plan',file('package',packet),file('sample',{notes:'Сегодня обсуждали выпуск.'}),
      '--sha256',packet.sha256,'--client',recipient);
    const check=remote('verify',imported.id,suite,'--send');
    remote('publish',imported.id,'--approve',check.approval);
    const result=remote('invoke','decision',file('fresh',{notes:'Решение принято единогласно. Выпуск одобрен.'}),
      '--expected',imported.id,'--send');
    assert.deepEqual(result.result,{approved:true});
    assert.equal(remote('agents',imported.id).runtime.client,recipient);
    assert.equal(cli('factory-map').transfers[0].plan,base.id);
    remote('export',imported.id,'--client',recipient,'--out',join(home,'other-project'));
    t.diagnostic('second client independently verified, published and executed the imported package');
  }
  t.diagnostic('control errors '+report.control.errors.length+', candidate errors '+report.candidate.errors.length);
});
