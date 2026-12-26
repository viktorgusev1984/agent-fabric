import test, { type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';

const bin = './target/debug/fabric';
const sha = (data: string | Buffer) => createHash('sha256').update(data).digest('hex');
const example = (name: string) => JSON.parse(readFileSync('examples/' + name + '.json', 'utf8'));
const env = { ...process.env, FABRIC_LLM_MODEL: '', FABRIC_LLM_BASE_URL: '', FABRIC_LLM_API_KEY: '', GITLAB_TOKEN: '' };
delete env.FABRIC_CLIENTS_FILE;
const scope = 'dept', period = '2026-W51';
function source(id = 'first', priority = 1, data = example('empty')) {
  return { id, priority, note: 'copy ' + id, snapshot: { scope, period, complete: true, captured_at: new Date().toISOString(), data } };
}
function goal(...sources: any[]) {
  return { agent: 'weekly-report', version: 1, objective: 'Weekly report', scope, period, mode: 'auto',
    max_age_seconds: 300, sources, allowed: sources.map(s => s.id), targets: ['workspace', 'archive'],
    budget: { steps: 24, seconds: 60, attempts: 8, model_calls: 1 },
    check: { expected: { avg_hours: null, merged_count: 0, missing_duration_count: 0 } } };
}
function fixture(t: TestContext) {
  const home = mkdtempSync(join(tmpdir(), 'fabric-goals-'));
  t.after(() => rmSync(home, { force: true, recursive: true }));
  const file = join(home, 'goal.json');
  const args = ['--home', home];
  function cli(...opts: string[]) {
    return JSON.parse(execFileSync(bin, [...args, ...opts], { encoding: 'utf8', env }));
  }
  function run(spec: unknown, status = 0, ...opts: string[]) {
    writeFileSync(file, JSON.stringify(spec));
    const r = spawnSync(bin, [...args, 'goal', file, ...opts], { encoding: 'utf8', env });
    assert.equal(r.status, status, r.stderr + r.stdout);
    return status === 1 ? null : JSON.parse(r.stdout);
  }
  function reply(wait: any, id: string) {
    return ['--resume', wait.id, '--token', wait.pending.token, '--choice', id];
  }
  return { home, cli, run, reply, file, args };
}

test('bad primary pagination switches to an independently authorized, verified snapshot', t => {
  const { home, run, cli } = fixture(t);
  const primary = source('first', 1, example('gitlab'));
  primary.snapshot.data.pages[0].next = 99;
  const g = goal(primary, source('backup', 2, example('s3')));
  g.check = { expected: { avg_hours: 6, merged_count: 3, missing_duration_count: 1 } };
  const out = run(g);
  assert.deepEqual(out.tried, ['first', 'backup']);
  assert.deepEqual(out.result, g.check.expected);
  assert.deepEqual(out.spent, { attempts: 2, steps: 8, model_calls: 0 });
  for (const target of g.targets) {
    const receipt = out.receipts[target];
    assert.equal(sha(readFileSync(join(home, receipt.path))), receipt.hash);
    assert.equal(receipt.hash, out.output_hash);
  }
  const log = cli('goals', out.id);
  assert.equal(log.trace.filter((x: any) => x.action === 'decide').length, 2);
  assert.equal(log.result, undefined);
  assert.doesNotMatch(JSON.stringify(log), /jsonl|pages|project_id/);
  assert.equal(cli('goals')[0].code, 'verified');
});

test('rejects stale, foreign, incomplete and unavailable observations once, accepts an empty week', t => {
  const { run } = fixture(t);
  const sources = ['missing','foreign','old','wrong','partial','empty'].map((id, i) => source(id, i));
  delete sources[0].snapshot;
  sources[1].snapshot.scope = 'other';
  sources[2].snapshot.captured_at = '2020-01-01T00:00:00Z';
  sources[3].snapshot.period = '2026-W01';
  sources[4].snapshot.complete = false;
  const r = run(goal(...sources));
  assert.deepEqual(r.tried, sources.map(s => s.id));
  assert.deepEqual(r.trace.filter((e: any) => e.action === 'reject').map((e: any) => e.reason),
    ['unavailable', 'scope', 'freshness', 'period', 'incomplete']);
  assert.equal(r.result.merged_count, 0);
});

test('stops distinctly on limit, denial and failed verification without delivery', t => {
  const { run, home } = fixture(t);
  const g = goal(source());
  for (const budget of [{steps: 0}, {attempts: 0}, {seconds: 0}, {steps: 5}]) {
    const r = run({ ...g, budget: { ...g.budget, ...budget } }, 2);
    assert.equal(r.code, 'budget_exhausted');
    assert.deepEqual(r.receipts, {});
  }
  assert.equal(run({ ...g, allowed: [] }, 2).code, 'no_allowed_action');
  assert.equal(run({ ...g, targets: ['../escape'] }, 1), null);
  assert.equal(run({ ...g, version: 8 }, 1), null);
  assert.equal(run({ ...g, check: { fields: {} } }, 1), null);
  assert.equal(run({ ...g, sources: [source(),source()] }, 1), null);
  const bad = run({ ...g, check: { expected: {} } }, 2);
  assert.equal(bad.code, 'verification_failed');
  assert.equal(bad.result, undefined);
  assert.deepEqual(bad.receipts, {});
  for (const restriction of ['["source:first"]','["execute"]','["deliver:archive"]','{']) {
    writeFileSync(join(home, 'goal-deny.json'), restriction);
    const stopped = run(g, 2);
    assert.equal(stopped.code, 'no_allowed_action');
    assert.equal(stopped.spent.steps, 0);
  }
});

test('ask decisions bind input, target, step, send permission and token, with exactly one winner', async t => {
  const { run, reply, file, args, cli } = fixture(t);
  const g = goal(source(),source('second'));
  assert.equal(run(g, 2).code, 'no_allowed_action');
  assert.equal(run({ ...g, safe_choice: 'second' }).trace[1].by, 'safe');
  g.mode = 'ask';
  const w = run(g, 2);
  assert.equal(w.status, 'waiting');
  const opts = reply(w, 'second');
  run({ ...g, targets: [] }, 1, ...opts);
  run({ ...g, objective: 'changed' }, 1, ...opts);
  run(g, 1, ...opts, '--send');
  run(g, 1, ...reply(w, 'other'));
  run(g, 1, ...reply({ ...w, pending: { token: 'bad' } }, 'second'));
  const child = () => promisify(execFile)(bin, [...args, 'goal', file, ...opts], { env });
  const results = await Promise.allSettled([child(), child()]);
  assert.equal(results.filter(r => r.status === 'fulfilled').length, 1);
  const log = cli('goals', w.id);
  assert.equal(log.status, 'succeeded');
  assert.deepEqual(log.tried, ['second']);
  assert.equal(log.trace.find((v: any) => v.by === 'owner').choice, 'second');
  run(g, 1, ...opts);
});

test('revocation, refusal and timeout close a pending decision', async t => {
  const { run, reply, home, cli } = fixture(t);
  const g = { ...goal(source(),source('second')), mode: 'ask' };
  const no = run(g, 2);
  assert.equal(run(g, 2, ...reply(no,'!stop')).code, 'owner_declined');
  const w = run(g, 2);
  writeFileSync(join(home,'goal-deny.json'), '["source:first"]');
  assert.equal(run(g, 2, ...reply(w, 'first')).code, 'no_allowed_action');
  writeFileSync(join(home,'goal-deny.json'), '[]');
  g.budget.seconds = 1;
  const expired = run(g, 2);
  await delay(1050);
  assert.equal(cli('goals', expired.id).code, 'budget_exhausted');
  assert.equal(run(g, 2, ...reply(expired, 'second')).spent.steps, 0);
});

test('registered file is scoped and content-pinned, with no arbitrary paths in the goal', t => {
  const { run, home } = fixture(t);
  const path = join(home, 'snapshot.json');
  const content = JSON.stringify(source().snapshot);
  writeFileSync(path, content);
  const registered = { id: 'copy', registered: true, priority: 1, note: 'local' };
  const g = goal(registered);
  const registry = { copy: { agent: g.agent, version: g.version, scope, period,
    connector: { kind: 'file', path, sha256: sha(content) } } };
  assert.equal(run(g, 2).code, 'no_allowed_action');
  writeFileSync(join(home,'goal-sources.json'),JSON.stringify(registry));
  assert.equal(run(g).code, 'verified');
  assert.equal(run({ ...g, scope: 'different' }, 2).code, 'no_allowed_action');
  writeFileSync(path, content + ' ');
  assert.equal(run(g, 2).code, 'verification_failed');
  run(goal({ ...registered, path }), 1);
  run(goal({ ...registered, snapshot: source().snapshot }), 1);
});

test('model sees only the authorized tier and cannot invent observations, tools or evidence', async t => {
  const { args, file, home } = fixture(t);
  const seen: any[] = [];
  const valid = { choice: 'second', observation: 2, evidence: 'copy second' };
  let output: unknown = valid;
  const responses: unknown[] = [];
  const server = createServer(async (req, res) => {
    let raw = '';
    for await (const chunk of req) raw += chunk;
    seen.push(JSON.parse(raw));
    if(responses[0]==='unavailable'){
      responses.shift();
      res.writeHead(503).end('private upstream details');
      return;
    }
    res.end(JSON.stringify({ usage:{total_tokens:87,cost_micros:13}, choices: [{ finish_reason: 'stop', message: { content: JSON.stringify(responses.shift() ?? output) } }] }));
  }).listen(0,'127.0.0.1');
  t.after(() => server.close());
  await once(server, 'listening');
  const settings = { ...env, FABRIC_LLM_MODEL: 'local',
    FABRIC_LLM_BASE_URL: 'http://127.0.0.1:' + server.address().port + '/v1' };
  const hidden = source('private');
  hidden.note = 'hidden marker';
  const g = { ...goal(source(),source('second'),hidden), client: 'http', allowed: ['first','second'] };
  async function send(spec: unknown, code: number) {
    writeFileSync(file, JSON.stringify(spec));
    try {
      const r = await promisify(execFile)(bin, [...args, 'goal', file, '--send'], { env: settings });
      assert.equal(code, 0);
      return JSON.parse(r.stdout);
    } catch (e: any) {
      assert.equal(e.code, code);
      return JSON.parse(e.stdout);
    }
  }
  for (const limit of [{model_calls: 0}, {tokens: 2000}, {cost_micros: 1}]) {
    const stopped = await send({ ...g, budget: { ...g.budget, ...limit } }, 2);
    assert.equal(stopped.code, 'budget_exhausted');
    assert.equal(stopped.spent.model_calls, 0);
  }
  const deny = join(home, 'goal-deny.json');
  writeFileSync(deny, '["model"]');
  assert.equal((await send(g, 2)).code, 'no_allowed_action');
  assert.equal(seen.length, 0);
  writeFileSync(deny, '[]');
  assert.deepEqual((await send(g, 0)).tried, ['second']);
  assert.doesNotMatch(JSON.stringify(seen), /hidden marker|pages|avg_hours|bot_ids|captured_at/);
  assert.equal(JSON.parse(seen[0].messages[1].content).goal.options.length, 2);
  for (output of [{ ...valid, choice: 'private' }, { ...valid, observation: 1 },
    { ...valid, evidence: 'made up' }, { ...valid, command: 'unauthorized' }, 'malformed']) {
    const stopped = await send(g, 2);
    assert.equal(stopped.code, 'verification_failed');
    assert.equal(stopped.spent.model_calls, 1);
    assert.deepEqual(stopped.tried, []);
  }
  const retry = { ...g, retry_choice: true, budget: { ...g.budget, model_calls: 2 } };
  responses.push('malformed', valid);
  const recovered = await send(retry, 0);
  assert.equal(recovered.spent.model_calls, 2);
  assert.equal(recovered.usage.tokens,174);
  assert.equal(recovered.usage.cost_micros,26);
  assert.deepEqual(recovered.tried, ['second']);
  assert.equal(recovered.trace.filter((e: any) => e.action === 'retry_choice').length, 1);
  assert.equal(recovered.trace.find((e:any)=>e.action==='retry_choice').reason_code,'invalid_object');
  assert.match(seen.at(-1).messages[0].content,/previous response/);
  assert.doesNotMatch(JSON.stringify(seen.at(-1)),/malformed/);
  responses.push('unavailable',valid);
  const resumed=await send(retry,0);
  assert.equal(resumed.trace.find((e:any)=>e.action==='retry_choice').reason_code,'client_failure');
  assert.equal(resumed.usage.tokens,null);
  assert.doesNotMatch(JSON.stringify([resumed,seen.at(-1)]),/private upstream details|previous response/);
  responses.push({ ...valid, choice: 'private' });
  assert.equal((await send(retry,2)).spent.model_calls,1);
  responses.push('invalid', 'invalid');
  const failed = await send(retry,2);
  assert.equal(failed.spent.model_calls,2);
  assert.equal(failed.trace.at(-1).reason_code,'invalid_object');
  assert.deepEqual(failed.tried,[]);
  responses.push('invalid');
  assert.equal((await send({ ...g, retry_choice: true },2)).code,'budget_exhausted');
  output = { choice: null, observation: null, evidence: null };
  assert.equal((await send({ ...g, mode: 'ask' }, 2)).status, 'waiting');
  assert.equal((await send({ ...g, safe_choice: 'first' }, 0)).trace.find((v: any) => v.by).by, 'safe');
});

test('published agents share the step budget, input checks and limited MCP status', t => {
  const { run, cli, args } = fixture(t);
  const name = 'urgent';
  const sample = (part: string) => 'examples/agents/tickets-' + part + '.json';
  const { id } = cli('generate', name, sample('session'), '--response', sample('plan'));
  const { approval } = cli('verify', id, sample('checks'));
  cli('publish', id, '--approve', approval);
  const g = { ...goal(source(), source('valid', 2, example('agents/tickets-input'))),
    agent: name, version: id, check: { fields: { total: 'number', by_team: 'object' } } };
  const r = run(g);
  assert.equal(r.result.total, 3);
  assert.equal(r.spent.steps, 9);
  const q = { jsonrpc: '2.0', id: 1, method: 'tools/call',
    params: { name: 'goal_status', arguments: { run_id: r.id } } };
  const status = JSON.parse(execFileSync(bin,[...args,'mcp'], {
    env, encoding:'utf8', input:JSON.stringify(q)+'\n',
  })).result.structuredContent;
  assert.equal(status.code,'verified');
  assert.doesNotMatch(JSON.stringify(status), /token|trace|North|pending/);
  const stop = run({ ...g, budget: { ...g.budget, steps: 4 } }, 2);
  assert.equal(stop.code, 'budget_exhausted');
  assert.equal(stop.spent.steps, 4);
  assert.equal(stop.trace.at(-1).action, 'group_count');
  assert.deepEqual(stop.receipts, {});
});

test('a pinned report_status supplies metrics to a second agent, mismatched receipt is rejected', t => {
  const { run, cli, home } = fixture(t);
  const weekly = cli('run', 'examples/s3.json');
  assert.equal(weekly.status, 'done');
  const plan = {
    name: 'Report counter', purpose: 'Read the number of merged items from confirmed metrics',
    inputs: [{name: 'metrics', type: 'object', description: 'Report metrics'}],
    steps: [{id: 'total', op: 'pick', sources: ['metrics'], field: 'merged_count', evidence: [1]}],
    output: 'total', example: { metrics: { merged_count: 7 } },
  };
  const path = join(home, 'plan.json');
  writeFileSync(path,JSON.stringify(plan));
  const { id } = cli('generate','counter','examples/agents/tickets-session.json','--response',path);
  const suite = join(home,'checks.json');
  writeFileSync(suite,JSON.stringify({cases: [{inputs:{metrics:{merged_count:2}},expected:2}]}));
  const { approval } = cli('verify',id,suite);
  cli('publish',id,'--approve',approval);
  const spec = { ...goal({id: 'metrics', priority: 1, note: 'confirmed', registered: true}),
    agent: 'counter', version: id, check: { expected: 3 } };
  const register = (output_hash: string) => writeFileSync(join(home,'goal-sources.json'),JSON.stringify({
    metrics: { agent: spec.agent, version: id, scope, period,
      connector: { kind: 'report_status', run_id: weekly.id, output_hash } },
  }));
  register(weekly.output_hash);
  assert.equal(run(spec).result,3);
  register('different');
  assert.equal(run(spec,2).code,'verification_failed');
});

test('a removed restriction never expands a waiting run and a second prompt needs a fresh token', t => {
  const { run, home, reply } = fixture(t);
  const deny = join(home,'goal-deny.json');
  writeFileSync(deny, '["source:hidden"]');
  const g = goal(source('hidden',0),source(),source('second'),source('third'));
  g.mode = 'ask';
  g.sources[1].snapshot.complete = false;
  const first = run(g,2);
  assert.equal(first.pending.options.length,3);
  writeFileSync(deny, '[]');
  const second = run(g,2,...reply(first,'first'));
  assert.equal(second.pending.options.length,2);
  assert.notEqual(first.pending.token,second.pending.token);
  assert.equal(second.spent.attempts,1);
  run(g,1,...reply(first,'second'));
  const r = run(g,0,...reply(second,'second'));
  assert.deepEqual(r.tried,['first','second']);
  assert.equal(r.spent.attempts,2);
});

test('concurrent event admission, changed request and redelivery after activation', async t => {
  const { args, cli, file, home, run } = fixture(t);
  const g = goal(source());
  writeFileSync(file, JSON.stringify(g));
  const jobs = await Promise.all(Array.from({ length: 5 }, () =>
    promisify(execFile)(bin, [...args, 'goal', file, '--key', 'shift-1', '--queue'], {env})));
  const ids = jobs.map(r => JSON.parse(r.stdout).id);
  assert.equal(new Set(ids).size, 1);
  assert.equal(cli('goals').length, 1);
  const id = ids[0];
  const queued = cli('goals', id);
  assert.equal(queued.status, 'queued');
  assert.equal(queued.spent.steps, 0);
  run({ ...g, targets: ['archive'] }, 1, '--key', 'shift-1');
  run(g, 1, '--send', '--key', 'shift-1');
  for (const invalid of [' ', 'a,b', 'a b', 'я', 'q'.repeat(257)]) run(g, 1, '--key', invalid);
  run({ ...g, sources: [source('first', 1, example('s3'))] }, 1, '--key', 'shift-1');
  rmSync(file);
  execFileSync(bin, [...args, 'drain'], {env});
  const done = cli('goals', id);
  assert.equal(done.code, 'verified');
  assert.equal(done.deadline, queued.deadline);
  const path = join(home, done.receipts.workspace.path);
  const ino = statSync(path).ino;
  assert.deepEqual(run(g, 0, '--key', 'shift-1'), done);
  assert.deepEqual(cli('recover-goal', id), done);
  assert.equal(statSync(path).ino, ino);
  assert.equal(cli('goals').length, 1);
  assert.doesNotMatch(JSON.stringify(done), /shift-1|captured_at|bot_ids/);
});

test('one receipt survives a conflicting destination and retry uses the original bytes', t => {
  const { cli, run, args, home } = fixture(t);
  const g = goal(source());
  const queued = run(g, 0, '--queue', '--key', 'stable');
  const dir = join(home, 'goals', queued.id, 'archive');
  mkdirSync(dir, {recursive: true});
  const other = join(dir, 'report.xlsx');
  writeFileSync(other, 'foreign');
  execFileSync(bin, [...args, 'drain'], {env});
  const failed = cli('goals', queued.id);
  assert.equal(failed.code, 'delivery_unconfirmed');
  const first = join(home, failed.receipts.workspace.path);
  const ino = statSync(first).ino;
  assert.equal(readFileSync(other, 'utf8'), 'foreign');
  assert.equal(spawnSync(bin,[...args,'recover-goal',queued.id],{env}).status,2);
  assert.equal(readFileSync(other, 'utf8'), 'foreign');
  rmSync(other);
  const recovered = cli('recover-goal', queued.id);
  assert.equal(recovered.spent.steps, failed.spent.steps + 2);
  assert.equal(recovered.output_hash, failed.output_hash);
  assert.equal(recovered.input_hash, failed.input_hash);
  assert.equal(recovered.status, 'succeeded');
  assert.equal(statSync(first).ino, ino);
  assert.equal(sha(readFileSync(other)), failed.output_hash);
  assert.equal(run(g, 0, '--key', 'stable').id, queued.id);
});

test('queue never widens rights and recovery cannot reset the original deadline or budget', t => {
  const { cli, run, args, home } = fixture(t);
  const g = goal(source());
  const deny = join(home,'goal-deny.json');
  writeFileSync(deny, '["execute"]');
  const denied = run(g, 0, '--queue');
  rmSync(deny);
  const expired = run({...g, budget: {...g.budget, seconds: 0}}, 0, '--queue');
  const limited = run({...g, budget: {...g.budget, steps: 6}}, 0, '--queue');
  const dir = join(home, 'goals', limited.id);
  mkdirSync(dir, {recursive:true});
  writeFileSync(join(dir,'archive'),'blocked');
  execFileSync(bin, [...args,'drain'], {env});
  assert.equal(cli('goals', denied.id).code, 'no_allowed_action');
  assert.equal(cli('goals', expired.id).code, 'budget_exhausted');
  assert.equal(cli('goals', limited.id).status, 'partial');
  rmSync(join(dir,'archive'));
  assert.equal(spawnSync(bin,[...args,'recover-goal',limited.id],{env}).status,2);
  const halted = cli('goals',limited.id);
  assert.equal(halted.code, 'budget_exhausted');
  assert.equal(halted.spent.steps, 6);
  assert.equal(existsSync(join(dir,'archive')),false);
});

test('a worker skips a live owner, then stops an interrupted model call without resending', async t => {
  const { args, file, cli, home } = fixture(t);
  let calls = 0;
  let received: () => void;
  const ready = new Promise<void>(resolve => { received = resolve; });
  const server = createServer((_req, _res) => { calls++; received(); }).listen(0, '127.0.0.1');
  t.after(() => { server.closeAllConnections(); server.close(); });
  await once(server, 'listening');
  const settings = { ...env, FABRIC_LLM_MODEL: 'local',
    FABRIC_LLM_BASE_URL: 'http://127.0.0.1:' + server.address().port + '/v1' };
  const g = { ...goal(source(),source('copy')), client: 'http' };
  writeFileSync(file, JSON.stringify(g));
  const child = spawn(bin,[...args,'goal',file,'--key','inflight','--send'],{env:settings});
  t.after(() => { if (child.exitCode === null && !child.signalCode) child.kill(); });
  const exit = once(child, 'exit');
  await Promise.race([ready, exit.then(()=>assert.fail('expected a model call'))]);
  const id = cli('goals')[0].id;
  const drain = () => execFileSync(bin,[...args,'drain'],{env:settings,timeout:5000});
  drain();
  assert.equal(cli('goals',id).status,'running');
  assert.equal(spawnSync(bin,[...args,'recover-goal',id,'--send'],{env:settings,timeout:5000}).status,1);
  child.kill('SIGKILL');
  await exit;
  drain();
  const stopped = cli('goals',id);
  assert.equal(stopped.code,'outcome_unknown');
  assert.equal(stopped.spent.model_calls,1);
  assert.deepEqual(stopped.tried,[]);
  assert.equal(calls,1);
  assert.equal(existsSync(join(home,'goals',id)),false);
});

test('scoped MCP recommends, only the owner confirms and a verified rule affects future goals', t => {
  const {run,cli,args,reply,home}=fixture(t);
  const a=source(), b=source('second');
  b.note='private observation';
  const g={...goal(a,b),mode:'ask'};
  const w=run(g,2), other=run(g,2);
  const rpc=(name:string, body={}, allowStop=false) => {
    const input=JSON.stringify({jsonrpc:'2.0',id:1,method:'tools/call',params:{name,arguments:body}})+'\n';
    return JSON.parse(execFileSync(bin,[...args,'mcp','--goal',w.id,...(allowStop?['--allow-stop']:[])],
      {env,encoding:'utf8',input})).result;
  };
  const status=rpc('goal_status').structuredContent;
  assert.equal(status.question,w.question.id);
  assert.deepEqual(status.choices,['first','second']);
  assert.doesNotMatch(JSON.stringify(status),/private observation|token|snapshot|captured_at|bot_ids/);
  assert.ok(rpc('goal_stop').isError);
  assert.ok(rpc('goal_status',{run_id:other.id}).isError);
  assert.ok(rpc('goal_review',{},true).isError);
  const body={question:status.question,choice:'second',kind:'always'};
  for(const bad of [{choice:'third'},{kind:'approve'},{question:other.question.id},{send:true},{token:w.pending.token}])
    assert.ok(rpc('goal_suggest',{...body,...bad}).isError);
  const p=rpc('goal_suggest',body).structuredContent;
  assert.equal(rpc('goal_suggest',body).structuredContent.id,p.id);
  const once=rpc('goal_suggest',{...body,kind:'once'}).structuredContent;
  assert.equal(once.by,'mcp');
  assert.equal(cli('goals',w.id).status,'waiting');
  const review=(proposal:string,action:string,extra:string[]=[]) =>
    spawnSync(bin,[...args,'review-goal',w.id,proposal,action,...extra],{env}).status;
  assert.equal(review(once.id,'approve'),1);
  assert.equal(review(p.id,'approve'),1);
  assert.equal(run({...g,mode:'auto'},2).code,'no_allowed_action');
  const result=run(g,0,...reply(w,'second'));
  assert.equal(result.suggestions.find((x:any)=>x.kind==='once').status,'accepted');
  assert.equal(run(g,2).status,'waiting');
  const stale=cli('suggest-goal',other.id,other.question.id,'first','--always');
  const old=run(g,0,'--queue');
  assert.equal(review(p.id,'approve'),0);
  assert.equal(review(p.id,'approve'),1);
  const next=run({...g,mode:'auto',sources:[b,a]});
  assert.equal(next.policy.revision,1);
  assert.equal(next.trace.find((v:any)=>v.by==='policy').choice,'second');
  assert.equal(run({...g,scope:'another'},2).status,'waiting');
  assert.equal(run({...g,targets:[]},2).status,'waiting');
  assert.equal(run({...g,check:{fields:{merged_count:'number'}}},2).status,'waiting');
  assert.equal(run({...g,sources:[a,{...b,note:'changed'}]},2).status,'waiting');
  execFileSync(bin,[...args,'drain'],{env});
  assert.equal(cli('goals',old.id).status,'waiting');
  const earlier=run(g,0,...reply(other,'first'));
  assert.equal(earlier.selected,'first');
  assert.equal(spawnSync(bin,[...args,'review-goal',other.id,stale.id,'approve'],{env}).status,1);
  writeFileSync(join(home,'goal-deny.json'),'["source:second"]');
  assert.equal(run(g).selected,'first');
  rmSync(join(home,'goal-deny.json'));
  assert.equal(review(p.id,'rollback'),0);
  assert.equal(review(p.id,'rollback'),1);
  assert.equal(run(g,2).status,'waiting');
  assert.deepEqual(cli('goals',next.id).receipts,next.receipts);
});

test('a proposal after auto stops needs separate matching evidence', t=>{
  const {run,cli,args,reply}=fixture(t);
  const g=goal(source(),source('copy'));
  const stopped=run(g,2);
  const propose=(choice:string)=>cli('suggest-goal',stopped.id,stopped.question.id,choice,'--always');
  const p=propose('copy'), rejected=propose('first');
  const ask={...g,mode:'ask'};
  const verify=(choice:string)=>run(ask,0,...reply(run(ask,2),choice));
  const review=(id:string)=>spawnSync(bin,[...args,'review-goal',stopped.id,p.id,'approve','--proof',id],{env}).status;
  assert.equal(review(verify('first').id),1);
  assert.equal(cli('review-goal',stopped.id,rejected.id,'reject').suggestions[1].status,'rejected');
  assert.equal(review(verify('copy').id),0);
  assert.equal(run(g).selected,'copy');
});

test('stopping a queued or waiting goal revokes its decision and survives replay', t=>{
  const {run,cli,args,reply,home}=fixture(t);
  const g={...goal(source(),source('copy')),mode:'ask'};
  const queued=run(g,0,'--queue','--key','stop');
  const waiting=run(g,2);
  assert.equal(cli('stop-goal',queued.id).code,'cancelled');
  assert.equal(cli('stop-goal',queued.id).code,'cancelled');
  assert.equal(run(g,2,'--key','stop').code,'cancelled');
  cli('suggest-goal',waiting.id,waiting.question.id,'copy');
  const input=JSON.stringify({jsonrpc:'2.0',id:1,method:'tools/call',params:{name:'goal_stop',arguments:{}}})+'\n';
  const out=execFileSync(bin,[...args,'mcp','--goal',waiting.id,'--allow-stop'],{env,encoding:'utf8',input});
  assert.equal(JSON.parse(out).result.structuredContent.code,'cancelled');
  assert.equal(cli('goals',waiting.id).pending,undefined);
  assert.equal(cli('goals',waiting.id).suggestions[0].status,'closed');
  run(g,1,...reply(waiting,'first'));
  execFileSync(bin,[...args,'drain'],{env});
  assert.equal(existsSync(join(home,'goals')),false);
});

test('stop while the model is busy prevents selection and delivery after its response', async t=>{
  const {args,cli,file,home}=fixture(t);
  let ready:()=>void;
  const started=new Promise<void>(resolve=>{ready=resolve});
  let release:()=>void;
  const server=createServer((_req,res)=>{
    release=()=>res.end(JSON.stringify({choices:[{message:{content:JSON.stringify({choice:'first',observation:1,evidence:'copy first'})}}]}));
    ready();
  }).listen(0,'127.0.0.1');
  t.after(()=>{server.closeAllConnections();server.close()});
  await once(server,'listening');
  const settings={...env,FABRIC_LLM_MODEL:'local',FABRIC_LLM_BASE_URL:'http://127.0.0.1:'+server.address().port+'/v1'};
  writeFileSync(file,JSON.stringify({...goal(source(),source('copy')),client:'http'}));
  const child=spawn(bin,[...args,'goal',file,'--send'],{env:settings});
  t.after(()=>{if(child.exitCode===null && !child.signalCode) child.kill()});
  const exit=once(child,'exit');
  await Promise.race([started,exit.then(()=>assert.fail('expected a model call'))]);
  const id=cli('goals')[0].id;
  assert.equal(cli('stop-goal',id).stop_requested,true);
  assert.equal(cli('goals',id).stop_requested,true);
  release!();
  assert.equal((await exit)[0],2);
  const final=cli('goals',id);
  assert.equal(final.code,'cancelled');
  assert.equal(final.spent.model_calls,1);
  assert.deepEqual(final.tried,[]);
  assert.equal(existsSync(join(home,'goals')),false);
});

test('reviewing a tie overrides an existing rule once and supports a verified replacement', t=>{
  const {run,cli,reply}=fixture(t);
  const g=goal(source(),source('copy'));
  run({...g,review_choice:true},1);
  const check={...g,mode:'ask',review_choice:true};
  const decide=(choice:string)=>{
    const w=run(check,2);
    const p=cli('suggest-goal',w.id,w.question.id,choice,'--always');
    run(check,0,...reply(w,choice));
    return (op:string)=>cli('review-goal',w.id,p.id,op);
  };
  decide('copy')('approve');
  const replace=decide('first');
  assert.equal(run(g).selected,'copy');
  replace('approve');
  assert.equal(run(g).selected,'first');
  replace('rollback');
  assert.equal(run(g).selected,'copy');
});

test('a verified proposal cannot be approved after a new agent release', t=>{
  const {run,cli,args,reply}=fixture(t);
  const exampleFile=(part:string)=>'examples/agents/tickets-'+part+'.json';
  function publish() {
    const {id}=cli('generate','urgent',exampleFile('session'),'--response',exampleFile('plan'));
    const {approval}=cli('verify',id,exampleFile('checks'));
    cli('publish',id,'--approve',approval);
    return id;
  }
  const data=example('agents/tickets-input');
  const g={...goal(source('first',1,data),source('copy',1,data)),agent:'urgent',version:publish(),
    mode:'ask',check:{fields:{total:'number'}}};
  const w=run(g,2);
  const p=cli('suggest-goal',w.id,w.question.id,'copy','--always');
  run(g,0,...reply(w,'copy'));
  assert.notEqual(publish(),g.version);
  assert.equal(spawnSync(bin,[...args,'review-goal',w.id,p.id,'approve'],{env}).status,1);
});

function triggerFixture(t: TestContext) {
  const {cli, args, file, ...rest} = fixture(t);
  const input = (value: unknown) => {
    writeFileSync(file, JSON.stringify(value));
    return file;
  };
  const entry = {id: 'main', priority: 1, note: 'published'};
  const spec = {id: 'feed', goal: goal(entry), artifact: {name: 'inbox', source: entry.id}};
  const version = {name: 'inbox', version: 'v1', snapshot: source().snapshot};
  const drain = () => execFileSync(bin, [...args, 'drain'], {env});
  const reject = (...opts: string[]) => assert.equal(spawnSync(bin, [...args, ...opts], {env}).status, 1);
  return {...rest, cli, args, file, input, entry, spec, version, drain, reject};
}

test('concurrent artifact replay, pauses, scope and output cycles never duplicate a delivery', async t => {
  const {cli, args, file, input, spec, version, drain, reject} = triggerFixture(t);
  cli('add-trigger', input(spec));
  cli('add-trigger', input({...spec, id: 'loop', artifact: {...spec.artifact, name: 'goal:weekly-report'}}));
  reject('publish-artifact', input({...version, name: 'goal:weekly-report'}));
  reject('publish-artifact', input({...version, snapshot: {...version.snapshot, complete: false}}));
  input(version);
  const publish = async () => JSON.parse((await promisify(execFile)(bin, [...args, 'publish-artifact', file], {env})).stdout);
  const [a,b] = await Promise.all([publish(), publish()]);
  assert.deepEqual(a, b);
  assert.equal(a.events.length, 1);
  assert.equal(cli('goals').length, 1);
  assert.equal(cli('triggers', 'loop').events.length, 0);
  drain();
  const run = cli('goals', a.events[0].run);
  assert.equal(run.status, 'succeeded');
  assert.equal(run.trigger.trigger, 'feed');
  assert.equal(Object.keys(run.receipts).length, 2);
  assert.equal(cli('triggers', 'loop').events[0].skip, 'cycle');
  assert.deepEqual(await publish(), a);
  const outside = {...version.snapshot, scope: 'different'};
  reject('publish-artifact', input({...version, snapshot: outside}));
  const issue = (name: string, snapshot = version.snapshot) =>
    cli('publish-artifact', input({...version, version: name, snapshot})).events[0];
  assert.equal(issue('v2', outside).skip, 'scope');
  assert.equal(issue('bad', {...version.snapshot, period: 'today'}).skip, 'invalid_goal');
  cli('pause-trigger', 'feed');
  const skipped = issue('v3');
  assert.equal(skipped.skip, 'paused');
  cli('resume-trigger', 'feed');
  assert.deepEqual(issue('v3'), skipped);
  assert.ok(issue('v4').run);
  drain();
  const log = cli('triggers', 'feed');
  assert.equal(log.events[0].status, 'succeeded');
  assert.equal(log.events.length, 5);
  assert.equal(cli('goals').length, 2);
  assert.doesNotMatch(JSON.stringify(log), /captured_at|bot_ids|objective/);
});

test('owner can answer a triggered goal once without resubmitting its private artifact', t => {
  const {cli, input, entry, spec, version, drain, reject} = triggerFixture(t);
  cli('add-trigger', input({...spec, goal: {...goal(entry, source('second')), mode: 'ask'}}));
  const {run} = cli('publish-artifact', input(version)).events[0];
  drain();
  const wait = cli('goals', run);
  assert.equal(wait.status, 'waiting');
  assert.doesNotMatch(JSON.stringify(wait), /captured_at|bot_ids/);
  const answer = (token: string) => ['answer-goal', run, '--token', token, '--choice', 'main'];
  reject(...answer('stale'));
  assert.equal(cli(...answer(wait.pending.token)).status, 'succeeded');
  reject(...answer(wait.pending.token));
  assert.equal(cli('goals').length, 1);
});

test('resume consumes downtime on pause and a changed profile prevents background admission', t => {
  const {home, cli, args, input, spec, version, drain, reject} = triggerFixture(t);
  const start_at = new Date(Date.now() - 3*86400000).toISOString().slice(0,10) + 'T00:00:00Z';
  const schedule = {time: '00:00', timezone: 'UTC', catch_up: 'latest', period: 'fixed', start_at};
  const daily = {id: 'daily', goal: goal(source()), schedule};
  cli('add-trigger', input(daily));
  cli('pause-trigger', 'daily');
  cli('resume-trigger', 'daily');
  drain();
  const events = cli('triggers', 'daily').events;
  assert.ok(events.length >= 4 && events.every((e: any) => e.skip === 'paused'));
  assert.equal(cli('goals').length, 0);
  reject('add-trigger', input(spec), '--allow-choice');
  const profile = join(home, 'client.json');
  const settings = {...env, FABRIC_CLIENTS_FILE: profile};
  const configure = (model: string) => writeFileSync(profile, JSON.stringify({
    default: 'local', clients: {local: {kind: 'codex', bin: process.execPath, model}},
  }));
  const withClient = (...opts: string[]) => JSON.parse(execFileSync(bin, [...args, ...opts], {encoding: 'utf8', env: settings}));
  configure('first');
  withClient('add-trigger', input({...spec, goal: {...spec.goal, client: 'local'}}), '--allow-choice');
  configure('second');
  assert.equal(withClient('publish-artifact', input(version)).events[0].skip, 'client_changed');
  assert.equal(cli('goals').length, 0);
});

test('a trigger skips a changed agent version while a queued run keeps its approved release', t => {
  const {cli, input, spec, version, drain, reject} = triggerFixture(t);
  const publish = () => {
    const {id} = cli('generate','urgent','examples/agents/tickets-session.json','--response','examples/agents/tickets-plan.json');
    const {approval} = cli('verify', id, 'examples/agents/tickets-checks.json');
    cli('publish', id, '--approve', approval);
    return id;
  };
  const first = publish();
  const trigger = {...spec, goal: {...spec.goal, agent: 'urgent', version: first, check: {fields: {total: 'number'}}}};
  cli('add-trigger', input(trigger));
  const artifact = {...version, snapshot: {...version.snapshot, data: example('agents/tickets-input'), period: 'shift'}};
  const {run} = cli('publish-artifact', input(artifact)).events[0];
  assert.notEqual(publish(), first);
  reject('add-trigger', input({...trigger, id: 'stale'}));
  assert.equal(cli('publish-artifact', input({...artifact, version: 'v2'})).events[0].skip, 'version_changed');
  drain();
  assert.equal(cli('goals', run).version, first);
  assert.equal(cli('goals', run).status, 'succeeded');
  assert.equal(cli('goals').length, 1);
});

test('only a fully delivered result starts a downstream agent and a return edge is skipped', t => {
  const {home, cli, input, spec, drain, run} = triggerFixture(t);
  const generate = (name: string, plan: unknown) =>
    cli('generate', name, 'examples/agents/tickets-session.json', '--response', input(plan)).id;
  const urgent = generate('urgent', example('agents/tickets-plan'));
  const {approval} = cli('verify', urgent, 'examples/agents/tickets-checks.json');
  cli('publish', urgent, '--approve', approval);
  const result = {total: 3, by_team: {North: 2, South: 1}};
  const summary = generate('summary', {
    name: 'Summary', purpose: 'Forward the verified totals',
    inputs: [{name: 'total', type: 'number', description: 'Count'}, {name: 'by_team', type: 'object', description: 'Teams'}],
    steps: [{id: 'result', op: 'bundle', sources: ['total', 'by_team'], evidence: [1, 2]}],
    output: 'result', example: {total: 0, by_team: {}},
  });
  const cases = [result, {total: 1, by_team: {East: 1}}].map(inputs => ({inputs, expected: inputs}));
  cli('publish', summary, '--approve', cli('verify', summary, input({cases})).approval);
  const check = {expected: result};
  for (const [agent, version, upstream] of [['summary', summary, 'urgent'], ['urgent', urgent, 'summary']]) {
    cli('add-trigger', input({id: agent, goal: {...spec.goal, agent, version, check},
      artifact: {...spec.artifact, name: 'goal:' + upstream}}));
  }
  const task = {...goal(source('first', 1, example('agents/tickets-input'))), agent: 'urgent', version: urgent, check};
  const queued = run(task, 0, '--queue');
  const path = join(home, 'goals', queued.id, 'archive');
  mkdirSync(join(home, 'goals', queued.id), {recursive: true});
  writeFileSync(path, 'blocked');
  drain();
  assert.equal(cli('goals', queued.id).code, 'delivery_unconfirmed');
  assert.deepEqual(cli('triggers', 'summary').events, []);
  rmSync(path);
  cli('recover-goal', queued.id);
  drain();
  const downstream = cli('triggers', 'summary').events;
  assert.equal(downstream.length, 1);
  assert.equal(downstream[0].version, queued.id);
  assert.equal(downstream[0].status, 'succeeded');
  const cycle = cli('triggers', 'urgent').events[0];
  assert.deepEqual(cycle.chain, ['urgent', 'summary']);
  assert.equal(cycle.skip, 'cycle');
  assert.equal(cli('goals').length, 2);
});

test('equivalent GitLab and manifest rows produce the same worksheet and formats; equal totals alone are insufficient', t => {
  const {home, run,cli} = fixture(t);
  const primary = source('group', 1, example('gitlab'));
  const backup = source('backup', 2, example('s3'));
  const g = goal(primary, backup);
  const expected = {avg_hours:6, merged_count:3, missing_duration_count:1};
  const first = run({...g, check:{expected}});
  assert.equal(first.report.format, 'gitlab');
  assert.match(first.report.rows_hash, /^[a-f0-9]{64}$/);
  const check = {expected, rows_hash:first.report.rows_hash};
  primary.snapshot.data.pages[0].items[1].iid = 99;
  const changed = run({...g, check:{expected}});
  assert.deepEqual(changed.result, expected);
  assert.notEqual(changed.report.rows_hash, check.rows_hash);
  const second = run({...g,check});
  assert.equal(second.trace.find((v:any) => v.action === 'reject').reason,'rows_mismatch');
  assert.equal(second.report.format, 's3');
  assert.deepEqual(cli('goals',second.id).report.metrics,expected);
  assert.equal(second.report.rows_hash,check.rows_hash);
  assert.notEqual(first.input_hash, second.input_hash);
  for (const entry of ['xl/worksheets/sheet1.xml','xl/sharedStrings.xml','xl/styles.xml']) {
    const extract = (r:any) => execFileSync('unzip',['-p',join(home,r.receipts.workspace.path),entry]);
    assert.deepEqual(extract(first),extract(second));
  }
  assert.deepEqual(run({...g,allowed:['group'],check},2).receipts,{});
  run({...g, check:{...check,rows_hash:'oops'}},1);
});

test('two blocked destinations retry independently and cannot be redirected', t => {
  const {home,cli,args,run} = fixture(t);
  const g = {...goal(source()),targets:['team','archive','workspace']};
  const path = realpathSync(mkdtempSync(join(home,'team-')));
  const config = join(home,'goal-targets.json');
  const bind = (root:string) => writeFileSync(config,JSON.stringify({team:{path:root,scope,agent:g.agent,version:1}}));
  run(g,1);
  bind(path);
  const q = run(g,0,'--queue');
  const block = (base:string,id:string) => {
    const dir=join(base,'goals',q.id);
    mkdirSync(dir,{recursive:true});
    const p=join(dir,id);
    writeFileSync(p,'occupied');
    return p;
  };
  const team=block(path,'team'),archive=block(home,'archive');
  execFileSync(bin,[...args,'drain'],{env});
  const get=()=>cli('goals',q.id);
  const before=get();
  assert.ok(before.receipts.workspace);
  assert.equal(before.deliveries.team.status,'unconfirmed');
  assert.equal(JSON.stringify(before).includes(path),false);
  rmSync(team); rmSync(archive);
  const retry=(id:string)=>spawnSync(bin,[...args,'recover-goal',q.id,'--target',id],{env}).status;
  assert.equal(retry('workspace'),1);
  bind(realpathSync(home));
  assert.equal(retry('team'),2);
  assert.ok(!existsSync(join(home,'goals',q.id,'team')));
  bind(path);
  assert.equal(retry('team'),2);
  assert.ok(!existsSync(archive));
  assert.equal(get().deliveries.archive.attempts.length,1);
  assert.equal(retry('archive'),0);
  const after=get();
  assert.equal(after.status,'succeeded');
  assert.deepEqual(after.deliveries.team.attempts.map((a:any)=>a.outcome),['unconfirmed','unconfirmed','confirmed']);
  assert.deepEqual(after.deliveries.workspace,before.deliveries.workspace);
  assert.equal(sha(readFileSync(join(path,after.receipts.team.path))),before.output_hash);
  const next=run(g,0,'--queue');
  rmSync(config);
  execFileSync(bin,[...args,'drain'],{env});
  assert.equal(cli('goals',next.id).spent.steps,0);
});

test('factory map links artifact origin to pinned transformations and measured work',t=>{
  const {run,cli}=fixture(t);
  const a=run(goal(source()));
  const m=cli('factory-map',a.output_hash);
  assert.equal(m.runs.length,1);
  assert.equal(m.runs[0].input_hash,a.input_hash);
  assert.ok(m.runs[0].usage.active_us>0);
  assert.equal(m.runs[0].usage.tokens,null);
  assert.ok(m.versions[0].steps.some((s:any)=>s.op==='xlsx'));
  assert.ok(m.runs[0].path.some((e:any)=>e.choice==='first'));
  assert.equal(cli('factory-map','missing').runs.length,0);
  assert.doesNotMatch(JSON.stringify(m),/bot_ids|captured_at|copy first/);
});

function publishedTickets(t:TestContext){
  const f=fixture(t);
  const {id}=f.cli('generate','urgent','examples/agents/tickets-session.json','--response','examples/agents/tickets-plan.json');
  f.cli('publish',id,'--approve',f.cli('verify',id,'examples/agents/tickets-checks.json').approval);
  const store=(v:unknown)=>{writeFileSync(f.file,JSON.stringify(v));return f.file;};
  const rejects=(...args:string[])=>assert.equal(spawnSync(bin,[...f.args,...args],{env}).status,1);
  return {...f,id,store,rejects};
}
test('device can take only one step, unrelated branches finish, stale and revoked returns fail',t=>{
  const {home,cli,args,id,run,store,rejects}=publishedTickets(t);
  const grant={agent:'urgent',version:id,scope,step:'by_team',transfer:true};
  const path=join(home,'goal-devices.json');
  const g={...goal(source('first',1,example('agents/tickets-input'))),agent:'urgent',version:id,
    handoff:{device:'desk',step:'by_team'},check:{expected:{by_team:{North:2,South:1},total:3}}};
  run(g,1);
  writeFileSync(path,JSON.stringify({desk:grant}));
  const waiting=run(g,2);
  assert.equal(waiting.status,'waiting_device');
  assert.ok(waiting.checkpoint['step:total']);
  assert.ok(!waiting.checkpoint['step:summary']);
  rejects('lease-step',waiting.id,'elsewhere');
  const work=()=>cli('work-step',store(cli('lease-step',waiting.id,'desk')),'desk');
  const invalid=cli('lease-step',waiting.id,'desk');
  invalid.step={...invalid.step,op:'render',template:'{{missing}}'};
  rejects('work-step',store(invalid),'desk');
  const deny=join(home,'goal-deny.json');
  writeFileSync(deny,'["source:first"]');
  rejects('lease-step',waiting.id,'desk');
  rmSync(deny);
  const first=work(),second=work();
  assert.ok(!JSON.stringify(cli('goals',waiting.id)).includes(first.token));
  rejects('return-step',store(first));
  rmSync(path);
  rejects('return-step',store(second));
  writeFileSync(path,JSON.stringify({desk:grant}));
  rejects('return-step',store({...second,result:{}}));
  cli('return-step',store(second));
  rejects('return-step',store(second));
  execFileSync(bin,[...args,'drain'],{env});
  assert.equal(cli('goals',waiting.id).status,'succeeded');
  const next=run({...g,check:{expected:{...g.check.expected,by_team:{A:3}}}},2);
  const correction=cli('work-step',store(cli('lease-step',next.id,'desk')),'desk');
  cli('return-step',store({...correction,result:{A:3}}),'--corrected');
  assert.equal(cli('recover-goal',next.id).result.by_team.A,3);
});

test('a pinned plan travels to just one other factory without context, examples or approvals',t=>{
  const a=publishedTickets(t), b=fixture(t), c=fixture(t);
  const peer=b.cli('factory-id').id;
  const packet=a.cli('share-plan',a.id,'--to',peer);
  assert.doesNotMatch(JSON.stringify(packet),/Alpha|Beta|example|generator|runtime|approval|session/);
  const file=a.store(packet);
  const sample=join(b.home,'example.json');
  writeFileSync(sample,JSON.stringify(example('agents/tickets-plan').example));
  const cmd=['receive-plan',file,sample,'--sha256',packet.sha256];
  assert.equal(spawnSync(bin,[...c.args,...cmd],{env}).status,1);
  a.store({...packet,package:{...packet.package,name:'foreign'}});
  assert.equal(spawnSync(bin,[...b.args,...cmd],{env}).status,1);
  a.store(packet);
  const draft=b.cli(...cmd);
  assert.notEqual(draft.id,a.id);
  assert.equal(b.cli('agents',draft.id).active,false);
  b.cli('publish',draft.id,'--approve',b.cli('verify',draft.id,'examples/agents/tickets-checks.json').approval);
  assert.equal(b.cli('invoke','urgent','examples/agents/tickets-input.json').result.total,3);
  assert.equal(a.cli('factory-id').transfers[0].factory,peer);
  assert.deepEqual(c.cli('agents'),[]);
  assert.deepEqual(b.cli('goals'),[]);
});

test('shadow rule holds out later independent examples, reports errors and never activates itself',t=>{
  const {cli,run,reply,args}=fixture(t);
  const observe=(n:number,choice:string)=>{
    const data={...example('empty'),bot_ids:[n]};
    const g={...goal(source('a',1,data),source('b',1,data)),mode:'ask',targets:[]};
    const w=run(g,2);
    return run(g,0,...reply(w,choice)).id;
  };
  const ids=[1,2,3,4].map(n=>observe(n,'b'));
  const r=cli('shadow-rule',ids[3]);
  assert.equal(r.holdout,2);
  assert.equal(r.potential_questions_saved,2);
  assert.deepEqual(r.errors,[]);
  assert.equal(cli('goals',ids[3]).suggestions,null);
  const p=cli('shadow-rule',ids[3],'--propose').proposal;
  assert.equal(p.status,'proposed');
  const bad=observe(5,'a');
  assert.deepEqual(cli('shadow-rule',bad).errors,[bad]);
  assert.equal(spawnSync(bin,[...args,'shadow-rule',bad,'--propose'],{env}).status,1);
});

test('isolated experiments pin the previous suite, client and extensions and reject regressions',t=>{
  const {home,args,id,store,cli}=publishedTickets(t);
  const registry=join(home,'registry.json'),client=join(home,'client');
  const profile={kind:'codex',bin:client,model:'local'};
  writeFileSync(client,'client-v1');
  writeFileSync(registry,JSON.stringify({default:'local',clients:{local:profile}}));
  const run=(status:number,...opts:string[])=>{
    const result=spawnSync(bin,[...args,...opts],{encoding:'utf8',env:{...env,FABRIC_CLIENTS_FILE:registry}});
    assert.equal(result.status,status,result.stderr+result.stdout);
    return status===1 ? null: JSON.parse(result.stdout);
  };
  const draft=(value:string)=>{
    const plan=example('agents/tickets-plan');
    plan.steps[0].value=value;
    return cli('generate','urgent','examples/agents/tickets-session.json','--response',store(plan)).id;
  };
  const suite='examples/agents/tickets-checks.json';
  const options=['--client','local','--mode','agent'];
  const bad=draft('low');
  const rejected=run(2,'experiment',bad,suite,...options);
  assert.equal(rejected.candidate.errors.length,2);
  assert.equal(rejected.control.errors.length,0);
  assert.equal(cli('agents',id).active,true);
  const easier=example('agents/tickets-checks');
  easier.cases=[{inputs:{tickets:[]},expected:{by_team:{},total:0}}];
  const proof=cli('verify',bad,store(easier));
  run(1,'publish',bad,'--approve',proof.approval);
  const next=draft('high');
  run(1,'experiment',next,store(easier),...options);
  run(1,'experiment',next,suite,...options,'--steps','15');
  const report=run(0,'experiment',next,suite,...options,'--challenge',store(easier));
  assert.equal(report.cases,3);
  assert.equal(report.candidate.steps,12);
  assert.equal(cli('agents',next).trials.length,0);
  assert.doesNotMatch(JSON.stringify(report),/North|South|West|Alpha/);
  const restore=(status:number,folder:string)=>run(status,'extension',report.id,'--out',join(home,folder));
  assert.equal(restore(0,'control').id,id);
  const orig=cli('verify',next,suite);
  run(1,'publish',next,'--approve',orig.approval);
  const all=example('agents/tickets-checks');
  all.cases.push(...easier.cases);
  const publish=['publish',next,'--approve',cli('verify',next,store(all)).approval];
  writeFileSync(client,'client-v2');
  run(1,...publish);
  restore(1,'changed');
  assert.equal(existsSync(join(home,'changed')),false);
  writeFileSync(client,'client-v1');
  run(0,...publish);
  assert.equal(restore(0,'candidate').id,next);
  for(const [path,digest] of Object.entries(report.candidate.files)){
    assert.equal(sha(readFileSync(join(home,'candidate',path))),digest);
  }
  restore(1,'candidate');
  assert.equal(readFileSync(client,'utf8'),'client-v1');
});

test('network snapshots resume at the next byte and reject wrong versions and ranges',async t=>{
  const {home,file,args}=fixture(t);
  const bytes=Buffer.from(JSON.stringify(source('copy',1,example('s3')).snapshot));
  const offsets:number[]=[];
  let fault='';
  const server=createServer((req,res)=>{
    const start=Number(req.headers.range!.match(/^bytes=(\d+)-/)![1]);
    offsets.push(start);
    res.writeHead(206,{'Content-Range':'bytes '+(fault==='range'?1:start)+'-'+(bytes.length-1)+'/'+bytes.length,
      'x-amz-version-id':fault==='version'?'foreign':'stable'});
    res.end(bytes.subarray(start,start===0?37:undefined));
  }).listen(0,'127.0.0.1');
  t.after(()=>server.close());
  await once(server,'listening');
  const g=goal({id:'copy',registered:true,priority:1,note:'approved'});
  g.check.expected= {avg_hours:6,merged_count:3,missing_duration_count:1};
  const url='http://127.0.0.1:'+server.address().port+'/snapshot?versionId=stable&private=hidden-marker';
  const register=(expires:number)=>writeFileSync(join(home,'goal-sources.json'),JSON.stringify({
    copy:{agent:g.agent,version:g.version,period,scope,connector:{kind:'s3',url,size:bytes.length,
      version:'stable',sha256:sha(bytes),expires:new Date(Date.now()+expires).toISOString()}}
  }));
  writeFileSync(file,JSON.stringify(g));
  const run=async(status:number)=>{
    const result=await promisify(execFile)(bin,[...args,'goal',file],{env}).catch(e=>e);
    assert.equal(result.code??0,status,result.stdout+result.stderr);
    assert.doesNotMatch(result.stdout+result.stderr,/hidden-marker/);
    return JSON.parse(result.stdout);
  };
  register(60000);
  assert.equal((await run(0)).source_bytes,bytes.length);
  assert.deepEqual(offsets,[0,37]);
  for(fault of ['version','range']){
    assert.equal((await run(2)).code,'verification_failed');
  }
  register(-10000);
  assert.equal((await run(2)).code,'no_allowed_action');
  assert.deepEqual(offsets,[0,37,0,0]);
});
