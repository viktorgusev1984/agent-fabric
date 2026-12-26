// Explicit opt-in. Only the public ticket exercise may be sent to a native client.
import test from 'node:test';
import assert from 'node:assert/strict';
import {spawn,spawnSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdtempSync,readFileSync,rmSync,writeFileSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

const bin='./target/debug/fabric';
const sample='examples/agents/tickets-session.json';
const suite='examples/agents/tickets-checks.json';

test('owner journey from a native conversation through handoff, provenance and shadow review',async t=>{
  const client=process.env.FABRIC_GENERATION_CLIENT;
  assert.ok(client && client!=='http' && process.env.FABRIC_CLIENTS_FILE);
  const home=mkdtempSync(join(tmpdir(),'fabric-lifecycle-'));
  t.after(()=>rmSync(home,{recursive:true,force:true}));
  const file=(name:string,value:unknown)=>{
    const path=join(home,name+'.json');
    writeFileSync(path,JSON.stringify(value));
    return path;
  };
  const args=['--home',home];
  const command=(status:number,...opts:string[])=>{
    const r=spawnSync(bin,[...args,...opts],{encoding:'utf8',timeout:400000,stdio:'pipe'});
    assert.equal(r.status,status,'unexpected status at '+opts[0]);
    if(status===1) return r.stderr;
    return JSON.parse(r.stdout);
  };
  const cli=(...opts:string[])=>command(0,...opts);
  const journal=process.env.FABRIC_TICKET_JOURNAL;
  let input=sample;
  if(journal){
    input=join(home,'exercise.jsonl');
    writeFileSync(input,readFileSync(journal),{mode:0o600});
  }
  const generate=['generate','urgent',input,'--client',client];
  const preview=cli(...generate);
  assert.equal(preview.provider.client,client);
  assert.equal(preview.source.include_replies,false);
  const {messages}=JSON.parse(readFileSync(sample,'utf8'));
  const instructions=[0,2].map(i=>messages[i].message.parts[0].text);
  const expected=(journal?[instructions.join(' ')]:instructions)
    .map((owner,i)=>({owner,tools:[],turn:i+1}));
  // Do not dump unexpected journal contents in an assertion failure.
  const selected=JSON.parse(preview.messages[1].content);
  assert.ok(selected.length===expected.length && expected.every((row,i)=>
    selected[i].owner===row.owner && selected[i].turn===row.turn &&
    selected[i].tools.length===0 && Object.keys(selected[i]).length===3),'Unexpected exercise');
  if(journal) assert.equal(preview.source.format,'journal');
  const draft=cli(...generate,'--send');
  assert.equal(draft.runtime,null);
  assert.equal(draft.source.fingerprint,preview.source.fingerprint);
  const bad=JSON.parse(readFileSync(suite,'utf8'));
  bad.cases[0].expected.total++;
  const failed=command(2,'verify',draft.id,file('mismatch',bad));
  assert.equal(failed.passed,false);
  assert.ok(!failed.approval);
  command(1,'publish',draft.id,'--approve','0'.repeat(64));
  assert.equal(cli('agents',draft.id).active,false);
  const proof=cli('verify',draft.id,suite);
  cli('publish',draft.id,'--approve',proof.approval);
  t.diagnostic('generated, rejected a mismatch and released after independent checks');

  const scope='demo',period='2026-W51';
  const binding={agent:'urgent',version:draft.id,scope};
  const spec=(n:number)=>({...binding,objective:'Count urgent tickets by team',period,
    mode:'ask',review_choice:true,max_age_seconds:900,targets:['archive'],allowed:['a','b'],
    budget:{steps:32,attempts:4,seconds:300,model_calls:0},
    sources:['a','b'].map(id=>({id,note:'synthetic '+id,priority:1,
      snapshot:{scope,period,complete:true,captured_at:new Date().toISOString(),
        data:{tickets:Array.from({length:n},()=>({priority:'high',team:'A'}))}}})),
    check:{expected:{by_team:{A:n},total:n}}});
  const task=spec(3);
  task.sources.pop();
  task.allowed.pop();
  const handoff={device:'desk',step:'by_team'};
  file('goal-devices',{desk:{...binding,step:handoff.step,transfer:true}});
  const waiting=command(2,'goal',file('handoff',{...task,handoff,
    check:{expected:{by_team:{B:3},total:3}}}));
  assert.equal(waiting.status,'waiting_device');
  assert.ok(waiting.checkpoint['step:total']);
  assert.ok(!waiting.checkpoint['step:'+draft.plan.output]);
  const ticket=cli('lease-step',waiting.id,'desk');
  const answer=cli('work-step',file('ticket',ticket),'desk');
  assert.deepEqual(answer.result,{A:3});
  const deny=file('goal-deny',['device:desk']);
  command(1,'return-step',file('answer',answer));
  rmSync(deny);
  const corrected=file('correction',{...answer,result:{B:3}});
  command(1,'return-step',corrected);
  cli('return-step',corrected,'--corrected');
  const done=cli('recover-goal',waiting.id);
  assert.equal(done.status,'succeeded');
  const map=cli('factory-map',done.output_hash);
  assert.ok(map.runs.find((r:any)=>r.id===done.id).path.some((e:any)=>e.action==='return_step'&&e.corrected));
  const version=map.versions.find((v:any)=>v.version===draft.id);
  const step=version.steps.find((s:any)=>s.id===handoff.step);
  assert.ok(step.evidence.length && step.evidence.every((n:number)=>version.turns.includes(n)));
  assert.equal(version.tests[1].failures,1);
  assert.ok(version.tests.every((v:any)=>v.usage.active_us>0));
  t.diagnostic('corrected step, independent checkpoint, revocation and artifact origin verified');

  // Owner approvals here are explicit test inputs, never delegated to the model.
  let last;
  for(const n of [4,5,6,7]){
    const path=file('choice',spec(n));
    const w=command(2,'goal',path);
    last=cli('goal',path,'--resume',w.id,'--token',w.pending.token,'--choice','b');
  }
  const report=cli('shadow-rule',last.id,'--propose');
  assert.equal(report.holdout,2);
  assert.equal(report.potential_questions_saved,2);
  assert.deepEqual(report.errors,[]);
  cli('review-goal',last.id,report.proposal.id,'approve');
  const apply=(n:number)=>cli('goal',file('reuse',{...spec(n),review_choice:false}));
  assert.equal(apply(8).trace.find((e:any)=>e.by==='policy').choice,'b');
  file('goal-deny',['source:b']);
  assert.equal(apply(9).selected,'a');
  t.diagnostic('approved shadow proposal reused, source veto respected');

  const server=spawn(bin,[...args,'serve','--port','0']);
  try{
    const ready=new Promise<string>(resolve=>{
      let line='';
      server.stderr.on('data',chunk=>{
        line+=chunk.toString();
        if(line.includes('\n')) resolve(line.split('\n')[0].trim());
      });
    });
    const url=await Promise.race([ready,once(server,'exit').then(()=>assert.fail('Server exited'))]);
    assert.match(url,/^http:\/\/127\.0\.0\.1:\d+\/$/);
    const prompt=JSON.stringify({step,question:'Предложите одну проверку группировки.'});
    const response=await fetch(url+'api/agents/discuss',{method:'POST',
      headers:{'content-type':'application/json',origin:new URL(url).origin},
      body:JSON.stringify({profile:preview.provider,prompt,send:true})});
    assert.equal(response.status,200);
    assert.ok((await response.json()).reply.trim().length);
    assert.deepEqual(cli('factory-map',done.output_hash).versions,map.versions);
  }finally{
    if(server.exitCode===null && server.signalCode===null){
      const stopped=once(server,'exit');
      server.kill();
      await stopped;
    }
  }
  const question=file('question',{sessionId:'demo',messages:[{type:'user',message:{role:'user',
    content:'Фильтруй массив tickets по priority. Не определено, включать только high или также medium. До уточнения не выбирай правило, задай мне вопрос.'}}]});
  const error=command(1,'generate','unclear',question,'--client',client,'--send');
  assert.ok(error.includes('Вопрос модели'));
  assert.ok(!cli('agents').some((a:any)=>a.name==='unclear'));
  t.diagnostic('read-only dialogue and clarification verified');
});
