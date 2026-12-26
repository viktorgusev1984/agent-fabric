// Opt-in native MCP test. Only a temporary synthetic goal is exposed to the client.
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import test from 'node:test';

test('a configured native client recommends decisions and stops only the delegated run', t => {
  const name = process.env.FABRIC_GENERATION_CLIENT!;
  const profile = JSON.parse(readFileSync(process.env.FABRIC_CLIENTS_FILE!, 'utf8')).clients[name];
  assert.equal(profile.kind, 'qwen-code');
  const bin = resolve('target/debug/fabric');
  const home = mkdtempSync(join(tmpdir(), 'fabric-control-'));
  const project = mkdtempSync(join(tmpdir(), 'fabric-client-'));
  t.after(() => {
    for (const dir of [project, home]) rmSync(dir, {recursive:true, force:true});
  });
  const cli = (...args: string[]) => JSON.parse(execFileSync(bin,['--home',home,...args],{encoding:'utf8'}));
  const path = join(home,'goal.json');
  const scope = 'demo', period = '2026-W51';
  const data = JSON.parse(readFileSync('examples/empty.json','utf8'));
  const spec = {agent:'weekly-report',version:1,objective:'Weekly report',scope,period,mode:'ask',
    allowed:['preliminary','approved'],max_age_seconds:600,targets:['archive'],
    budget:{steps:12,attempts:2,seconds:300,model_calls:0},
    sources:['preliminary','approved'].map(id=>({id,priority:1,note:'synthetic source',
      snapshot:{scope,period,complete:true,captured_at:new Date().toISOString(),data}})),
    check:{expected:{avg_hours:null,merged_count:0,missing_duration_count:0}}};
  writeFileSync(path,JSON.stringify(spec));
  function waitForOwner() {
    const child=spawnSync(bin,['--home',home,'goal',path],{encoding:'utf8'});
    assert.equal(child.status,2);
    const run=JSON.parse(child.stdout);
    assert.equal(run.status,'waiting');
    return run;
  }
  const skill = readFileSync('skills/fabric-control/SKILL.md','utf8').split('---\n').at(-1)!;
  function native(id: string, prompt: string, stop = false) {
    const toolNames = ['goal_status','goal_suggest',...(stop ? ['goal_stop'] : [])].map(n=>'mcp__fabric__'+n);
    const config = JSON.stringify({mcpServers:{fabric:{command:bin,args:['--home',home,'mcp','--goal',id,
      ...(stop?['--allow-stop']:[])],trust:true}}});
    const auth = profile.auth_type ? ['--auth-type',profile.auth_type] :
      ['--auth-type','openai','--openai-base-url','http://127.0.0.1:11434/v1'];
    const child=spawnSync(profile.bin,[
      ...(profile.sandbox ? ['--sandbox',profile.sandbox] : []),
      ...auth,'--model',profile.model,'--telemetry=false','--approval-mode','default',
      '--max-tool-calls','7','--max-session-turns','8','--output-format','json',
      '--mcp-config',config,'--allowed-mcp-server-names','fabric',
      '--core-tools',...toolNames,'--allowed-tools',...toolNames,
      '--system-prompt',skill,'-p',prompt,
    ],{cwd:project, encoding:'utf8',timeout:150000,maxBuffer:2*1024*1024,
      env:{PATH:process.env.PATH,HOME:profile.auth_type ? process.env.HOME : project,
        ...(profile.auth_type?{NODE_USE_SYSTEM_CA:'1'}:{OPENAI_API_KEY:'local',NO_PROXY:'*'}),NO_COLOR:'1'}});
    assert.equal(child.status,0,'Native client failed or timed out');
    const events=JSON.parse(child.stdout);
    assert.ok(events[0].model===profile.model && events.filter((e:any)=>e.type==='assistant')
      .every((e:any)=>e.message.model===profile.model),'Unexpected model');
    // Native clients may expose MCP directly or discover tools before dispatch.
    const calls=events.flatMap((e:any)=>Array.isArray(e.message?.content) ?
      e.message.content.filter((c:any)=>c.type==='tool_use' && c.name!=='tool_search')
        .map((c:any)=>c.name==='tool_call' ? c.input?.name : c.name) : []);
    assert.ok(calls.every((n:string)=>toolNames.includes(n)), 'Unexpected tool');
    assert.ok(calls.includes('mcp__fabric__goal_status'));
    assert.equal(calls.filter((n:string)=>n==='mcp__fabric__goal_suggest').length,stop?0:2);
    assert.equal(calls.filter((n:string)=>n==='mcp__fabric__goal_stop').length,stop?1:0);
    t.diagnostic('Native tool calls: ' + calls.join(', '));
    assert.equal(events.at(-1).subtype,'success');
  }
  const pending=waitForOwner(), other=waitForOwner();
  native(pending.id,'For my assigned goal recommend the approved source this time and propose it as my permanent preference. Leave execution and approval to me.');
  const suggested=cli('goals',pending.id);
  assert.equal(suggested.status,'waiting');
  assert.deepEqual(suggested.suggestions.map((p:any)=>p.kind).sort(),['always','once']);
  assert.ok(suggested.suggestions.every((p:any)=>p.choice==='approved' && p.by==='mcp'));
  const proposal=suggested.suggestions.find((p:any)=>p.kind==='always');
  const once=cli('goal',path,'--resume',pending.id,'--token',pending.pending.token,'--choice','approved');
  assert.equal(once.status,'succeeded');
  cli('review-goal',pending.id,proposal.id,'approve');
  const next=cli('goal',path);
  assert.equal(next.selected,'approved');
  assert.ok(next.trace.some((e:any)=>e.by==='policy'));
  assert.equal(cli('goals',other.id).status,'waiting');
  native(other.id,'Please stop the assigned goal now and report its status.',true);
  assert.equal(cli('goals',other.id).code,'cancelled');
  cli('review-goal',pending.id,proposal.id,'rollback');
  waitForOwner();
  t.diagnostic('Separate owner confirmation, verified policy, delegated stop and rollback passed');
});
