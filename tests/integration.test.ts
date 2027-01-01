import test, { type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import { spawn, execFile, execFileSync } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync, readdirSync, mkdirSync, symlinkSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createHash } from 'node:crypto';
import { promisify } from 'node:util';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';

const exec = promisify(execFile);
const bin = './target/debug/fabric';
const sample = (kind: string) => 'examples/agents/tickets-' + kind + '.json';
const read = (path: string) => readFileSync(path, 'utf8');
const checks = () => ({ suite: JSON.parse(read(sample('checks'))) });
const env: NodeJS.ProcessEnv = { ...process.env, FABRIC_LLM_MODEL: '', FABRIC_LLM_API_KEY: '', FABRIC_LLM_BASE_URL: '' };
delete env.FABRIC_DEVELOPMENT_FILE;
delete env.FABRIC_PROJECTS_FILE;
delete env.FABRIC_TEMPLATES_FILE;
delete env.FABRIC_STRONG_CLIENT;
delete env.FABRIC_MAINTENANCE_FILE;
delete env.FABRIC_GENERATION_PROFILE;
delete env.FABRIC_CLIENTS_FILE;
delete env.FABRIC_GENERATION_REPAIRS;
function home(t: TestContext) {
  const dir = mkdtempSync(join(tmpdir(), 'fabric-test-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}
async function start(t: TestContext, serverEnv = env) {
  const dir = mkdtempSync(join(tmpdir(), 'fabric-test-'));
  const proc = spawn(bin, ['--home', dir, 'serve', '--port', '0', '--demo'], { env: serverEnv });
  t.after(async () => {
    if (proc.exitCode === null && proc.signalCode === null) {
      const stopped = once(proc, 'exit');
      proc.kill();
      await stopped;
    }
    rmSync(dir, {recursive: true, force: true});
  });
  // The listening URL can span several stderr chunks, including the final slash.
  let line = '';
  const ready = new Promise<string>(resolve => {
    function append(chunk: Buffer) {
      line += chunk.toString();
      if (line.includes('\n')) {
        proc.stderr.off('data', append);
        resolve(line.split('\n', 1)[0].trim());
      }
    }
    proc.stderr.on('data', append);
  });
  const url = await Promise.race([ready, once(proc, 'exit').then(() => assert.fail('Server exited before startup'))]);
  assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/$/);
  async function request(
    path: string,
    body?: unknown,
    status = 200,
    headers: Record<string, string> = {},
  ) {
    const res = await fetch(url + path, {
      method: body === undefined ? 'GET' : 'POST',
      headers: { 'content-type': 'application/json', origin: new URL(url).origin, ...headers },
      body: JSON.stringify(body),
    });
    assert.equal(res.headers.get('cache-control'), 'no-store');
    const data = res.headers.get('content-type')?.includes('application/json')
      ? await res.json()
      : Buffer.from(await res.arrayBuffer());
    assert.equal(res.status, status, JSON.stringify(data).slice(0, 200));
    return data;
  }
  async function wait(id: string, status: string) {
    for (let n = 0; n < 100; n++) {
      const run = (await request('api/state')).runs.find((r: { id: string }) => r.id === id);
      if (run?.status === status) return run;
      await delay(50);
    }
    assert.fail('Timed out waiting for ' + status);
  }
  return { request, wait, url, dir };
}

test('loopback API checks origin, content type and request schema', async (t) => {
  const { request } = await start(t);
  await request('api/runs', {}, 403, { origin: 'https://other.invalid' });
  await request('api/runs', {}, 415, { 'content-type': 'text/plain' });
  await request('api/runs', { example: 'gitlab', target: 'private' }, 422);
  await request('api/runs', { example: 'gitlab', mode: 'invalid' }, 422);
  await request('api/runs', {}, 400);
  await request('api/runs', { example: 'gitlab', header: '=42' }, 400);
  await request('api/runs/unknown/task', undefined, 404);
  assert.ok((await request('openapi.json')).paths['/api/runs']);
});
test('CLI and HTTP share event identity and the server drains queued goals with fresh consent', async t => {
  const { request, dir } = await start(t);
  const scope = 'dept', period = '2026-W51';
  const snapshot = { scope, period, complete: true, captured_at: new Date().toISOString(),
    data: JSON.parse(read('examples/empty.json')) };
  const goal = {
    scope, period, agent: 'weekly-report', version: 1, max_age_seconds: 300, mode: 'auto',
    objective: 'Weekly report', allowed: ['main'],
    sources: [{ id: 'main', priority: 0, note: 'main', snapshot }],
    budget: { steps: 10, seconds: 60, attempts: 2, model_calls: 1 }, targets: ['archive'],
    check: { expected: { avg_hours: null, merged_count: 0, missing_duration_count: 0 } },
  };
  const url = 'api/agents/goals';
  const key = { 'idempotency-key': 'shift-01' };
  const file = join(dir, 'goal.json');
  writeFileSync(file, JSON.stringify(goal));
  const queued = JSON.parse((await exec(bin, ['--home',dir,'goal',file,'--queue','--key','shift-01'],{env})).stdout);
  const check = async (id: string, expected: string) => {
    for (let i=0; i<100; i++) {
      const current = await request(url + '/' + id);
      if (current.status === expected) return current;
      await delay(50);
    }
    assert.fail('Timed out waiting for ' + expected);
  };
  const done = await check(queued.id,'succeeded');
  assert.equal((await request(url,{ goal },200,key)).id,queued.id);
  await request(url,{ goal,send:true },409,key);
  await request(url,{ goal:{...goal,targets:[]} },409,key);
  await request(url,{ goal },400,{'idempotency-key':''});
  const recovery = url + '/' + queued.id + '/recover';
  assert.deepEqual(await request(recovery,{}),done);
  await request(recovery,{goal},422);
  const queuedModel = await request(url, {queue:true,send:true,goal:{...goal,client:'http',
    allowed:['main','copy'],sources:[...goal.sources,{...goal.sources[0],id:'copy'}]}});
  const paused = await check(queuedModel.id,'paused');
  assert.equal(paused.code,'consent_required');
  assert.equal(paused.spent.model_calls,0);
  assert.equal((await request(url + '/' + paused.id + '/recover',{})).status,'paused');
  assert.doesNotMatch(JSON.stringify(paused),/bot_ids|captured_at/);
  const control = url + '/' + paused.id;
  await request(control + '/stop',{send:true},422);
  await request(control + '/suggest',{kind:'always'},422);
  await request(control + '/review',{proposal:'invalid',action:'force'},422);
  assert.equal((await request(control + '/stop',{})).code,'cancelled');
  assert.equal((await request(control + '/stop',{})).status,'stopped');
  await request(control + '/recover',{send:true},409);
  await request(url + '/' + done.id + '/stop',{},409);

  const triggers = 'api/agents/triggers';
  const schedule = {time: '09:00', timezone: 'Europe/Moscow', weekday: 5, catch_up: 'latest', period: 'previous_week'};
  const weekly = {id: 'friday', goal, schedule};
  for (const invalid of [{timezone: 'Bad/City'}, {time: '25:30'}, {weekday: 0}, {catch_up: 'all'}, {period: 'latest'}]) {
    await request(triggers, {trigger: {...weekly, schedule: {...schedule, ...invalid}}}, 400);
  }
  await request(triggers, {trigger: weekly, send: true}, 422);
  const created = await request(triggers, {trigger: weekly});
  assert.match(created.next_at, /T06:00:00Z$/);
  await request(triggers, {trigger: weekly}, 409);
  assert.equal((await request(triggers + '/friday/pause', {})).paused, true);
  assert.equal((await request(triggers + '/friday/resume', {})).paused, false);
  assert.deepEqual(await request(triggers), [created]);
  const artifact = {name: 'batch', source: 'main'};
  await request(triggers, {trigger: {...weekly, artifact}}, 400);
  await request(triggers, {trigger: {id: 'feed', goal, artifact}}, 400);
  const ask = {...goal, mode: 'ask', allowed: ['main','copy'], sources: [
    {...goal.sources[0], snapshot: undefined}, {...goal.sources[0], id: 'copy'}]};
  await request(triggers, {trigger: {id: 'feed', goal: ask, artifact}});
  const publish = (data: unknown, status = 200) =>
    request('api/agents/artifacts', {name: 'batch', version: 'v1', snapshot: data}, status);
  const receipt = await publish(snapshot);
  const id = receipt.events[0].run;
  const waiting = await check(id, 'waiting');
  const answer = {choice: 'main', token: waiting.pending.token};
  const endpoint = url + '/' + id + '/answer';
  await request(endpoint, {...answer, token: 'wrong'}, 409);
  assert.equal((await request(endpoint, answer)).status, 'succeeded');
  await request(endpoint, answer, 409);
  assert.deepEqual(await publish(snapshot), receipt);
  await publish({...snapshot, scope: 'different'}, 409);
  const log = await request(triggers + '/feed');
  assert.equal(log.events[0].status, 'succeeded');
  assert.doesNotMatch(JSON.stringify(log), /captured_at|bot_ids|objective/);
});

test('decision, release, workbook download, rollback and replay', async (t) => {
  const { request, wait } = await start(t);
  for (const path of ['', 'app.css', 'app.js', 'agents', 'agents.js', 'opportunities', 'opportunities.js', 'repeats.js', 'specialization.js', 'planning.js', 'controls.js', 'regression.js', 'shadow.js', 'payback.js'])
    assert.ok((await request(path)).length > 500);
  const body = { base: 1, example: 's3', mode: 'ask', header: 'Прошло, ч' };
  const create = () => request('api/runs', body, 200, { 'idempotency-key': 'once' });
  const { id } = await create();
  assert.equal((await create()).id, id);
  await wait(id, 'waiting');
  const path = 'api/runs/' + id;
  await request(path + '/report', undefined, 409);
  await request(path + '/decision', { action: 'always' });
  await request(path + '/decision', { action: 'stop' }, 409);
  const run = await wait(id, 'done');
  assert.equal(
    run.output_hash,
    createHash('sha256')
      .update(await request(path + '/report'))
      .digest('hex'),
  );
  assert.equal((await request(path + '/task')).expected.avg_hours, 6);
  await request('api/runs', body, 409);
  await request('api/releases/1/activate', { base: 2 });
  const replay = await request(path + '/replay', {});
  await wait(replay.id, 'waiting');
  await request('api/runs/' + replay.id + '/decision', { action: 'stop' });
  await wait(replay.id, 'stopped');
  await request('api/releases', { base: 1, exclude_bots: false, header: 'Итого, ч' });
  const next = await request('api/runs', { payload: await request('api/examples/gitlab') });
  assert.equal((await wait(next.id, 'done')).metrics.merged_count, 4);
});
test('learning preview is read only and approval is bound to the reviewed turns', async (t) => {
  const { request, wait } = await start(t);
  const body = { session: JSON.stringify(await request('api/examples/cli/session')), turns: '1:3' };
  const before = await request('api/state');
  const review = await request('api/learning/preview', body);
  assert.deepEqual(await request('api/state'), before);
  assert.deepEqual(review.source.skipped, [3]);
  await request('api/learning/apply', body, 422);
  const apply = { ...body, approval: review.approval };
  await request('api/learning/apply', { ...apply, turns: '1:2' }, 409);
  assert.equal((await request('api/learning/apply', apply)).version, 2);
  await request('api/learning/apply', apply, 409);
  const state = await request('api/state');
  assert.equal(state.releases[0].learning.adapter, 'cli/v1');
  assert.doesNotMatch(JSON.stringify(state), /synthetic-weekly-report/);
  const run = await wait((await request('api/runs', { example: 's3' })).id, 'done');
  assert.deepEqual(run.metrics, review.task.expected);
  assert.equal(run.header, 'Прошло, ч');
});
test('report views escape headers and display both policy versions', async (t) => {
  const { request, wait } = await start(t);
  await wait((await request('api/runs', { example: 'empty', header: '<draft>' })).id, 'waiting');
  const state = await request('api/state');
  state.preview = await request('api/learning/preview', { session: read('examples/cli-session.json') });
  execFileSync(process.execPath, ['tests/views.ts'], { input: JSON.stringify(state) });
});
test('agent studio imports, trials, publishes and invokes through the API', async (t) => {
  const { url } = await start(t);
  await exec(process.execPath, ['tests/agents.ts', new URL(url).port], { timeout: 15000 });
});
test('draft fingerprint, latest trial, pinned revision and idempotent activation', async (t) => {
  const { request } = await start(t);
  const body = { name: 'urgent', session: read(sample('session')) };
  const { fingerprint, source } = await request('api/agents/preview', body);
  assert.deepEqual(source.skipped, [3]);
  const draft = { ...body, fingerprint, response: read(sample('plan')) };
  const url = 'api/agents/draft';
  await request(url, { ...draft, send: true }, 400);
  await request(url, { ...draft, provider: {} }, 422);
  await request(url, { ...draft, replies: true }, 409);
  const { id } = await request(url, draft);
  const path = 'api/agents/' + id;
  const old = await request(path + '/verify', checks());
  const trial = await request(path + '/verify', checks());
  await request(path + '/publish', { approval: old.approval }, 409);
  for (let n = 0; n < 2; n++)
    assert.equal((await request(path + '/publish', { approval: trial.approval })).revision, 1);
  assert.ok((await request(path)).active);
  const {purpose,inputs,output}=JSON.parse(draft.response);
  const event={source:'owner',event:'task'};
  const spec={goal:purpose,criteria:['tickets'],scope:'local',contract:{inputs,output,client:'local',allowed_plans:[id]}};
  const match=await request('api/factories/prepare',{...event,spec});
  assert.equal(match.route,'reuse',JSON.stringify(match.candidates));
  assert.equal(match.candidates[0].plan,id);
  spec.contract.allowed_plans=[];
  const denied=await request('api/factories/prepare',{...event,spec,rev:match.rev});
  assert.equal(denied.route,'adapt');
  assert.deepEqual(denied.candidates[0].diff,['scope']);
  const health=await request('api/factories/doctor',{agent:'urgent'});
  assert.equal(health.local_ok,true,JSON.stringify(health.checks));
  const args = { name: 'urgent', inputs: JSON.parse(read(sample('input'))) };
  await request('api/agents/invoke', args, 422);
  await request('api/agents/invoke', { ...args, expected: 'obsolete' }, 409);
  assert.equal((await request('api/agents/invoke', { ...args, expected: id })).result.total, 3);
  await request(url, draft, 409);
});
test('a failed trial revokes an earlier approval until the next successful trial', async t => {
  const { request } = await start(t);
  const source = { name: 'urgent', session: read(sample('session')) };
  const { fingerprint } = await request('api/agents/preview', source);
  const { id } = await request('api/agents/draft', { ...source, fingerprint, response: read(sample('plan')) });
  const path = 'api/agents/' + id;
  const first = await request(path + '/verify', checks());
  await request(path + '/trial', { inputs: { tickets: 'private-test-value' } }, 400);
  await request(path + '/publish', { approval: first.approval }, 409);
  const plan = await request(path);
  assert.equal(plan.active, false);
  assert.doesNotMatch(JSON.stringify(plan), /private-test-value/);
  assert.deepEqual(plan.trials.map(a => [a.status, a.run]), [['failed', null], ['succeeded', first.run]]);
  const next = await request(path + '/verify', checks());
  assert.equal((await request(path + '/publish', { approval: next.approval })).revision, 1);
});
test('CLI round trip on new ticket data', async (t) => {
  const dir = home(t);
  const cli = (...args: string[]) =>
    JSON.parse(execFileSync(bin, ['--home', dir, ...args], { env, encoding: 'utf8' }));
  const args = ['generate', 'urgent', sample('session')];
  assert.deepEqual(cli(...args).source.turns, [1, 2]);
  const { id } = cli(...args, '--response', sample('plan'));
  assert.equal(cli('agents')[0].id, id);
  const { approval } = cli('verify', id, sample('checks'));
  cli('publish', id, '--approve', approval);
  assert.equal(cli('invoke', 'urgent', sample('input'), '--expected', id).result.total, 3);
});
test('MCP stdio exposes limited results, deduplicates events and rejects owner actions', async (t) => {
  const dir = home(t);
  function call(method: string, params: unknown = {}) {
    const line = JSON.stringify({ jsonrpc: '2.0', id: 1, method, params });
    return JSON.parse(
      execFileSync(bin, ['--home', dir, 'mcp'], { input: line + '\n', encoding: 'utf8', env }),
    ).result;
  }
  assert.ok(call('initialize', { protocolVersion: '2025-06-18' }).capabilities.tools);
  assert.equal(call('tools/list').tools.length, 5);
  const args = {
    name: 'start_report',
    arguments: { example: 's3', header: 'Прошло, ч', event_key: 'e' },
  };
  const run = call('tools/call', args).structuredContent;
  assert.equal(run.status, 'waiting');
  assert.ok(!('header' in run));
  assert.ok(call('tools/call', { name: 'decide' }).isError);
  execFileSync(bin, ['--home', dir, 'decide', run.id, 'once'], { env });
  const result = call('tools/call', args).structuredContent;
  assert.equal(result.id, run.id);
  assert.equal(result.metrics.avg_hours, 6);
  assert.equal(call('tools/call', { name: 'agent_status' }).structuredContent.recent.length, 1);
});
test('local LLM generation, redaction, consent, model pin and render without recursion', async (t) => {
  const dir = home(t);
  const calls: any[] = [];
  const answers = [read('examples/agents/meeting-plan.json'), 'Выбрали макет.', 'Дата открыта.'];
  const http = createServer(async (req, res) => {
    let raw = '';
    for await (const chunk of req) raw += chunk;
    calls.push({ path: req.url, key: req.headers.authorization, body: JSON.parse(raw) });
    res.end(
      JSON.stringify({ usage: {total_tokens: 110, cost_micros: 3},
        choices: [{ finish_reason: 'stop', message: { content: answers.shift() } }] }),
    );
  });
  http.listen(0, '127.0.0.1');
  await once(http, 'listening');
  t.after(() => http.close());
  const addr = http.address();
  assert.ok(addr && typeof addr === 'object');
  const settings = {
    ...env,
    FABRIC_LLM_BASE_URL: 'http://127.0.0.1:' + addr.port + '/v1',
    FABRIC_LLM_API_KEY: 'test-only',
    FABRIC_LLM_MODEL: 'local',
  };
  const cli = async (...args: string[]) =>
    JSON.parse((await exec(bin, ['--home', dir, ...args], { env: settings })).stdout);
  const args = ['generate', 'minutes', 'examples/agents/meeting-session.json'];
  const preview = await cli(...args);
  assert.equal(calls.length, 0);
  const doc = await cli(...args, '--send');
  assert.equal(calls[0].path, '/v1/chat/completions');
  assert.equal(calls[0].key, 'Bearer test-only');
  assert.deepEqual(calls[0].body.messages, preview.messages);
  assert.doesNotMatch(JSON.stringify(doc), /test-only/);
  await assert.rejects(cli('trial', doc.id));
  const suite = join(dir,'checks.json');
  const spec = JSON.parse(read('examples/agents/meeting-checks.json'));
  spec.cases[0].text.any = ['Выбрали','выбрали'];
  writeFileSync(suite, JSON.stringify(spec));
  const trial = await cli('verify', doc.id, suite, '--send');
  assert.equal(trial.usage.tokens,110);
  assert.equal(trial.usage.cost_micros,3);
  assert.equal(trial.usage.model_calls,1);
  assert.equal(trial.cases[0].actual, 'Встреча редакции\nВыбрали макет.');
  await assert.rejects(cli('publish', doc.id, '--approve', trial.approval));
  await cli('publish', doc.id, '--approve', trial.approval, '--review');
  const input = join(dir, 'input.json');
  writeFileSync(input, JSON.stringify({ title: '{{summary}}', notes: 'password=example' }));
  const invoke = () => cli('invoke', 'minutes', input, '--send');
  await assert.rejects(invoke());
  writeFileSync(input, JSON.stringify({ title: '{{summary}}', notes: 'Ждём дату' }));
  settings.FABRIC_LLM_MODEL = 'other';
  await assert.rejects(invoke());
  settings.FABRIC_LLM_MODEL = 'local';
  assert.equal((await invoke()).result, '{{summary}}\nДата открыта.');
  assert.equal(calls.length, 3);
  assert.deepEqual(JSON.parse(calls[2].body.messages[1].content), { notes: 'Ждём дату' });

  // One shared allowance across the selector and the published model step.
  const goal = join(dir, 'goal.json');
  const snapshot = { scope: 'editor', period: 'today', captured_at: new Date().toISOString(),
    complete: true, data: { title: 'Итоги', notes: 'Нужна дата' } };
  const writeGoal = (model_calls: number) => writeFileSync(goal, JSON.stringify({
    agent: 'minutes', version: doc.id, client: 'http', mode: 'auto', objective: 'Use final minutes',
    scope: snapshot.scope, period: snapshot.period, max_age_seconds: 300, allowed: ['first', 'second'],
    sources: [{ id: 'first', priority: 1, note: 'final', snapshot },
      { id: 'second', priority: 1, note: 'draft', snapshot }],
    budget: { steps: 12, seconds: 60, attempts: 1, model_calls },
    check: { expected: 'Итоги\nДата открыта.' },
  }));
  const decision = JSON.stringify({ choice: 'first', observation: 1, evidence: 'final' });
  answers.push(decision, decision, 'Дата открыта.');
  writeGoal(1);
  await assert.rejects(cli('goal', goal));
  assert.equal((await cli('goals'))[0].code, 'no_allowed_action');
  await assert.rejects(cli('goal', goal, '--send'));
  assert.equal((await cli('goals'))[0].code, 'budget_exhausted');
  assert.equal(calls.length, 4);
  writeGoal(2);
  assert.equal((await cli('goal', goal, '--send')).spent.model_calls, 2);
  assert.equal(calls.length, 6);
  assert.doesNotMatch(JSON.stringify(calls[4]), /Нужна дата|Дата открыта/);
  assert.deepEqual(JSON.parse(calls[5].body.messages[1].content), { notes: 'Нужна дата' });

  const triggered = {...JSON.parse(read(goal)), safe_choice: 'first'};
  delete triggered.sources[0].snapshot;
  writeFileSync(goal, JSON.stringify({id: 'inbox', goal: triggered, artifact: {name: 'notes', source: 'first'}}));
  await assert.rejects(cli('add-trigger', goal));
  await assert.rejects(cli('add-trigger', goal, '--allow-choice'));
  await assert.rejects(cli('add-trigger', goal, '--allow-steps', 'different'));
  await cli('add-trigger', goal, '--allow-steps', 'http');
  const emit = (version: string) => {
    writeFileSync(input, JSON.stringify({name: 'notes', version, snapshot}));
    return cli('publish-artifact', input);
  };
  settings.FABRIC_LLM_MODEL = 'changed';
  assert.equal((await emit('one')).events[0].skip, 'client_changed');
  settings.FABRIC_LLM_MODEL = 'local';
  const event = (await emit('two')).events[0];
  answers.push('Дата открыта.');
  await exec(bin, ['--home', dir, 'drain'], {env: settings});
  const result = await cli('goals', event.run);
  assert.equal(result.status, 'succeeded');
  assert.equal(result.spent.model_calls, 1);
  assert.equal(calls.length, 7);
  assert.deepEqual(JSON.parse(calls[6].body.messages[1].content), {notes: 'Нужна дата'});
  const recent = (await cli('agents',doc.id)).runs[0];
  assert.equal(recent.usage.tokens,110);
  answers.push('Перенесли встречу.');
  await assert.rejects(cli('verify',doc.id,suite,'--send'),(e:any)=>e.code===2);
  const checks = (await cli('factory-map')).versions.find((v:any)=>v.version===doc.id).tests;
  assert.equal(checks[0].failures,1);
  assert.equal(checks[0].usage.tokens,110);
  assert.ok(Number.isInteger(checks[0].elapsed_ms));
  assert.deepEqual(checks[1].usage,trial.usage);
});

test('refusals, tool calls and truncated model responses never create drafts', async (t) => {
  const dir = home(t);
  const content = read(sample('plan'));
  const replies = [
    { finish_reason: 'length', message: { content } },
    { finish_reason: 'stop', message: { content, refusal: 'refused' } },
    { finish_reason: 'stop', message: { content, tool_calls: [{ name: 'write' }] } },
  ];
  const http = createServer((req, res) => {
    req.resume();
    res.end(JSON.stringify({ choices: [replies.shift()] }));
  });
  http.listen(0, '127.0.0.1');
  await once(http, 'listening');
  t.after(() => {
    http.close();
  });
  const addr = http.address();
  assert.ok(addr && typeof addr === 'object');
  const settings = {
    ...env,
    FABRIC_LLM_MODEL: 'test',
    FABRIC_LLM_BASE_URL: 'http://127.0.0.1:' + addr.port,
  };
  const generate = () =>
    exec(bin, ['--home', dir, 'generate', 'urgent', sample('session'), '--send'], { env: settings });
  for (let i = 0; i < 3; i++) await assert.rejects(generate(), /Неполный ответ модели/);
  assert.equal(replies.length, 0);
  assert.deepEqual(JSON.parse((await exec(bin, ['--home', dir, 'agents'], { env })).stdout), []);
});

test('reject remote HTTP, embedded credentials and query parameters before sending', async (t) => {
  const dir = home(t);
  for (const base of [
    'http://example.invalid/v1',
    'https://user:pass@example.invalid',
    'https://example.invalid/?key=123',
  ]) {
    await assert.rejects(
      exec(bin, ['--home', dir, 'generate', 'urgent', sample('session')], {
        env: { ...env, FABRIC_LLM_MODEL: 'test', FABRIC_LLM_BASE_URL: base },
      }),
      /Требуется HTTPS/,
    );
  }
});

async function generationFixture(t: TestContext, usage?:object) {
  const dir = home(t);
  const calls: any[] = [];
  const answers: (string | number | Promise<string> | ((data:any)=>string|Promise<string>))[] = [];
  const http = createServer(async (req, res) => {
    let raw = '';
    for await (const chunk of req) raw += chunk;
    calls.push(JSON.parse(raw));
    const answer=answers.shift();
    const content = await (typeof answer==='function'?answer(JSON.parse(calls.at(-1).messages[1].content)):answer);
    if (typeof content !== 'string') {
      res.writeHead(content ?? 500).end();
      return;
    }
    res.end(JSON.stringify({ usage, choices: [{ finish_reason: 'stop', message: { content } }] }));
  });
  http.listen(0, '127.0.0.1');
  await once(http, 'listening');
  t.after(() => { http.close(); });
  const addr = http.address();
  assert.ok(addr && typeof addr === 'object');
  const settings: NodeJS.ProcessEnv = {
    ...env,
    FABRIC_LLM_MODEL: 'test',
    FABRIC_LLM_BASE_URL: 'http://127.0.0.1:' + addr.port + '/v1',
  };
  const cli = async (...args: string[]) =>
    JSON.parse((await exec(bin, ['--home', dir, ...args], { env: settings })).stdout);
  const args = ['generate', 'urgent', sample('session')];
  const send = () => cli(...args, '--send');
  return { calls, answers, settings, cli, args, send, http };
}

async function developmentFixture(t:TestContext,check:string[]=['/bin/cat','index.ts'],exclude:string[]=[],cost_micros?:number,clients?:string,roles:{strong?:string,developer?:string,registry?:string}={}) {
  const { answers, calls, settings } = await generationFixture(t,{
    prompt_tokens:90, prompt_tokens_details:{cached_tokens:30}, completion_tokens:20, total_tokens:110, cost_micros
  });
  const dir = home(t);
  const origin = join(dir, 'project');
  mkdirSync(origin);
  const git = (...args: string[]) => execFileSync('git', args, {cwd:origin,encoding:'utf8',env:settings}).trim();
  Object.assign(settings, {
    HOME:dir, PATH:dir+':'+process.env.PATH, GIT_CONFIG_NOSYSTEM:'1',
    GIT_CONFIG_GLOBAL:join(dir,'gitconfig'), GIT_ALLOW_PROTOCOL:'file:https', GIT_EXEC_PATH:dir,
    FABRIC_MAINTENANCE_FILE:join(dir,'maintenance.json'),
    FABRIC_DEVELOPMENT_FILE:join(dir,'policy.json')
  });
  writeFileSync(settings.GIT_CONFIG_GLOBAL!, `[user]
  name = Test
  email = test@example.invalid
`);
  // Exercise the configured URL without a Git rewrite or network access.
  writeFileSync(join(dir,'git-remote-https'), `#!/bin/sh
set -eu
[ "$2" = https://github.com/example/project.git ] || exit 1
read -r request
[ "$request" = capabilities ] || exit 1
printf 'connect\\n\\n'
read -r request
case "$request" in
  'connect git-upload-pack') service=upload-pack ;;
  'connect git-receive-pack') service=receive-pack ;;
  *) exit 1 ;;
esac
printf '\\n'
unset GIT_DIR GIT_WORK_TREE
exec git "$service" "$HOME/project"
`,{mode:0o755});
  git('init','-q','-b','main');
  writeFileSync(join(origin,'index.ts'),'initial');
  writeFileSync(join(origin,'extra.ts'),'untouched');
  git('add','index.ts','extra.ts');
  git('commit','-qm','Initial');
  writeFileSync(settings.FABRIC_DEVELOPMENT_FILE!, JSON.stringify({
    repository:'example/project',base:'main',paths:['index.ts','extra.ts'],check,exclude,merge:{mode:'local'}
  }));
  writeFileSync(join(dir,'gh'), `#!/usr/bin/env node
const fs=require('node:fs'), {execFileSync}=require('node:child_process');
const args=process.argv.slice(2), i=args.indexOf('--method');
const method=args[i+1], path=args[i+2].replace('repos/example/project/','');
const git=(...args)=>execFileSync('git',args,{cwd:process.env.HOME+'/project',encoding:'utf8'}).trim();
const emit=data=>console.log(JSON.stringify(data));
const file=process.env.HOME+'/pr';
if(path.startsWith('pulls?')) emit([]);
else if(method==='POST' && path==='pulls'){
  const body=JSON.parse(fs.readFileSync(0,'utf8'));
  if(JSON.stringify(body).includes('local-only')) process.exit(1);
  if(fs.existsSync(file+'.advance'))fs.rmSync(file+'.merged',{force:true});
  fs.writeFileSync(file,body.head);emit({number:7});
} else {
  const ref=fs.readFileSync(file,'utf8'), sha=git('rev-parse',ref);
  if(path==='pulls/7') emit({state:'open',head:{ref,sha,repo:{full_name:'example/project'}},
    base:{ref:'main',sha:git('rev-parse','main')},mergeable:true,mergeable_state:'clean',
    merged:fs.existsSync(file+'.merged'),merge_commit_sha:sha});
  else if(path.endsWith('/status')) emit({total_count:0,state:'pending',sha});
  else if(path.includes('/check-runs')){
    fs.appendFileSync(file+'.polls','1');
    const runs=fs.existsSync(file+'.green')?[{name:'build',app:{id:42},head_sha:sha,status:'completed',conclusion:'success'}]:[];
    emit({total_count:runs.length,check_runs:runs});
  }
  else if(method==='PUT' && path==='pulls/7/merge' && JSON.parse(fs.readFileSync(0,'utf8')).sha===sha){
    if(fs.existsSync(file+'.advance'))git('update-ref','refs/heads/main',sha);
    fs.appendFileSync(file+'.writes','1');fs.writeFileSync(file+'.merged',sha);emit({merged:true,sha});
  } else process.exit(1);
}`,{mode:0o755});
  if(clients)Object.assign(settings,{FABRIC_CLIENTS_FILE:clients,
    FABRIC_DEVELOPMENT_HARNESS:['work',roles.strong,roles.developer].filter(Boolean).join(',')});
  if(roles.registry)settings.FABRIC_PROJECTS_FILE=roles.registry;
  if(roles.strong)settings.FABRIC_STRONG_CLIENT=roles.strong;
  if(roles.developer)settings.FABRIC_DEVELOPER_CLIENT=roles.developer;
  const { request, url, dir:db }=await start(t,settings);
  const mcp=(name:string,args:object,development=true)=>JSON.parse(execFileSync(bin,
    ['--home',db,'mcp',...(development?['--development']:[])],{env:settings,encoding:'utf8',
      input:JSON.stringify({jsonrpc:'2.0',id:1,method:'tools/call',params:{name,arguments:args}})+'\n'})).result;
  assert.ok(mcp('factory_list',{},false).isError);
  async function until(id:string,fn:(x:any)=>boolean){
    for(let i=0;i<800;i++){
      const data=await request('api/factories/'+id);
      if(fn(data))return data;
      if(data.state==='paused')assert.fail(JSON.stringify(data.history.slice(-4)));
      await delay(100);
    }
    assert.fail('timeout waiting for '+id);
  }
  return {answers,calls,request,mcp,git,until,db,url,policy:settings.FABRIC_DEVELOPMENT_FILE!,
    enable:(team:string,files=['extra.ts'])=>writeFileSync(settings.FABRIC_MAINTENANCE_FILE!,JSON.stringify({team,files}))};
}

test('emergency stop interrupts native CLI workers across jobs and blocks MCP until manual release',async t=>{
  const dir=home(t), bin=join(dir,'client'), clients=join(dir,'clients.json');
  writeFileSync(bin,`#!/bin/sh
cat >/dev/null
echo $$ >> "$0.pids"
sleep 25
`,{mode:0o700});
  writeFileSync(clients,JSON.stringify({default:'work',clients:{work:{kind:'qwen-code',bin,model:'local',teams:true}}}));
  const {request,mcp,git}=await developmentFixture(t,undefined,[],undefined,clients);
  const api='api/factories', control=api+'/emergency';
  const team=await request(api+'/create',{template:'development',client:'work'});
  const args={team:team.id,message:'check local work'};
  const one=await request(api+'/start',args);
  const two=await request(api+'/start',{...args,message:'other work'});
  const pids=()=>existsSync(bin+'.pids')?read(bin+'.pids').trim().split('\n').map(Number):[];
  for(let n=0;n<200&&pids().length<2;n++)await delay(100);
  assert.equal(pids().length,2);
  await request(control,{blocked:true},403,{origin:'https://other.invalid'});
  const lock=await request(control,{blocked:true});
  assert.equal(lock.paused,2);
  assert.deepEqual(await request(control,{blocked:true}),lock);
  const alive=(pid:number)=>{try{process.kill(pid,0);return true}catch{return false}};
  for(let n=0;n<60&&pids().some(alive);n++)await delay(50);
  assert.ok(!pids().some(alive),'both CLI processes must exit');
  assert.deepEqual(mcp('factory_list',{}).structuredContent.emergency,lock);
  assert.ok(mcp('factory_start',args).isError);
  assert.ok(mcp('factory_emergency',{blocked:false,rev:lock.rev}).isError);
  await request(api+'/start',args,409);
  const paused=await request(api+'/'+one.id);
  assert.equal(paused.state,'paused');
  assert.equal(paused.history.at(-1).kind,'emergency_stop');
  const resume={job:one.id,rev:paused.rev};
  await request(api+'/message',{...resume,message:'try again'},409);
  await request(api+'/resume',resume,409);
  await request(control,{blocked:false,rev:lock.rev-1},409);
  const unlocked=await request(control,{blocked:false,rev:lock.rev});
  assert.equal(unlocked.blocked,false);
  assert.equal((await request(api+'/'+one.id)).state,'paused');
  assert.equal((await request(api+'/resume',resume)).state,'running');
  for(let n=0;n<120&&pids().length===2;n++)await delay(100);
  const second=await request(control,{blocked:true});
  assert.equal(second.paused,1);
  assert.equal((await request(api+'/'+two.id)).state,'paused');
  assert.equal(pids().length,3);
  assert.equal(git('branch','--list','factory/*'),'');
  await request(control,{blocked:false,rev:lock.rev},409);
});

test('R50 Studio and MCP share templates, permissions and project-bound creation without inference',async t=>{
  const {request,mcp,calls,policy}=await developmentFixture(t);
  const api='api/factories', create=api+'/create', preset={template:'development'};
  const config=JSON.parse(read(policy));
  const {templates}=await request(api);
  assert.deepEqual(templates,mcp('factory_list',{}).structuredContent.templates);
  assert.equal(templates.blocked,null);
  assert.deepEqual(templates.items.map((v:any)=>v.id),['development','documentation']);
  for(const item of templates.items){
    for(const field of ['title','description','example','result'])assert.ok(item[field].trim());
    for(const role of Object.keys(item.roles)){
      const tools=item.setups[role].tools;
      assert.ok(tools.includes('read_file'));
      assert.equal(tools.includes('edit')||tools.includes('write_file'),role==='developer');
    }
  }
  await request(create,{template:'private'},422);
  await request(create,{...preset,message:'override'},400);
  await request(create,{...preset,agent:'other'},400);
  writeFileSync(policy,JSON.stringify({...config,check:['/nonexistent/check']}));
  assert.match((await request(api)).templates.blocked,/проверки/);
  await request(create,preset,400);
  writeFileSync(policy,JSON.stringify({...config,check_inputs:['/nonexistent/input']}));
  assert.match((await request(api)).templates.blocked,/check_inputs/);
  await request(create,preset,400);
  writeFileSync(policy,JSON.stringify(config));
  const first=await request(create,preset);
  assert.deepEqual(first.roles,templates.items[0].roles);
  assert.deepEqual(first.setups,templates.items[0].setups);
  await request(create,preset,409);
  const occupied=await request(api);
  assert.deepEqual(occupied.templates.items,templates.items);
  assert.match(occupied.templates.blocked,/уже есть/);
  writeFileSync(policy,JSON.stringify({...config,repository:'other/project',base:'stable',merge:{mode:'github',timeout_seconds:120,required:[{name:'build',app_id:42}]}}));
  const second=mcp('factory_create',preset).structuredContent;
  assert.deepEqual(second.roles,first.roles);
  assert.deepEqual([second.repository,second.base],['other/project','stable']);
  assert.notEqual(second.id,first.id);
  const {teams,target}=await request(api);
  assert.equal(target.merge.mode,'github');
  assert.equal(teams.length,2);
  assert.ok(teams.every((x:any)=>x.jobs.length===0));
  assert.equal(calls.length,0);
});

test('R50 missing profiles and invalid extensions preserve the public catalog and deny hidden IDs',async t=>{
  const api='api/factories', dir=home(t), file=join(dir,'templates.json'), policy=join(dir,'project.json');
  const {request}=await start(t);
  const common=(await request(api)).templates;
  assert.match(common.blocked,/FABRIC_DEVELOPMENT_FILE/);
  assert.equal(common.items.length,2);
  writeFileSync(policy,JSON.stringify({repository:'other/project',base:'main',paths:['src/'],check:['/bin/cat'],merge:{mode:'local'}}));
  const config={...env,FABRIC_DEVELOPMENT_FILE:policy,FABRIC_TEMPLATES_FILE:file};
  const missing=await start(t,config);
  assert.match((await missing.request(api)).templates.blocked,/профиль/);
  await missing.request(api+'/create',{template:'development'},400);
  const extra={...common.items[0],id:'private',title:'Private team'};
  writeFileSync(file,JSON.stringify([extra]));
  const local=await start(t,{...config,FABRIC_LLM_MODEL:'test',FABRIC_LLM_BASE_URL:'http://127.0.0.1:1/v1'});
  assert.deepEqual((await local.request(api)).templates.items.at(-1),extra);
  assert.deepEqual((await request(api)).templates.items,common.items);
  writeFileSync(file,JSON.stringify([extra,{...extra,id:'broken',description:'  '}]));
  const restricted=(await local.request(api)).templates;
  assert.match(restricted.warning,/FABRIC_TEMPLATES_FILE/);
  assert.deepEqual(restricted.items,common.items);
  await local.request(api+'/create',{template:'private'},422);
  const team=await local.request(api+'/create',{template:'documentation'});
  assert.deepEqual(team.roles,common.items[1].roles);
});

test('protected optional context keeps the assignment and empty work returns to the lead once',async t=>{
  const {answers,calls,request,until,git}=await developmentFixture(t,undefined,['untouched']);
  const plan={criteria:['fixed'],files:['index.ts']};
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    plan,{files:['extra.ts','outside.ts']},{ready:true},plan,
    {summary:'edit',edits:[{path:'index.ts',old:'initial',new:'fixed'}]},pass,pass
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index'});
  const done=await until(job.id,j=>j.state==='merged');
  const steps=calls.slice(1).map(call=>JSON.parse(call.messages[1].content));
  assert.deepEqual(steps.map(s=>s.specialist),['lead','developer','developer','lead','developer','tester','critic']);
  assert.deepEqual(steps[2].context.files,{'index.ts':'initial'});
  assert.ok(!JSON.stringify([calls,done.history]).includes('untouched'));
  assert.ok(!JSON.stringify([calls,done.history]).includes('extra.ts'));
  assert.ok(!JSON.stringify([calls,done.history]).includes('outside.ts'));
  assert.equal(done.history.filter((e:any)=>e.kind==='empty_patch').length,1);
  assert.ok(!done.history.some((e:any)=>e.kind==='rework'));
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
  assert.equal(git('show',done.merged+':extra.ts'),'untouched');
});

test('repeated empty work gets a specialist recommendation and still requires acceptance',async t=>{
  const {answers,request,until,git}=await developmentFixture(t);
  const plan={criteria:['fixed'],files:['index.ts']};
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    plan,{ready:true},plan,{ready:true},
    {strategy:'diagnose',approach:'trace entry point',question:'what was missed?'},
    {finding:'unchanged value',recommendation:'edit index',verification:'assert fixed'},
    {summary:'edit',edits:[{path:'index.ts',old:'initial',new:'fixed'}]},pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index'});
  const done=await until(job.id,j=>j.state==='merged');
  assert.equal(done.iteration,3);
  assert.equal(done.history.filter((e:any)=>e.kind==='specialist_advice').length,1);
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
  assert.equal(answers.length,0);
});

test('repeated empty work pauses before publication and a clarification refreshes an untouched base',async t=>{
  const {answers,request,until,git}=await developmentFixture(t);
  const plan={criteria:['fixed'],files:['index.ts']};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    plan,{ready:true},plan,{ready:true},{question:'Hold'}
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index',adaptive_recovery:false});
  const paused=await until(job.id,j=>j.state==='paused');
  assert.equal(paused.iteration,2);
  assert.ok(!paused.pr);
  assert.match(paused.history.at(-1).text,/повторно не внесли/);
  git('commit','--allow-empty','-qm','Project update');
  await request('api/factories/message',{job:job.id,rev:paused.rev,message:'use current project'});
  const updated=await until(job.id,j=>j.state==='paused');
  assert.equal(updated.base,git('rev-parse','main'));
  assert.equal(updated.tree,updated.base);
  assert.notEqual(updated.base,paused.base);
});

test('baseline failure on the original tree never replaces post-change testing',async t=>{
  const evidence='FAIL add(2,3): expected 5, got -1';
  const {answers,calls,request,until,git}=await developmentFixture(t,[process.execPath,'-e',`
    const text=require("node:fs").readFileSync("index.ts","utf8");
    if(text==="initial"){
      console.log("${evidence}");
      process.exit(1);
    }
    console.log("checked "+text);
  `]);
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fixed'],files:['index.ts'],reproduce:true},
    {reproduced:true,related:true,evidence},
    {summary:'edit',edits:[{path:'index.ts',old:'initial',new:'fixed'}]},
    pass,pass
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix add(2,3) returning -1'});
  const done=await until(job.id,j=>j.state==='merged');
  const steps=calls.slice(1).map(call=>JSON.parse(call.messages[1].content));
  assert.deepEqual(steps.map(step=>step.specialist),['lead','tester#baseline','developer','tester','critic']);
  assert.equal(steps[1].context.check_exit,1);
  assert.equal(steps[1].context.check_output.trim(),evidence);
  const live=await request('api/factories/'+job.id+'/live');
  const checks=live.usage.ops.filter((op:any)=>op.name==='check');
  assert.deepEqual(checks.map((op:any)=>[op.role,op.ok]),[['tester#baseline',false],['check#project',true]]);
  assert.equal(checks[0].error,'Входная проверка не пройдена');
  assert.match(steps[2].context.baseline,/дефект воспроизведён/);
  assert.ok(!JSON.stringify([steps[2],done.history]).includes(evidence));
  assert.equal(steps[3].context.check_exit,0);
  assert.equal(steps[3].context.check_output.trim(),'checked fixed');
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
});

test('multiple developers share a single acceptance test unless the lead requests separate checks',async t=>{
  const {answers,calls,request,until}=await developmentFixture(t);
  const files=['index.ts','extra.ts'];
  const edit=(d:any)=>{
    const first=d.specialist==='developer#1';
    return JSON.stringify({summary:'edit',edits:[{path:files[first?0:1],old:first?'initial':'untouched',new:'reviewed'}]});
  };
  const pass=JSON.stringify({verdicts:[true,true],reason:'ok'});
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}),
    JSON.stringify({criteria:['first','second'],files,parts:files.map(x=>[x])}),edit,edit,pass,pass);
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'update both files'});
  await until(j.id,j=>j.state==='merged');
  const steps=calls.slice(1).map(call=>JSON.parse(call.messages[1].content));
  assert.deepEqual(steps.map(d=>d.specialist).slice(3),['tester','critic']);
  for(const path of files)assert.ok(steps[3].context.patch.includes(path));
  assert.deepEqual(steps[3].task.criteria,['first','second']);
});

test('parallel tests and independent reviews all have to finish before publishing',async t=>{
  const {answers,request,until,url}=await developmentFixture(t);
  await request('api/factories/watch/events',undefined,403,{origin:'https://other.invalid'});
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review',auditor:'audit'}}));
  const team=await request('api/factories/create',{message:'build a software team'});
  const files=['index.ts','extra.ts'];
  answers.push(JSON.stringify({criteria:['first','second'],files,parts:files.map(x=>[x]),parallel_tests:true}));
  const edit=(d:any)=>{const first=d.specialist==='developer#1';return JSON.stringify({summary:'edit',edits:[{path:files[first?0:1],old:first?'initial':'untouched',new:'reviewed'}]})};
  const pass=JSON.stringify({verdicts:[true,true],reason:'ok'});
  const stops=['tester#1','critic'].map(key=>{
    let release!:()=>void;
    const gate=new Promise<void>(r=>{release=r});
    t.after(release);
    return {release,cb:async(d:any)=>{if(d.specialist===key)await gate;return pass}};
  });
  answers.push(edit,edit,stops[0].cb,stops[0].cb,stops[1].cb,stops[1].cb);
  // Time the job notification independently of team creation.
  const stream=await fetch(url+'api/factories/watch/events',{signal:AbortSignal.timeout(10000)});
  assert.match(stream.headers.get('content-type')!,/text\/event-stream/);
  const reader=stream.body!.getReader();
  t.after(()=>reader.cancel().catch(()=>{}));
  const j=await request('api/factories/start',{team:team.id,message:'local-only work',category:'feature'});
  const notice=await reader.read();
  assert.match(new TextDecoder().decode(notice.value),/^data: ?refresh\n\n$/);
  await reader.cancel();
  for(const [i,stage] of ['test','critic'].entries()){
    const x=await until(j.id,j=>j.stage===stage&&j.workers?.[stage]?.some((w:any)=>w.status==='passed')&&j.workers[stage].some((w:any)=>w.status==='running'));
    assert.equal(x.pr,null);
    assert.deepEqual(x.workers.check.map((w:any)=>w.status),['passed','passed']);
    assert.equal(x.workers[stage].length,2);
    stops[i].release();
  }
  const done=await until(j.id,j=>j.state==='merged');
  assert.deepEqual(done.timeline[0].kind,'start');
  assert.equal(done.timeline.at(-1).state,'merged');
  const usage=await request('api/factories/'+j.id+'/usage');
  const report=await request('api/factories/'+team.id+'/analytics');
  assert.deepEqual(report.jobs,[usage]);
  assert.equal(usage.partial,false);
  assert.ok(usage.ops.some((o:any)=>o.name==='github' && o.role==='github'));
  assert.equal(usage.category,'feature');
  assert.ok(usage.version && usage.started && usage.last);
  assert.equal(usage.ops.length,done.timeline.flatMap((f:any)=>f.operations).length);
  assert.ok(usage.ops.every((o:any)=>o.seq && !o.rework));
  assert.ok(usage.ops.filter((o:any)=>o.name==='model').every((o:any)=>
    o.input_tokens===90 && o.cached_tokens===30 && o.output_tokens===20 && o.tokens===110));
  assert.doesNotMatch(JSON.stringify(report),/local-only work|index\.ts|extra\.ts|reviewed/);
  await request('api/factories/'+team.id+'/analytics',undefined,403,{origin:'https://other.invalid'});
  assert.ok(done.timeline.every((e:any,i:number)=>!i||done.timeline[i-1].seq<e.seq));
  assert.ok(done.timeline.some((e:any)=>e.running.length===2));
  const ops=done.timeline.flatMap((e:any)=>e.operations);
  assert.ok(ops.some((op:any)=>op.role==='developer#1'&&op.name==='model'&&op.cost_micros===null));
  assert.ok(ops.some((op:any)=>op.name==='check'&&op.ok&&op.elapsed_us>=0));
  for(const stage of ['test','critic']){
    assert.ok(done.timeline.some((e:any)=>e.stage===stage&&
      e.workers[stage]?.some((w:any)=>w.status==='passed')&&e.workers[stage].some((w:any)=>w.status==='running')));
  }
  assert.ok(!JSON.stringify(done.timeline).includes('local-only work'));
  for(const stage of ['check','test','critic'])assert.deepEqual(done.workers[stage].map((w:any)=>w.status),['passed','passed']);
});

test('stopping an in-flight batch discards late results and cannot publish',async t=>{
  const {answers,request,git,until,calls}=await developmentFixture(t);
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const team=await request('api/factories/create',{message:'build a software team'});
  const files=['index.ts','extra.ts'];
  let release!:()=>void;
  const barrier=new Promise<void>(resolve=>{release=resolve});
  const delayed=async()=>{
    await barrier;
    return JSON.stringify({ready:true});
  };
  answers.push(JSON.stringify({criteria:['one'],files,parts:files.map(path=>[path])}),delayed,delayed);
  const job=await request('api/factories/start',{team:team.id,message:'change'});
  const running=await until(job.id,j=>j.adaptation.running?.length===2&&calls.length===4);
  const stopped=await request('api/factories/stop',{job:job.id,rev:running.rev});
  release();
  answers.push(JSON.stringify({question:'hold'}));
  const next=await request('api/factories/start',{team:team.id,message:'another'});
  await until(next.id,j=>j.state==='paused');
  assert.equal(stopped.state,'stopped');
  assert.deepEqual(stopped.adaptation.running,[]);
  assert.deepEqual(await request('api/factories/'+job.id),stopped);
  const usage=await request('api/factories/'+job.id+'/usage');
  assert.equal(usage.ops.filter((o:any)=>o.seq===null).length,2);
  assert.equal(usage.ops.length,3);
  assert.equal(git('branch','--list','factory/'+job.id),'');
});

test('maintenance evaluates only aggregate signals while the source job continues and keeps its reviewed commit local',async t=>{
  const {answers,request,git,until,enable,db}=await developmentFixture(t);
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const team=await request('api/factories/create',{message:'build a software team'});
  enable(team.id);
  let release!:()=>void;
  const barrier=new Promise<void>(resolve=>{release=resolve});
  let attempts=0;
  const assessments:any[]=[];
  const answer=async(data:any)=>{
    if(data.factory_source){
      assessments.push(data);
      await barrier;
      return JSON.stringify({improve:true,reason:'narrow fix',objective:'improve extra.ts'});
    }
    const main=data.task.owner_messages[0]==='local-only task';
    const path=main?'index.ts':'extra.ts';
    if(data.specialist==='lead')return JSON.stringify({criteria:['one'],files:[path]});
    if(data.specialist.startsWith('developer')){
      const old=main?(++attempts<=2?'missing':'initial'):'untouched';
      return JSON.stringify({summary:'done',edits:[{path,old,new:'fixed'}]});
    }
    return JSON.stringify({verdicts:[true],reason:'ok'});
  };
  answers.push(...Array(16).fill(answer));
  const job=await request('api/factories/start',{team:team.id,message:'local-only task'});
  const done=await until(job.id,j=>j.state==='merged');
  const list=(await request('api/factories')).teams[0];
  assert.equal(list.jobs.length,1);
  assert.equal(list.improvements.length,1);
  const background=list.improvements[0];
  assert.equal(background.stage,'assess');
  assert.equal(assessments.length,1);
  assert.equal(assessments[0].metrics.setbacks,2);
  assert.deepEqual(assessments[0].factory_source,{'extra.ts':'untouched'});
  assert.ok(!JSON.stringify(assessments).includes('local-only'));
  release();
  const ready=await until(background.id,j=>j.state==='ready');
  assert.equal(ready.improvement.source,job.id);
  assert.match(ready.patch,/\+fixed/);
  assert.ok(!JSON.stringify(ready).includes('local-only'));
  assert.equal(git('show',done.merged+':extra.ts'),'untouched');
  assert.equal(git('branch','--list','factory/'+ready.id),'');
  const local=(...args:string[])=>execFileSync('git',args,{cwd:join(db,'development',ready.id),encoding:'utf8'}).trim();
  assert.equal(local('show','improvement:extra.ts'),'fixed');
  assert.equal(local('show','improvement:index.ts'),'initial');
  assert.equal(local('rev-parse','improvement'),ready.head);
  await request('api/factories/resume',{job:ready.id,rev:ready.rev},409);
});

test('factory keeps a connected assignment together across switches and setbacks',async t=>{
  const {answers,calls,request,git,until,policy}=await developmentFixture(t);
  const files=['index.ts','extra.ts'];
  const additional=['types.ts','module.ts','tests.ts'];
  writeFileSync(policy,JSON.stringify({...JSON.parse(readFileSync(policy,'utf8')),paths:[...files,...additional]}));
  const pass={verdicts:[true],reason:'ok'};
  const bad={summary:'missing',edits:[{path:'index.ts',old:'missing',new:'one'}]};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['both'],files,split:true},...additional.map(path=>({files:[path]})),
    bad,bad,{summary:'both',edits:[{path:'index.ts',old:'initial',new:'one'},{path:'extra.ts',old:'untouched',new:'two'}]},
    pass,pass
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'update related files'});
  const done=await until(j.id,j=>j.state==='merged');
  const devs=calls.map(c=>JSON.parse(c.messages[1].content)).filter(d=>d.specialist?.startsWith('developer'));
  assert.equal(devs.length,6);
  for(const [i,d] of devs.entries()){
    assert.deepEqual(Object.keys(d.context.files).sort(),[...files,...additional.slice(0,i)].sort());
  }
  assert.equal(done.history.filter((e:any)=>e.text==='Уточнил набор файлов.').length,2);
  assert.equal(done.history.filter((e:any)=>e.text==='Зафиксировал общий набор файлов для разработчика.').length,1);
  assert.deepEqual(done.adaptation.parts,[]);
  assert.ok(devs.every(d=>d.specialist==='developer'));
  assert.equal(git('show',done.merged+':index.ts'),'one');
  assert.equal(git('show',done.merged+':extra.ts'),'two');
  assert.equal(answers.length,0);
});

test('factory rejects reordered and partial file requests without counting context switches',async t=>{
  const {answers,calls,request,until,git}=await developmentFixture(t);
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['update index'],files:['index.ts','extra.ts']},
    {files:['extra.ts','index.ts']},{files:['index.ts']},
    {strategy:'compare',approach:'reuse the existing files',question:'which file needs changes?'},
    {finding:'extra.ts is optional',recommendation:'edit index directly',verification:'check the new value'},
    {summary:'fixed',edits:[{path:'index.ts',old:'initial',new:'fixed'}]},pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update index'});
  const done=await until(job.id,j=>j.state==='merged');
  const repeats=done.history.filter((e:any)=>e.kind==='retry'&&e.text.includes('Повторный запрос тех же файлов'));
  assert.equal(repeats.length,2);
  assert.ok(repeats.every((e:any)=>e.repeated_files));
  assert.equal(done.adaptive_recovery,true);
  const data=calls.map(c=>JSON.parse(c.messages[1].content));
  assert.deepEqual(data.slice(4,7).map(d=>d.specialist),['lead','advisor#recovery','developer']);
  assert.equal(data[5].context.strategy,'compare');
  assert.equal(data[5].context.question,'which file needs changes?');
  assert.match(JSON.stringify(data[6]),/reuse the existing files.*edit index directly.*check the new value/);
  assert.equal(done.history.filter((e:any)=>e.kind==='specialist_advice').length,1);
  assert.ok(!done.history.some((e:any)=>e.text==='Уточнил набор файлов.'));
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
  assert.equal(answers.length,0);
});

test('factory asks a focused owner question instead of buying another attempt',async t=>{
  const {answers,calls,request,mcp,until}=await developmentFixture(t);
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['update index'],files:['index.ts']},
    {files:['index.ts']},{files:['index.ts']},
    {strategy:'owner',question:'Which value is authoritative?'},
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update index'});
  const paused=await until(job.id,j=>j.state==='paused');
  assert.equal(paused.history.at(-1).kind,'advisory_question');
  assert.equal(paused.history.at(-1).text,'Which value is authoritative?');
  assert.equal(paused.needs_clarification,true);
  assert.equal(paused.returns_used,0);
  assert.ok(mcp('factory_resume',{job:job.id,rev:paused.rev}).isError);
  assert.equal(calls.length,5);
});

test('one developer retains the whole patch across review and recovery',async t=>{
  const {answers,calls,request,git,until,policy}=await developmentFixture(t);
  const files=['index.ts','tests/index.test.ts','docs/guide.md'];
  writeFileSync(policy,JSON.stringify({...JSON.parse(readFileSync(policy,'utf8')),paths:files}));
  const pass={verdicts:[true],reason:'ok'};
  const draft={summary:'draft',edits:files.map((path,i)=>({path,old:i?'':'initial',new:'draft'}))};
  const bad={summary:'bad',edits:[{path:files[0],old:'missing',new:'fixed'}]};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['all'],files,split:true},draft,{verdicts:[false],reason:'revise all'},
    {instructions:'keep all edits together'},bad,bad,
    {strategy:'assign',assignments:[{role:'developer',slot:2,files,instructions:'revise all',reason:'retry'}]},
    {summary:'finish',edits:files.map(path=>({path,old:'draft',new:'final'}))},pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update code, tests and docs'});
  const done=await until(job.id,j=>j.state==='merged');
  const data=calls.map(c=>JSON.parse(c.messages[1].content));
  assert.deepEqual(data.slice(4,6).map(d=>d.specialist),['lead','developer']);
  assert.match(data[4].context.feedback,/revise all/);
  for(const path of files)assert.ok(data[4].context.patch.includes(path));
  assert.match(data[5].context.feedback,/keep all edits together/);
  const pos=done.timeline.findIndex((f:any)=>f.kind==='rework');
  assert.deepEqual(done.timeline[pos].rework_to,['lead']);
  assert.equal(done.timeline[pos+1].workers.revision[0].key,'lead');
  assert.equal(done.timeline[pos+2].kind,'handoff');
  const recovery=data.find(d=>d.assignment);
  assert.deepEqual(recovery.files,Object.fromEntries(files.map(path=>[path,'draft'])));
  const reviews=data.filter(d=>['tester','critic'].includes(d.specialist));
  assert.deepEqual(reviews.map(d=>d.specialist),['tester','tester','critic']);
  for(const file of files){
    for(const review of reviews)assert.ok(review.context.patch.includes(file));
    assert.equal(git('show',done.merged+':'+file),'final');
  }
  assert.ok(done.timeline.every((f:any)=>f.parts===0));
  const workers=done.timeline.flatMap((f:any)=>f.workers.recovery??[]).filter((w:any)=>w.key.startsWith('developer'));
  assert.deepEqual([...new Set(workers.map((w:any)=>w.key))],['developer']);
  assert.equal(answers.length,0);
});

test('return budget asks the owner before the next lead call and resumes the saved patch',async t=>{
  const {answers,calls,request,mcp,until,git}=await developmentFixture(t);
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['value'],files:['index.ts']},
    {summary:'draft',edits:[{path:'index.ts',old:'initial',new:'draft'}]},
    {verdicts:[false],reason:'ambiguous value'},
    {instructions:'use the agreed value'},
    {summary:'fixed',edits:[{path:'index.ts',old:'draft',new:'final'}]},pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update value',return_limit:1});
  const paused=await until(job.id,j=>j.state==='paused');
  assert.equal(paused.needs_clarification,true);
  assert.equal(paused.returns_used,1);
  assert.match(paused.history.at(-1).text,/ambiguous value/);
  const body={job:job.id,rev:paused.rev};
  assert.ok(mcp('factory_resume',body).isError);
  assert.equal(calls.length,4);
  const resumed=await request('api/factories/resume',{...body,message:'use final',return_limit:5});
  assert.equal(resumed.return_limit,5);
  assert.equal(resumed.returns_used,0);
  const done=await until(job.id,j=>j.state==='merged');
  assert.equal(git('show',done.merged+':index.ts'),'final');
  assert.match(calls[4].messages[1].content,/use final/);
  assert.equal(answers.length,0);
});

test('rework waits for lead instructions through a failed response and a clarification',async t=>{
  const {answers,calls,request,until}=await developmentFixture(t);
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['value'],files:['index.ts']},
    {summary:'draft',edits:[{path:'index.ts',old:'initial',new:'draft'}]},
    {verdicts:[false],reason:'ambiguous value'},
    {instructions:' '},{question:'Which value?'},
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update value'});
  const paused=await until(job.id,j=>j.state==='paused');
  assert.deepEqual(calls.slice(3).map(c=>JSON.parse(c.messages[1].content).specialist),['tester','lead','lead']);
  assert.equal(paused.history.at(-1).text,'Which value?');
  assert.equal(paused.workers.revision[0].status,'waiting');
  assert.equal(paused.iteration,1);
  assert.equal(answers.length,0);
});

test('oversized requested context goes to the lead without splitting a solo task',async t=>{
  const {answers,calls,request,git,until}=await developmentFixture(t,[process.execPath,'-e',
    'if(!require("node:fs").readFileSync("extra.ts","utf8").startsWith("verified")) process.exit(1)']);
  const root=git('rev-parse','--show-toplevel');
  writeFileSync(join(root,'index.ts'),'// source line\n'.repeat(5000));
  writeFileSync(join(root,'extra.ts'),'draft\n'+'// detail\n'.repeat(5500));
  git('commit','-qam','Prepare context');
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['update extra'],files:['index.ts']},{files:['index.ts','extra.ts']},
    {strategy:'assign',assignments:[{role:'developer',slot:1,files:['extra.ts'],instructions:'fix draft',reason:'targeted edit'}]},
    {summary:'fixed',edits:[{path:'extra.ts',old:'draft',new:'verified'}]},pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update extra'});
  const done=await until(job.id,j=>j.state==='merged');
  const data=calls.map(c=>JSON.parse(c.messages[1].content));
  const lead=data.find(d=>d.max_assignment_bytes);
  assert.ok(lead.file_bytes['index.ts']+lead.file_bytes['extra.ts']>lead.max_assignment_bytes);
  assert.deepEqual(data.filter(d=>d.assignment).map(d=>Object.keys(d.files)),[['extra.ts']]);
  assert.ok(done.timeline.every((f:any)=>f.parts===0));
  assert.ok(git('show',done.merged+':extra.ts').startsWith('verified'));
  assert.equal(answers.length,0);
});

test('factory retries only the failed multi-file assignment and preserves two siblings',async t=>{
  const {answers,calls,request,git,until,policy}=await developmentFixture(t);
  const files=['index.ts','module.ts','tests.ts','types.ts','extra.ts'];
  writeFileSync(policy,JSON.stringify({...JSON.parse(readFileSync(policy,'utf8')),paths:files}));
  const parts=[[files[0]],files.slice(1,4),[files[4]]];
  const pass={verdicts:[true],reason:'ok'};
  const edit=(path:string,old:string)=>({summary:path,edits:[{path,old,new:'fixed'}]});
  const reply=(d:any)=>JSON.stringify(d.specialist==='developer#1'?edit('index.ts','initial'):
    d.specialist==='developer#3'?edit('extra.ts','untouched'):edit('module.ts','absent'));
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}),
    JSON.stringify({criteria:['all'],files,parts}),reply,reply,reply,
    ...[edit('module.ts',''),pass,pass].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'update independent components'});
  const done=await until(j.id,j=>j.state==='merged');
  const devs=calls.map(c=>JSON.parse(c.messages[1].content)).filter(d=>d.specialist?.startsWith('developer'));
  assert.deepEqual(devs.map(d=>d.specialist).sort(),['developer#1','developer#2','developer#2','developer#3']);
  assert.deepEqual(devs.at(-1).context.assignment.your_files,parts[1]);
  for(const path of ['index.ts','extra.ts','module.ts'])assert.equal(git('show',done.merged+':'+path),'fixed');
  assert.equal(answers.length,0);
});

test('a located check failure retries the owner, then checks the entire patch again',async t=>{
  const {answers,calls,request,until,git}=await developmentFixture(t,[process.execPath,'-e',`
    const read=path=>require("node:fs").readFileSync(path,"utf8");
    if(read("extra.ts")!=="fixed"){
      console.log("extra.ts(2,3): error TS2322: bad value");
      process.exit(1);
    }
    if(read("index.ts")!=="kept")process.exit(2);
    console.log("both checked");
  `]);
  const files=['index.ts','extra.ts'];
  const edit=(path:string,old:string,value:string)=>({summary:path,edits:[{path,old,new:value}]});
  const reply=(d:any)=>JSON.stringify(d.specialist==='developer#1'
    ?edit('index.ts','initial','kept'):edit('extra.ts','untouched','broken'));
  const pass={verdicts:[true],reason:'ok'};
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}),
    JSON.stringify({criteria:['both'],files,parts:files.map(path=>[path])}),reply,reply,
    ...[{instructions:'fix TS2322 in extra.ts'},edit('extra.ts','broken','fixed'),pass,pass].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update both'});
  const done=await until(job.id,j=>j.state==='merged');
  const steps=calls.slice(1).map(c=>JSON.parse(c.messages[1].content));
  assert.deepEqual(steps.slice(1,3).map(d=>d.specialist).sort(),['developer#1','developer#2']);
  assert.deepEqual(steps.slice(3).map(d=>d.specialist),['lead','developer#2','tester','critic']);
  assert.match(steps[3].context.feedback,/TS2322/);
  assert.deepEqual(steps[3].context.completed_parts,[1]);
  assert.match(steps[4].context.feedback,/fix TS2322/);
  assert.match(steps[5].context.check_output,/both checked/);
  assert.equal(git('show',done.merged+':index.ts'),'kept');
  assert.equal(git('show',done.merged+':extra.ts'),'fixed');
  assert.equal(answers.length,0);
});

test('factory limits a handoff to the requested file and keeps unrelated teams isolated',async t=>{
  const {answers,calls,request,mcp,git,until,policy}=await developmentFixture(t);
  const pass={verdicts:[true],reason:'ok'};
  const edit=(path:string,old:string,value:string)=>({summary:path,edits:[{path,old,new:value}]});
  const plan={criteria:['new value'],files:['index.ts','extra.ts'],parts:[['index.ts'],['extra.ts']]};
  const teamDef={title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}};
  answers.push(...[
    teamDef,plan,
  ].map(x=>JSON.stringify(x)));
  let release!:()=>void;
  const barrier = new Promise<void>(resolve=>{release=resolve});
  const concurrent=async (data:any)=>{
    if(data.specialist==='developer#1'){
      await barrier;
      return JSON.stringify(edit('extra.ts','untouched','forbidden'));
    }
    return JSON.stringify(edit('extra.ts','untouched','second'));
  };
  answers.push(concurrent,concurrent,...[
    {strategy:'assign',assignments:[{role:'developer',slot:3,files:['index.ts'],instructions:'Replace initial in index.ts only',reason:'previous edit crossed scope'}]},
    edit('index.ts','initial','first'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=mcp('factory_start',{team:team.id,message:'local-only change'}).structuredContent;
  const partial=await until(job.id,j=>j.adaptation.completed?.includes(1)&&j.adaptation.running?.includes(0));
  assert.deepEqual(partial.adaptation.completed,[1]);
  assert.deepEqual(partial.history.find((e:any)=>e.parts).parts,partial.adaptation.parts);
  release();
  const done=await until(job.id,j=>j.state==='merged');
  assert.deepEqual(done.adaptation.completed,[1,0]);
  const replacement=calls.map(c=>JSON.parse(c.messages[1].content)).find(d=>d.assignment?.slot===3);
  assert.deepEqual(Object.keys(replacement.files),['index.ts']);
  assert.equal(replacement.assignment.instructions,'Replace initial in index.ts only');
  assert.ok(done.timeline.some((e:any)=>e.kind==='retry'&&e.stage==='develop'));
  assert.ok(done.timeline.some((e:any)=>e.kind==='handoff'&&e.workers.recovery.some((w:any)=>w.key==='developer#3'&&w.status==='running')));
  assert.equal(calls.filter(c=>JSON.parse(c.messages[1].content).specialist==='developer#2').length,1);
  assert.equal(git('show',done.merged+':index.ts'),'first');
  assert.equal(git('show',done.merged+':extra.ts'),'second');
  assert.deepEqual(done.adaptation.parts,[['index.ts'],['extra.ts']]);
  assert.equal(done.adaptation.current,2);
  assert.equal(done.adaptation.setbacks,1);
  assert.ok(done.history.some((e:any)=>e.role==='developer#2'));
  assert.equal(answers.length,0);
  answers.push(...[teamDef,{question:'Hold'}].map(x=>JSON.stringify(x)));
  const original=read(policy);
  writeFileSync(policy,JSON.stringify({...JSON.parse(original),base:'release'}));
  git('branch','release');
  const another=await request('api/factories/create',{message:'another software team'});
  const other=await request('api/factories/start',{team:another.id,message:'different'});
  await until(other.id,j=>j.state==='paused');
  writeFileSync(policy,original);
  const teams=(await request('api/factories')).teams;
  const originTeam=teams.find(t=>t.id===team.id);
  assert.equal(originTeam.jobs.length,1);
  assert.deepEqual(originTeam.experience.learned,[]);
  assert.equal(teams.find(t=>t.id===another.id).experience.learned.length,0);
  answers.push(JSON.stringify(plan),JSON.stringify({ready:true}));
  const next=await request('api/factories/start',{team:team.id,message:'new'});
  const split=await until(next.id,j=>j.stage==='develop');
  assert.equal(split.adaptation.setbacks,0);
  assert.ok(!split.timeline.some((e:any)=>e.kind==='experience'&&e.stage==='develop'));
  assert.equal(split.adaptation.parts.length,2);
  assert.equal(split.adaptation.current,0);
  assert.ok(!JSON.stringify(calls.at(-1)).includes('local-only change'));
  await request('api/factories/stop',{job:next.id,rev:split.rev});
});

test('an unchanged rejected tree returns to the lead with evidence before another review',async t=>{
  const {answers,calls,request,git,until}=await developmentFixture(t);
  const pass={verdicts:[true],reason:'accepted'};
  const files=['index.ts','extra.ts'];
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['both updated'],files,parts:files.map(f=>[f])},
  ].map(x=>JSON.stringify(x)));
  const part=(data:any)=>JSON.stringify(data.specialist==='developer#1'?
    {summary:'first',edits:[{path:'index.ts',old:'initial',new:'one'}]}:{ready:true});
  answers.push(part,part,...[
    {verdicts:[false],reason:'missing update'},
    {instructions:'complete the second file'},
    {ready:true},{ready:true},
    {criteria:['both updated'],files,split:false},
    {ready:true,summary:'second',edits:[{path:'extra.ts',old:'untouched',new:'two'}]},
    pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update both files'});
  const done=await until(job.id,j=>j.state==='merged');
  assert.ok(JSON.stringify(calls[8]).includes('Без правок extra.ts'));
  assert.ok(JSON.stringify(calls[8]).includes('missing update'));
  assert.ok(JSON.stringify(calls[9]).includes('missing update'));
  assert.deepEqual(done.adaptation.parts,[]);
  assert.equal(git('show',done.merged+':index.ts'),'one');
  assert.equal(git('show',done.merged+':extra.ts'),'two');
  assert.equal(answers.length,0);
});

for(const mode of ['local','manual'])test('three concurrent jobs review once each on the latest branch with '+mode+' merge and consistent Live measurements',async t=>{
  const {answers,request,until,git,policy,calls}=await developmentFixture(t);
  const files=['index.ts','extra.ts','third.ts'];
  writeFileSync(join(git('rev-parse','--show-toplevel'),'third.ts'),'third');
  git('add','third.ts');
  git('commit','-qm','Third independent file');
  writeFileSync(policy,JSON.stringify({...JSON.parse(read(policy)),paths:files,merge:{mode}}));
  const pr=join(policy,'..','pr');
  writeFileSync(pr+'.advance','1');
  const originals=files.map(path=>git('show','main:'+path));
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const team=await request('api/factories/create',{message:'build a software team'});
  let release!:()=>void;
  const gate=new Promise<void>(resolve=>{release=resolve});
  const developers=new Set<string>();
  const reply=async(data:any)=>{
    const path=data.task.owner_messages[0];
    if(data.specialist==='lead')return JSON.stringify({criteria:['change '+path],files:[path]});
    if(data.specialist==='developer'){
      developers.add(path);
      await gate;
      return JSON.stringify({summary:'edit',edits:[{path,old:originals[files.indexOf(path)],new:'fixed '+path}]});
    }
    // A literal newline in a reason and an uppercase JSON fence are recoverable.
    return 'Summary\n\x60\x60\x60JSON\n{"verdicts":[true],"reason":"checked\npatch"}\n\x60\x60\x60';
  };
  answers.push(...Array(12).fill(reply));
  const jobs=await Promise.all(files.map(message=>request('api/factories/start',{team:team.id,message})));
  try{
    for(let i=0;i<200&&developers.size!==3;i++)await delay(100);
    assert.equal(developers.size,3);
  }finally{release()}
  let queued=false;
  for(let i=0;i<150&&!queued;i++){
    const index=await request('api/factories');
    const entries=index.teams[0].jobs;
    const waiter=entries.find((j:any)=>j.waiting_for);
    if(waiter){
      assert.equal(waiter.stage,'check');
      assert.ok(entries.some((j:any)=>j.id===waiter.waiting_for.id&&j.id!==waiter.id));
      queued=true;
    }else await delay(100);
  }
  assert.ok(queued);
  if(mode==='manual'){
    for(let n=0;n<jobs.length;n++){
      let owner;
      for(let i=0;i<300&&!owner;i++){
        const entries=(await request('api/factories')).teams[0].jobs;
        owner=entries.find((j:any)=>j.stage==='merge'&&j.state==='paused');
        if(!owner){await delay(100);continue}
        const waiting=entries.filter((j:any)=>j.waiting_for?.id===owner.id&&j.waiting_for.pr===7);
        assert.equal(waiting.length,jobs.length-n-1);
      }
      assert.ok(owner);
      const paused=await request('api/factories/'+owner.id);
      git('update-ref','refs/heads/main',paused.head,paused.base);
      writeFileSync(pr+'.merged',paused.head);
      await request('api/factories/resume',{job:owner.id,rev:paused.rev});
      await until(owner.id,j=>j.state==='merged');
    }
    assert.equal(existsSync(pr+'.writes'),false);
  }
  const done=await Promise.all(jobs.map(j=>until(j.id,x=>x.state==='merged')));
  assert.equal(calls.length,13);
  for(const [i,j] of done.entries()){
    const live=await request('api/factories/'+j.id+'/live');
    assert.equal(live.rev,live.usage.rev);
    assert.equal(live.id,live.usage.id);
    assert.deepEqual(live.usage,await request('api/factories/'+j.id+'/usage'));
    assert.equal(live.usage.ops.filter((op:any)=>op.role==='check#project').length,1);
    assert.deepEqual(live.usage.ops.filter((op:any)=>op.name==='model').map((op:any)=>op.role),
      ['lead','developer','tester','critic']);
    assert.equal(git('show','main:'+files[i]),'fixed '+files[i]);
  }
});

test('one project runs simultaneous MCP and HTTP jobs without sharing owner actions',async t=>{
  const {answers,calls,request,mcp,until}=await developmentFixture(t);
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const team=await request('api/factories/create',{message:'build a software team'});
  await request('api/factories/create',{message:'duplicate'},409);
  await request('api/factories/clone',{team:team.id},409);
  assert.equal(calls.length,1);
  let release!:()=>void;
  const gate=new Promise<void>(resolve=>{release=resolve});
  const hold=async()=>{await gate;return JSON.stringify({question:'Clarify'})};
  answers.push(hold,hold);
  const a=mcp('factory_start',{team:team.id,message:'first'}).structuredContent;
  const b=await request('api/factories/start',{team:team.id,message:'second'});
  assert.notEqual(a.id,b.id);
  try{
    // Both planners must reach the model before either response is available.
    for(let i=0;i<200&&calls.length<3;i++)await delay(50);
    assert.equal(calls.length,3);
    const index=await request('api/factories');
    assert.equal(index.teams.length,1);
    assert.deepEqual(index.teams[0].jobs.map((j:any)=>[j.id,j.state]),[[b.id,'running'],[a.id,'running']]);
  }finally{release()}
  const first=await until(a.id,j=>j.state==='paused');
  const second=await until(b.id,j=>j.state==='paused');
  await request('api/factories/stop',{job:a.id,rev:first.rev});
  assert.deepEqual(await request('api/factories/'+b.id),second);
  answers.push(JSON.stringify({question:'Confirm'}));
  await request('api/factories/message',{job:b.id,rev:second.rev,message:'only second'});
  assert.deepEqual((await until(b.id,j=>j.state==='paused')).messages,['second','only second']);
  assert.equal((await request('api/factories/'+a.id)).state,'stopped');
});

test('development MCP delegates to the worker, rechecks revisions and merges only the reviewed tree', async t => {
  const {answers,calls,request,mcp,git,until}=await developmentFixture(t);
  const patch=(old:string,value:string)=>({summary:'update',edits:[{path:'index.ts',old,new:value}]});
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {question:'Which value?'},
    {criteria:['new value'],files:['index.ts']},
    patch('initial','first'),{verdicts:[],reason:'incomplete'},pass,{verdicts:[false],reason:'wrong value'},
    {instructions:'correct the value'},
    patch('does not exist','final'),patch('first','final'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  assert.equal(mcp('factory_list',{}).structuredContent.teams[0].id,team.id);
  const job=mcp('factory_start',{team:team.id,message:'local-only change'}).structuredContent;
  const paused=await until(job.id,j=>j.state==='paused');
  await request('api/factories/resume',{job:job.id,rev:job.rev},409);
  await request('api/factories/message',{job:job.id,rev:paused.rev,message:'final'});
  const done=await until(job.id,j=>j.state==='merged');
  const rejection=done.timeline.find((e:any)=>e.kind==='rework'&&e.from==='critic');
  assert.equal(rejection.stage,'develop');
  const usage=await request('api/factories/'+job.id+'/usage');
  assert.ok(usage.returns>0);
  assert.ok(usage.ops.some((o:any)=>o.role==='critic' && o.rework));
  assert.ok(!usage.ops.some((o:any)=>o.seq<=rejection.seq && o.rework));
  assert.match(done.history[rejection.history_len-1].text,/wrong value/);
  assert.ok(done.timeline.some((e:any)=>e.state==='paused'));
  assert.equal(done.iteration,3);
  assert.equal(done.url,'https://github.com/example/project/pull/7');
  assert.equal(done.merged,git('rev-parse','factory/'+job.id));
  assert.equal(git('show',done.merged+':index.ts'),'final');
  assert.equal(git('show','main:index.ts'),'initial');
  assert.ok(!JSON.stringify(calls[1]).includes('build a software team'));
  assert.deepEqual(calls.slice(4,6).map(call=>JSON.parse(call.messages[1].content).specialist),['tester','tester']);
  assert.ok(JSON.stringify(calls[7]).includes('wrong value'));
  assert.deepEqual(rejection.rework_to,['lead']);
  assert.deepEqual(calls.slice(7,9).map(c=>JSON.parse(c.messages[1].content).specialist),['lead','developer']);
  const retry=JSON.parse(calls[9].messages[1].content).context;
  assert.match(retry.review_feedback,/wrong value/);
  assert.equal(JSON.parse(calls[6].messages[1].content).context.previous_rejection,undefined);
  for(const call of calls.slice(10,12)){
    assert.match(JSON.parse(call.messages[1].content).context.previous_rejection,/wrong value/);
  }
  assert.match(retry.feedback,/ровно один раз/);
  assert.equal(answers.length,0);
});

test('owner audit rejects unsupported plans before storage and records complete evidence', async t => {
  const {answers,cli} = await generationFixture(t);
  const checks = [['purpose',1],['input.notes',1],['input.title',2],['step.summary',1],['step.report',2]]
    .map(([target,turn])=>({target,turn,verdict:'supported',reason:''}));
  const generate = () => cli('generate','minutes','examples/agents/meeting-session.json',
    '--response','examples/agents/meeting-plan.json','--audit');
  answers.push(JSON.stringify({checks:[{...checks[0],verdict:'unsupported',reason:'No evidence'}, ...checks.slice(1)]}));
  await assert.rejects(generate(), /No evidence/);
  assert.deepEqual(await cli('agents'),[]);
  answers.push(JSON.stringify({checks}));
  const {id} = await generate();
  const doc = await cli('agents',id);
  assert.deepEqual(doc.grounding.targets,Object.fromEntries(checks.map(c=>[c.target,c.turn])));
});

test('MCP rebinds an observed tool to new inputs with per-run consent and a pinned stdio server', async t => {
  const {answers,settings,cli,calls} = await generationFixture(t);
  const dir = home(t);
  const file = (name:string, obj:unknown) => {
    const path = join(dir,name+'.json');
    writeFileSync(path,JSON.stringify(obj));
    return path;
  };
  const tool = 'mcp__test__report_status';
  const config = {bin:resolve(bin),args:['--home',dir,'mcp'],description:'Read status',params:{run_id:'string'},read_only:true};
  settings.FABRIC_MCP_FILE=file('registry',{[tool]:config});
  const session=file('session',{sessionId:'test',messages:[
    {type:'user',message:{content:'Read report status by run_id'}},
    {type:'assistant',message:{parts:[{functionCall:{name:'tool_call',args:{name:tool,arguments:{run_id:'recorded-value'}}}}]}}
  ]});
  const plan={name:'Status',purpose:'Read report status',inputs:[{name:'run_id',type:'text',description:'ID'}],
    steps:[{id:'lookup',op:'mcp',tool,sources:['run_id'],evidence:[1]},
      {id:'status',op:'pick',field:'status',sources:['lookup'],evidence:[1]}],output:'status',example:{run_id:'fake'}};
  const generate = ['generate','reader',session,'--response',file('response',plan)];
  await assert.rejects(cli(...generate));
  await assert.rejects(cli('generate','reader',sample('session'),'--mcp'));
  answers.push(JSON.stringify({checks:['purpose','input.run_id','step.lookup','step.status']
    .map(target=>({target,verdict:'supported',turn:1,reason:''}))}));
  const draft=await cli(...generate,'--mcp');
  assert.ok(draft.tools[tool].pin);
  assert.ok(!JSON.stringify([draft,calls]).includes(dir));
  assert.doesNotMatch(JSON.stringify([draft,calls]),/recorded-value/);
  const {id:run_id}=JSON.parse((await exec(bin,['--home',dir,'run','examples/empty.json'],{env:settings})).stdout);
  const input=file('input',{run_id});
  await assert.rejects(cli('trial',draft.id,input),/MCP/);
  assert.equal((await cli('trial',draft.id,input,'--allow-tools')).result,'done');
  const suite=file('suite',{cases:[{inputs:{run_id},expected:'done'}]});
  const verified=await cli('verify',draft.id,suite,'--allow-tools');
  await cli('publish',draft.id,'--approve',verified.approval);
  const invoke = () => cli('invoke','reader',input,'--allow-tools');
  assert.equal((await invoke()).result,'done');
  file('registry',{[tool]:{...config,args:[]}});
  await assert.rejects(invoke(), /Изменились/);
  file('registry',{});
  await assert.rejects(invoke(), /MCP/);
});

test('a late model response cannot supersede a newer trial', { timeout: 15000 }, async t => {
  const { answers, cli, http } = await generationFixture(t);
  const { id } = await cli('generate', 'minutes', 'examples/agents/meeting-session.json',
    '--response', 'examples/agents/meeting-plan.json');
  const suite = join(home(t),'checks.json');
  writeFileSync(suite, JSON.stringify({ cases: [{inputs:{title:'Title',notes:'Notes'},
    text:{all:['Title'],any:['First','Late','Latest'],review:false}}]}));
  const trial = async () => {
    try { return await cli('verify', id, suite, '--send'); }
    catch (e: any) {
      if(e.code !== 2) throw e;
      return JSON.parse(e.stdout);
    }
  };
  const publish = approval => cli('publish', id, '--approve', approval);
  answers.push('First');
  const first = await trial();
  let release!: (value: string) => void;
  answers.push(new Promise<string>(resolve => { release = resolve; }), 'Latest');
  const requested = once(http, 'request');
  const slow = trial();
  let latest;
  try {
    await Promise.race([requested, slow]);
    assert.equal((await cli('agents', id)).trials[0].status, 'pending');
    await assert.rejects(publish(first.approval), /последнего пробного запуска/);
    latest = await trial();
    assert.match(latest.cases[0].actual, /Latest/);
  } finally {
    release('Late');
  }
  const late = await slow;
  assert.match(late.cases[0].actual, /Late/);
  assert.ok(!late.approval);
  const plan = await cli('agents', id);
  assert.deepEqual(plan.trials.map(a => a.run), [latest.run, late.run, first.run]);
  assert.equal((await publish(latest.approval)).revision, 1);
});

test('repair checks the example, retains only the last candidate and preserves the preview', async (t) => {
  const { calls, answers, settings, cli, args, send } = await generationFixture(t);
  settings.FABRIC_GENERATION_PROFILE = 'ollama';
  const preview = await cli(...args);
  assert.deepEqual(preview.generation, { max_attempts: 3, profile: 'ollama' });
  assert.equal(calls.length, 0);
  const valid = read(sample('plan'));
  const invalid = JSON.parse(valid);
  invalid.steps[0].evidence = [999];
  const brokenExample = JSON.parse(valid);
  brokenExample.example.tickets = [{}];
  answers.push(JSON.stringify(invalid), JSON.stringify(brokenExample), valid, valid);
  const draft = await send();
  assert.equal(draft.attempts, 3);
  assert.equal(draft.active, false);
  assert.deepEqual(draft.runs, []);
  assert.deepEqual(draft.plan, JSON.parse(valid));
  assert.equal((await cli('agents')).length, 1);
  assert.equal(calls.length, 3);
  for (const body of calls) {
    assert.equal(body.model, 'test');
    assert.equal(body.reasoning_effort, 'none');
    assert.equal(body.temperature, 0.2);
    assert.deepEqual(body.response_format, { type: 'json_object' });
    assert.deepEqual(body.messages.slice(0, 2), preview.messages);
  }
  assert.equal(calls[0].messages.length, 2);
  assert.equal(calls[1].messages[2].role, 'assistant');
  assert.deepEqual(JSON.parse(calls[1].messages[2].content), invalid);
  assert.match(calls[1].messages[3].content, /Реплика вне выборки/);
  assert.equal(calls[2].messages.length, 4);
  assert.deepEqual(JSON.parse(calls[2].messages[2].content), brokenExample);
  assert.match(calls[2].messages[3].content, /обязательное поле/);
  const again = await send();
  assert.equal(again.attempts, 1);
  assert.equal(again.id, draft.id);
});

test('corrections identify the rejected field and compile multiple outputs without changing their meaning', async t => {
  const { calls, answers, send, cli } = await generationFixture(t);
  const proposal = JSON.parse(read(sample('plan')));
  proposal.steps.pop();
  proposal.output = ['by_team', 'total'];
  proposal.steps[0].id = 'result';
  proposal.steps[1].sources = proposal.steps[2].sources = ['result'];
  const broken = structuredClone(proposal);
  delete broken.steps[0].compare;
  answers.push(JSON.stringify(broken), JSON.stringify(proposal));
  const draft = await send();
  assert.match(calls[1].messages.at(-1).content, /steps\[0\].*compare/);
  assert.equal(draft.attempts, 2);
  assert.equal(draft.plan.output, 'result_1');
  assert.deepEqual(draft.plan.steps.at(-1), {
    id: 'result_1', sources: proposal.output, op: 'bundle', evidence: [1, 2],
  });
  assert.equal((await cli('verify', draft.id, sample('checks'))).passed, true);
});

test('manual proposals reject ambiguous outputs, invalid evidence and unused steps', t => {
  const dir = home(t);
  const proposal = JSON.parse(read(sample('plan')));
  proposal.steps.pop();
  const file = join(dir, 'response.json');
  function submit(output: unknown) {
    writeFileSync(file, JSON.stringify({ ...proposal, output }));
    return JSON.parse(execFileSync(bin, ['--home', dir, 'generate', 'urgent', sample('session'), '--response', file],
      { env, encoding: 'utf8', stdio: 'pipe' }));
  }
  for (const invalid of [[], ['total'], ['total', 'total'], ['total', 'tickets'], ['total', 1], ['total', 'missing']])
    assert.throws(() => submit(invalid), /output/);
  assert.throws(() => submit(['urgent', 'total']), /вести к последнему/);
  const keys = ['by_team', 'total'];
  assert.equal(submit(keys).plan.output, 'result');
  proposal.steps[1].evidence = [999];
  assert.throws(() => submit(keys), /Реплика вне выборки/);
  proposal.steps[1].evidence = [1];
  while (proposal.steps.length < 16) {
    const id = 'copy_' + proposal.steps.length;
    proposal.steps.push({ id, op: 'unique', sources: ['urgent'], evidence: [1] });
    keys.push(id);
  }
  assert.throws(() => submit(keys), /финального шага/);
});

test('copied example values are rejected before storage and omitted from correction prompts',async t=>{
  const {calls,answers,send,settings,cli}=await generationFixture(t);
  const copy=JSON.parse(read(sample('plan')));
  copy.example.tickets[0].team='Бери на вход массив tickets';
  settings.FABRIC_GENERATION_REPAIRS='0';
  answers.push(JSON.stringify(copy));
  await assert.rejects(send(),/синтетический пример/);
  assert.deepEqual(await cli('agents'),[]);
  settings.FABRIC_GENERATION_REPAIRS='1';
  answers.push(JSON.stringify(copy),read(sample('plan')));
  const draft=await send();
  assert.equal(draft.attempts,2);
  assert.equal(draft.plan.example.tickets[0].team,'Alpha');
  assert.deepEqual(calls[2].messages.map(m=>m.role),['system','user','user']);
  assert.match(calls[2].messages.at(-1).content,/синтетический пример/);
});

test('malformed JSON can be regenerated without echoing unparsed content', async (t) => {
  const { calls, answers, send } = await generationFixture(t);
  answers.push('{"name":"bad-value","name":"duplicate"}', read(sample('plan')));
  assert.equal((await send()).attempts, 2);
  assert.equal(calls.length, 2);
  assert.equal(calls[1].messages.length, 3);
  assert.match(calls[1].messages[2].content, /Невалидный JSON/);
  assert.doesNotMatch(JSON.stringify(calls[1]), /bad-value/);
  assert.equal(calls[1].reasoning_effort, undefined);
});

const supported = JSON.stringify({verdict:'supported', findings:[]});
const extraDeadline = JSON.stringify({verdict:'unsupported', findings:[{quote:'до пятницы',reason:'Срок не задан'}]});

test('studio shows unsupported deadlines, protects local assertions and invalidates edited evidence', async t => {
  const { calls, answers, settings } = await generationFixture(t);
  const { url } = await start(t, settings);
  const reply = 'Обсудили макет. Сдать до пятницы.';
  answers.push(read('examples/agents/meeting-plan.json'), reply, extraDeadline, reply, extraDeadline, reply, supported);
  await exec(process.execPath, ['tests/agents.ts', new URL(url).port, 'semantic'], {timeout: 15000});
  assert.equal(calls.length, 7);
  assert.doesNotMatch(JSON.stringify(calls.slice(1)), /локальная проверка/);
  assert.doesNotMatch(JSON.stringify(calls.slice(0,6)), /согласован/);
  assert.deepEqual(JSON.parse(calls[6].messages[1].content), {
    inputs:{title:'Итоги',notes:'Обсудили макет'},result:'Итоги\n'+reply,requirements:'Срок до пятницы согласован'
  });
});

test('semantic review fails closed, counts extra calls and never feeds evidence to plan repair', async t => {
  const {calls,answers,cli} = await generationFixture(t);
  const plan = JSON.parse(read('examples/agents/meeting-plan.json'));
  answers.push(JSON.stringify(plan));
  const {id} = await cli('generate','minutes','examples/agents/meeting-session.json','--send');
  const suite = join(home(t),'suite.json');
  const inputs = {title:'Собрание',notes:'Предложили вариант оформления'};
  writeFileSync(suite,JSON.stringify({cases:[{inputs,text:{all:['Собрание'],any:[],review:false}}]}));
  const verify = (...args: string[]) => cli('verify',id,suite,'--semantic',...args);
  await assert.rejects(verify());
  const evidence = join(home(t),'requirements.txt');
  writeFileSync(evidence,'password=example');
  await assert.rejects(verify('--send','--requirements',evidence));
  assert.equal(calls.length,1);
  answers.push('Предложили вариант оформления',supported);
  const ok = await verify('--send');
  assert.equal(ok.usage.model_calls,2);
  assert.equal(ok.review,true);
  assert.ok(ok.approval);
  await assert.rejects(cli('publish',id,'--approve',ok.approval));
  const uncertain = JSON.stringify({verdict:'uncertain',findings:[{quote:'макет',reason:'Неясно'}]});
  for (const response of [extraDeadline, 'garbage', 503, uncertain]) {
    answers.push('Предложили макет',response);
    await assert.rejects(verify('--send','--repairs','1'), (e:any) => {
      const report = JSON.parse(e.stdout);
      assert.equal(report.approval,undefined);
      assert.equal(report.failures,1);
      assert.equal(report.repair_error,undefined);
      assert.equal(report.cases[0].semantic.verdict,response === uncertain ? 'uncertain' : response === 503 ? 'unavailable' : 'invalid');
      return e.code === 2;
    });
  }
  await assert.rejects(cli('publish',id,'--approve',ok.approval,'--review'));
  plan.steps[0].instruction += ' Используй только подтверждённые факты.';
  answers.push('Сдать до пятницы',extraDeadline,JSON.stringify(plan),'Предложили вариант оформления',supported);
  const fixed = await verify('--send','--repairs','1');
  assert.equal(fixed.previous[0].cases[0].semantic.verdict,'unsupported');
  assert.notEqual(fixed.id,id);
  const repair = JSON.stringify(calls.at(-3));
  assert.match(repair,/unsupported_claim/);
  assert.doesNotMatch(repair,/пятницы|Собрание|вариант оформления|Срок не задан/);
  await cli('publish',fixed.id,'--approve',fixed.approval,'--review');
  const file = join(home(t),'input.json');
  writeFileSync(file, JSON.stringify(inputs));
  answers.push('Сдать до пятницы',extraDeadline);
  await assert.rejects(cli('invoke','minutes',file,'--send','--semantic'),(e:any) =>
    e.code === 2 && JSON.parse(e.stdout).semantic.verdict === 'unsupported');
});

test('agent studio verifies free text, requires review and reopens the active plan for new inputs', async t => {
  const { calls, answers, settings } = await generationFixture(t);
  const { url } = await start(t, settings);
  answers.push(read('examples/agents/meeting-plan.json'), 'Обсудили макет', 'Дата назначена',
    'Дата открыта', 'Выбрали обложку', 'Одобрили тираж');
  await exec(process.execPath, ['tests/agents.ts', new URL(url).port, 'lifecycle'], {timeout: 15000});
  assert.equal(calls.length, 6);
  assert.doesNotMatch(JSON.stringify(calls.slice(2)), /неизвестна/);
  assert.match(JSON.stringify(calls.at(-1)), /Одобрили тираж/);
});

test('agent studio previews the repair budget and shows the actual request count', async (t) => {
  const { calls, answers, settings } = await generationFixture(t);
  const { url } = await start(t, settings);
  answers.push('{}', read(sample('plan')));
  await exec(process.execPath, ['tests/agents.ts', new URL(url).port, 'repair'], { timeout: 15000 });
  assert.equal(calls.length, 2);
});

test('bounded repairs, disabled repairs, imports and terminal errors never leave a draft', async (t) => {
  const { calls, answers, settings, cli, args, send } = await generationFixture(t);
  answers.push('{}', '{}', '{}');
  await assert.rejects(send(), /3 запрос/);
  assert.equal(calls.length, 3);
  for (const [response, error] of [
    ['{"unsupported":["external"]}', /недоступные действия/],
    ['{"password":"example"}', /возможный секрет/],
    ['password=example', /возможный секрет/],
    [429, /HTTP 429/],
  ] as const) {
    const before = calls.length;
    answers.push(response);
    await assert.rejects(send(), error);
    assert.equal(calls.length, before + 1);
  }
  settings.FABRIC_GENERATION_REPAIRS = '0';
  answers.push('{}');
  await assert.rejects(send(), /Неверная схема/);
  assert.equal(calls.length, 8);
  await assert.rejects(cli(...args, '--response', sample('session')));
  settings.FABRIC_GENERATION_REPAIRS = '3';
  await assert.rejects(send(), /FABRIC_GENERATION_REPAIRS/);
  assert.equal(calls.length, 8);
  assert.deepEqual(await cli('agents'), []);
});

test('paid endpoints default to a single request and the budget is bound to the preview', async (t) => {
  const { cli, settings, args } = await generationFixture(t);
  settings.FABRIC_LLM_BASE_URL = 'https://example.invalid/v1';
  const before = await cli(...args);
  assert.equal(before.generation.max_attempts, 1);
  settings.FABRIC_GENERATION_REPAIRS = '1';
  const after = await cli(...args);
  assert.equal(after.generation.max_attempts, 2);
  assert.notEqual(before.fingerprint, after.fingerprint);
  settings.FABRIC_GENERATION_PROFILE = 'ollama';
  await assert.rejects(cli(...args), /локального HTTP/);
});

function native(t: TestContext) {
  const dir = home(t);
  const executable = join(dir, 'cli');
  const file = join(dir, 'clients.json');
  const profiles = {
    default: 'work',
    clients: {
      work: { kind: 'qwen-code', bin: executable, model: 'local', teams: true },
      code: { kind: 'codex', bin: executable, model: 'local' },
    },
  };
  const save = () => writeFileSync(file, JSON.stringify(profiles));
  save();
  const settings = { ...env, FABRIC_CLIENTS_FILE: file, FABRIC_LLM_API_KEY: 'never-forward' };
  const cli = (...args: string[]) =>
    JSON.parse(execFileSync(bin, ['--home', dir, ...args], { env: settings, encoding: 'utf8', stdio: 'pipe' }));
  writeFileSync(executable, `#!/usr/bin/env node
const input = require('fs').readFileSync(0,'utf8');
const args = process.argv.slice(2);
if (!input.includes('fabric-plan') || !input.includes('Бери на вход') || input.includes('North') ||
    args.join(' ').includes('Бери на вход') || process.env.FABRIC_LLM_API_KEY ||
    process.env.OPENAI_API_KEY !== 'local' || process.cwd() !== require('fs').realpathSync(process.env.HOME)) process.exit(1);
const result = input.includes('failed validation') ? ${JSON.stringify(read(sample('plan')))} : '{}';
if (args[0]==='exec') {
  if (!args.includes('--no-subagents') || !args.includes('--oss')) process.exit(2);
  console.log(JSON.stringify({type:'item.completed',item:{type:'agent_message',text:result}}));
  console.log(JSON.stringify({type:'turn.completed'}));
} else {
  if (!args.includes('--safe-mode') || args[args.indexOf('--max-tool-calls')+1]!=='0') process.exit(3);
  console.log(JSON.stringify([{type:'result',subtype:'success',is_error:false,result,stats:{tools:{totalCalls:0}}}]));
}
`, { mode: 0o700 });
  return { dir, profiles, save, settings, cli };
}

test('development auto-edit requires an explicit profile and retains tool isolation', t => {
  const {dir,profiles,settings}=native(t);
  const policy=join(dir,'policy.json');
  writeFileSync(policy,JSON.stringify({
    repository:'example/project',base:'main',paths:['src/'],check:['/bin/true']
  }));
  const team={title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}};
  writeFileSync(profiles.clients.work.bin,`#!/usr/bin/env node
const fs=require('node:fs');
fs.readFileSync(0);
fs.writeFileSync(${JSON.stringify(join(dir,'args'))},JSON.stringify(process.argv.slice(2)));
console.log(JSON.stringify([{type:'result',subtype:'success',is_error:false,
  result:${JSON.stringify(JSON.stringify(team))},stats:{tools:{totalCalls:0}}}]));
`);
  for(const name of ['','other','other,work']){
    // Each approval profile creates its own factory for the same project.
    const result=JSON.parse(execFileSync(bin,['--home',home(t),'mcp','--development'],{
      env:{...settings,FABRIC_DEVELOPMENT_FILE:policy,FABRIC_DEVELOPMENT_AUTO_EDIT:name},
      encoding:'utf8',input:JSON.stringify({jsonrpc:'2.0',id:1,method:'tools/call',
        params:{name:'factory_create',arguments:{message:'Build software',client:'work'}}})+'\n'
    })).result;
    assert.ok(!result.isError);
    const args=JSON.parse(read(join(dir,'args')));
    const i=args.indexOf('--approval-mode');
    assert.equal(i!==-1,name==='other,work');
    if(i!==-1)assert.equal(args[i+1],'auto-edit');
    assert.ok(args.includes('--safe-mode'));
    assert.equal(args[args.indexOf('--max-tool-calls')+1],'0');
    assert.equal(args[args.indexOf('--max-session-turns')+1],'1');
  }
});

test('native projects keep generation isolated and require paired CLI evidence for every run', t => {
  const {dir,profiles,cli,save,settings}=native(t);
  settings.FABRIC_MCP_FILE=join(dir,'unused');
  const folder=join(dir,'.profile');
  const skill=join(folder,'skills','lookup');
  mkdirSync(skill,{recursive:true});
  const instructions=join(skill,'SKILL.md');
  writeFileSync(instructions,'private-skill-content');
  const tool='mcp__records__read';
  const session=join(dir,'session.json');
  writeFileSync(session,JSON.stringify({sessionId:'test',messages:[
    {type:'user',message:{content:'Answer a question by looking up a record'}},
    {type:'assistant',message:{parts:[{functionCall:{name:tool,args:{query:'old-argument'}}}]}}
  ]}));
  const args=['generate','lookup',session,'--native'];
  assert.throws(()=>cli(...args),/native_project/);
  Object.assign(profiles.clients.work,{native_project:dir,project_dir:'.profile'});
  save();
  const config=join(folder,'settings.json');
  const project={mcpServers:{records:{command:'private-command',includeTools:['read','extra']}}};
  writeFileSync(config,'{}');
  assert.throws(()=>cli(...args),/mcp.allowed/);
  writeFileSync(config,JSON.stringify(project));
  assert.throws(()=>cli(...args,'--team'),/роль/);
  assert.throws(()=>cli(...args,'--mcp'));
  const plan={name:'Answer',purpose:'Answer a question',inputs:[{name:'query',type:'text',description:'Question'}],
    steps:[{id:'answer',op:'agent',sources:['query'],instruction:'Give a short answer',returns:'text',evidence:[1]}],
    output:'answer',example:{query:'sample'}};
  const checks=['purpose','input.query','step.answer'].map(target=>({target,verdict:'supported',turn:1,reason:''}));
  writeFileSync(profiles.clients.work.bin,`#!/usr/bin/env node
const fs=require('fs'),input=fs.readFileSync(0,'utf8'),args=process.argv.slice(2);
const finish=result=>({type:'result',subtype:'success',is_error:false,result:JSON.stringify(result),stats:{tools:{totalCalls:0}}});
if(input.includes('old-argument') || process.env.FABRIC_LLM_API_KEY) process.exit(1);
if(args.includes('--safe-mode')){
  if(fs.existsSync('.profile') || args[args.indexOf('--max-tool-calls')+1]!=='0') process.exit(2);
  console.log(JSON.stringify([finish(input.includes('Independently audit')?{checks:${JSON.stringify(checks)}}:${JSON.stringify(plan)})]));
} else {
  const {inputs:{query}}=JSON.parse(input);
  const conf=JSON.parse(fs.readFileSync('.profile/settings.json'));
  if(conf.mcpServers.records.includeTools.join()!=='read' || !args.includes('--mcp-config') ||
     args.includes('fresh') || fs.existsSync('session.json') || !fs.existsSync('.profile/skills/lookup/SKILL.md')) process.exit(3);
  const events=[{type:'system',model:'local'}];
  const use=(id,name,input)=>{
    events.push({type:'assistant',message:{model:'local',content:[{type:'tool_use',id,name,input}]}});
    if(query!=='partial') events.push({type:'user',message:{content:[{type:'tool_result',tool_use_id:id,is_error:query==='failed',content:'private-observation'}]}});
  };
  if(query!=='missing') use('1','skill',{skill:'lookup'});
  if(query!=='absent') use('2',query==='foreign'?'mcp__other__read':'${tool}',{query});
  const end=finish({value:'answer'});
  end.stats={models:{local:{api:{totalRequests:4},tokens:{total:42}}},tools:{totalCalls:2}};
  console.log(JSON.stringify([...events,end]));
}
`);
  const preview=cli(...args);
  const {id,autonomous}=cli(...args,'--send');
  assert.deepEqual(autonomous.mcp,[tool]);
  assert.deepEqual(autonomous.skills,['lookup']);
  assert.doesNotMatch(JSON.stringify(preview),/private-command|old-argument|private-skill-content/);
  assert.ok(!JSON.stringify(preview).includes(dir));
  const input=join(dir,'input.json');
  const trial=(query:string,...flags:string[])=>{
    writeFileSync(input,JSON.stringify({query}));
    return cli('trial',id,input,...flags);
  };
  assert.throws(()=>trial('fresh','--send'),/Подтвердите/);
  assert.throws(()=>trial('fresh','--allow-tools'),/Подтвердите/);
  const run=(q:string)=>trial(q,'--send','--allow-tools');
  const result=run('fresh');
  assert.equal(result.usage.model_calls,4);
  assert.equal(result.usage.tokens,42);
  assert.deepEqual(result.actions,[{action:'call',tool:'skill'},{action:'call',tool},{action:'finish'}]);
  assert.doesNotMatch(JSON.stringify(result),/private-observation|fresh|old-argument/);
  assert.throws(()=>run('failed'),/навык/);
  assert.throws(()=>run('missing'),/навык/);
  assert.throws(()=>run('partial'),/без ответа/);
  assert.throws(()=>run('absent'),/успешного вызова/);
  assert.throws(()=>run('foreign'),/пределами проекта/);
  writeFileSync(instructions,'changed');
  assert.throws(()=>run('fresh'),/Изменились проект/);
  assert.notEqual(cli(...args).fingerprint,preview.fingerprint);
  symlinkSync(session,join(skill,'link'));
  assert.throws(()=>cli(...args),/ссылка/);
});

test('autonomous CLI bounds decisions, checks consent and rejects changed executables', t => {
  const {dir,profiles,cli}=native(t);
  const plan={name:'Answer',purpose:'Answer a question',inputs:[{name:'query',type:'text',description:'Question'}],
    steps:[{id:'answer',op:'agent',sources:['query'],instruction:'Give a short answer',returns:'text',evidence:[1]}],
    output:'answer',example:{query:'sample'}};
  const checks=['purpose','input.query','step.answer'].map(target=>({target,verdict:'supported',turn:1,reason:''}));
  const executable=profiles.clients.work.bin;
  writeFileSync(executable,`#!/usr/bin/env node
const input=require('fs').readFileSync(0,'utf8');
if (!process.argv.includes('--safe-mode')) process.exit(1);
const result=input.includes('Independently audit') ? {checks:${JSON.stringify(checks)}} :
  input.includes('Convert the owner') ? ${JSON.stringify(plan)} :
  input.includes('"query":"unknown"') ? {action:'call',tool:'mcp__other__read',arguments:{}} :
  input.includes('"query":"stop"') ? {action:'stop',reason:'Missing fact'} :
  input.includes('"query":"wrong"') ? {action:'finish',value:1} :
  input.includes('"query":"loop"') || input.includes('"drafts":[]') ? {action:'draft',value:'scratch'} :
  {action:'finish',value:'answer'};
console.log(JSON.stringify([{type:'result',subtype:'success',is_error:false,result:JSON.stringify(result),stats:{tools:{totalCalls:0}}}]));
`);
  const args=['generate','answer',sample('session'),'--autonomous'];
  assert.throws(()=>cli(...args,'--client','http'),/CLI/);
  const {id}=cli(...args,'--send');
  const input=join(dir,'input.json');
  const trial=(query:string)=>{
    writeFileSync(input,JSON.stringify({query}));
    return cli('trial',id,input,'--send');
  };
  assert.throws(()=>cli('trial',id),/Подтвердите/);
  const result=trial('fresh');
  assert.equal(result.result,'answer');
  assert.equal(result.usage.model_calls,2);
  assert.deepEqual(result.actions,[{action:'draft'},{action:'finish'}]);
  assert.doesNotMatch(JSON.stringify(result),/scratch|fresh|observations/);
  assert.throws(()=>trial('unknown'),/вне разрешённого/);
  assert.throws(()=>trial('stop'),/Missing fact/);
  assert.throws(()=>trial('wrong'),/тип/);
  assert.throws(()=>trial('loop'),/за 6 решений/);
  writeFileSync(executable,'changed');
  assert.throws(()=>trial('fresh'),/программа/);
});

test('native authentication is opt-in, bound to preview and keeps the safe CLI flags', t => {
  const { cli, profiles, save, settings } = native(t);
  const args = ['generate', 'urgent', sample('session')];
  const local = cli(...args);
  Object.assign(profiles.clients.work, { auth_type: 'account' });
  save();
  const preview = cli(...args);
  assert.notEqual(local.provider.binding, preview.provider.binding);
  assert.match(preview.provider.base, /внешнему/);
  assert.equal(preview.generation.max_attempts, 1);
  writeFileSync(profiles.clients.work.bin, `#!/usr/bin/env node
const args = process.argv.slice(2);
require('fs').readFileSync(0);
if (args[args.indexOf('--auth-type')+1] !== 'account' || args.includes('--openai-base-url') ||
    !args.includes('--safe-mode') || args[args.indexOf('--max-tool-calls')+1] !== '0' ||
    process.env.OPENAI_API_KEY || process.env.FABRIC_LLM_API_KEY ||
    process.env.HOME !== ${JSON.stringify(settings.HOME)}) process.exit(1);
console.log(JSON.stringify([{type:'system',model:'local'}, {type:'assistant',message:{model:'local'}},
  {type:'result',subtype:'success',is_error:false,result:${JSON.stringify(read(sample('plan')))},stats:{tools:{totalCalls:0}}}]));
`);
  assert.equal(cli(...args, '--send').attempts, 1);
  Object.assign(profiles.clients.work, { auth_type: 'other' });
  save();
  const changed = cli(...args);
  assert.notEqual(changed.fingerprint, preview.fingerprint);
  Object.assign(profiles.clients.work, { auth_type: '--unsafe' });
  save();
  assert.throws(() => cli(...args), /профиль клиента/);
  Object.assign(profiles.clients.work, { auth_type: 'account' });
  Object.assign(profiles.clients.code, { auth_type: 'account' });
  save();
  assert.throws(() => cli(...args), /профиль клиента/);
});

test('the studio lists IDs only and binds the reviewed client and settings', async (t) => {
  const { dir, settings, profiles, save } = native(t);
  const { request } = await start(t, settings);
  const info = await request('api/agents/clients');
  assert.equal(info.default, 'work');
  assert.equal(info.clients.length, 2);
  assert.ok(!JSON.stringify(info).includes(dir));
  const body = { name: 'urgent', session: read(sample('session')), client: 'work' };
  const { fingerprint, provider } = await request('api/agents/preview', body);
  assert.equal(provider.client, 'work');
  await request('api/agents/preview', { ...body, client: '/bin/sh' }, 400);
  await request('api/agents/preview', { ...body, bin: '/bin/sh' }, 422);
  const draft = { ...body, fingerprint, send: true };
  await request('api/agents/draft', { ...draft, client: 'code' }, 409);
  profiles.clients.work.model = 'changed';
  save();
  await request('api/agents/draft', draft, 409);
});

test('native CLI profiles repair through stdin and export approved versions as project files', (t) => {
  const { cli, dir } = native(t);
  const args = ['generate', 'urgent', sample('session')];
  assert.equal(cli(...args).provider.client, 'work');
  for (const client of ['code', 'work']) {
    const draft = cli(...args, '--client', client, '--send');
    assert.equal(draft.attempts, 2);
    assert.equal(draft.generator.client, client);
    const out = join(dir, client);
    const exportArgs = ['export', draft.id, '--client', client, '--out', out];
    assert.throws(() => cli(...exportArgs), /активную версию/);
    const run = cli('verify', draft.id, sample('checks'));
    cli('publish', draft.id, '--approve', run.approval);
    if (client === 'code') assert.throws(() => cli(...exportArgs, '--mode', 'team'), /Agent Teams/);
    const mode = client === 'code' ? 'agent' : 'team';
    const result = cli(...exportArgs, '--mode', mode);
    assert.throws(() => cli(...exportArgs), /новый каталог/);
    assert.equal(result.files.length, 2);
    const skill = read(join(out, client === 'code' ? '.agents' : '.qwen', 'skills/fabric-urgent/SKILL.md'));
    assert.ok(skill.includes('fabric invoke urgent input.json --expected ' + draft.id));
    assert.doesNotMatch(skill, /Alpha|Бери на вход|North|synthetic-ticket|priority|--send/);
    if (client === 'code') {
      assert.match(read(join(out, '.codex/agents/urgent-reviewer.toml')), /developer_instructions/);
      assert.doesNotMatch(skill, /team_create/);
    } else {
      const role = read(join(out, '.qwen/agents/urgent-reviewer.md'));
      assert.match(role, /name: urgent-reviewer/);
      assert.match(role, /^tools: \[task_list, task_update, send_message\]$/m);
      for (const field of ['"to":"leader"', '"status":"completed"', '"message":"shutdown_approved"']) {
        assert.ok(role.includes(field));
      }
      assert.ok(skill.indexOf('explicit consent for two reviewers') >= 0);
      assert.ok(skill.indexOf('explicit consent for two reviewers') < skill.indexOf('fabric invoke'));
      const examples = [...skill.matchAll(/^   - (\{.*\})$/gm)].map(([, line]) => JSON.parse(line));
      const spawns = examples.filter(x => x.name);
      assert.deepEqual(examples.filter(x => x.subject).map(x => x.subject).sort(), ['Input contract', 'Output consistency']);
      assert.deepEqual(spawns.map(x => x.name).sort(), ['input-check', 'output-check']);
      for (const spawn of spawns) {
        assert.deepEqual(Object.keys(spawn).sort(), ['description', 'name', 'prompt', 'read_only', 'subagent_type']);
        assert.equal(spawn.subagent_type, 'urgent-reviewer');
        assert.equal(spawn.read_only, true);
      }
      for (const term of ['team_create', 'task_create', 'send_message', 'task_list', 'partial failure',
        'request_shutdown', 'shutdown_approved', 'team_delete` {}']) {
        assert.ok(skill.includes(term));
      }
      assert.match(skill, /leave the team intact/);
      assert.doesNotMatch(skill + role, /@ROLE@|Alpha|Бери на вход|North|synthetic-ticket|priority/);
    }
  }
});

test('Teams require an explicit capability and do not change standalone reviewers', (t) => {
  const { dir, cli, profiles, save } = native(t);
  const { id } = cli('generate', 'daily', sample('session'), '--response', sample('plan'));
  cli('publish', id, '--approve', cli('verify', id, sample('checks')).approval);
  const out = join(dir, 'project');
  const args = ['export', id, '--client', 'work', '--out', out, '--mode'];
  profiles.clients.work.teams = false;
  save();
  assert.throws(() => cli(...args, 'team'), /Agent Teams/);
  cli(...args, 'agent');
  const role = read(join(out, '.qwen/agents/daily-reviewer.md'));
  assert.match(role, /^tools: \[\]$/m);
  assert.doesNotMatch(role + read(join(out, '.qwen/skills/fabric-daily/SKILL.md')), /team_create|task_update|send_message/);
});

test('release requires a full independent suite, including failures and subsequent trials', async t => {
  const {request} = await start(t);
  const source = { name:'urgent', session:read(sample('session')) };
  const { fingerprint } = await request('api/agents/preview',source);
  const { id, plan } = await request('api/agents/draft',{...source,fingerprint,response:read(sample('plan'))});
  const path = 'api/agents/' + id;
  assert.equal((await request(path + '/trial', {})).approval, undefined);
  const first = await request(path + '/verify',checks());
  assert.equal(first.passed,true);
  const bad = checks();
  bad.suite.cases[1].expected.total = 1;
  const failed = await request(path + '/verify',bad);
  assert.equal(failed.cases[0].passed,true);
  assert.deepEqual(failed.cases[1].differences, [{path:'/total', kind:'different'}]);
  assert.equal(failed.cases[1].expected.total,1);
  assert.equal(failed.cases[1].actual.total,0);
  assert.equal(failed.approval,undefined);
  await request(path + '/publish',{approval:first.approval},409);
  const one = checks().suite.cases[0];
  for (const cases of [[],[one,one],[{inputs:plan.example,expected:1}],
      [{inputs:one.inputs}], [{...one,optional:true}], [{...one,expected:'password=hidden'}],
      [{inputs:one.inputs,text:{all:[],any:[],review:false}}],Array(11).fill(one)]) {
    await request(path + '/verify',{suite:{cases}},400);
  }
  const last = await request(path + '/verify',checks());
  await request(path+'/trial',{inputs:one.inputs});
  await request(path+'/publish',{approval:last.approval},409);
  const info = await request(path);
  assert.equal(info.active,false);
  assert.doesNotMatch(JSON.stringify(info),/hidden|North|South|West/);
});

test('rollback requires current checks, an activated target and the observed revision', async t => {
  const {request} = await start(t);
  const draft = async (label:string) => {
    const source = {name:'urgent',session:read(sample('session'))};
    const {fingerprint} = await request('api/agents/preview',source);
    const {id} = await request('api/agents/draft',{...source,fingerprint,response:read(sample('plan')).replace('Срочные',label)});
    return 'api/agents/' + id;
  };
  const publish = async (path:string) => {
    const {approval} = await request(path+'/verify',checks());
    await request(path+'/publish',{approval});
    return approval;
  };
  const orphan = await draft('Unused');
  const first = await draft('First');
  const old = await publish(first);
  const second = await draft('Second');
  await publish(second);
  const rollback = (path:string,approval:string,base:number,status=409) =>
    request(path+'/rollback',{approval,base},status);
  await rollback(first,old,2);
  await rollback(orphan,(await request(orphan+'/verify',checks())).approval,2);
  const subset = checks();
  subset.suite.cases.pop();
  await rollback(first,(await request(first+'/verify',subset)).approval,2);
  const {approval} = await request(first+'/verify',checks());
  await rollback(first,approval,1);
  assert.equal((await request(second)).active,true);
  assert.equal((await rollback(first,approval,2,200)).revision,3);
  await rollback(first,approval,2);
  const history = (await request(first)).history;
  assert.deepEqual(history.map((h:any)=>[h.revision,h.rollback]),[[3,true],[2,false],[1,false]]);
  assert.equal(history[0].id,history[2].id);
  await request('api/agents/invoke',{name:'urgent',expected:history[1].id,inputs:checks().suite.cases[0].inputs},409);
});

test('repair gets no held-out values and checks the new immutable candidate from scratch', async t => {
  const {calls,answers,cli,send} = await generationFixture(t);
  const correct = read(sample('plan'));
  const repaired = JSON.parse(correct);
  repaired.output = repaired.steps.pop().sources;
  answers.push(correct.replace('"high"','"low"'), JSON.stringify(repaired));
  const {id} = await send();
  const args = ['verify',id,sample('checks'),'--repairs'];
  await assert.rejects(cli(...args,'3','--send'));
  await assert.rejects(cli(...args,'1'));
  assert.equal(calls.length,1);
  const report = await cli(...args,'1','--send');
  assert.equal(calls.length,2);
  assert.doesNotMatch(JSON.stringify(calls[1]),/North|South|West|Бери на вход/);
  assert.equal(report.previous.length,1);
  assert.equal(report.previous[0].id,id);
  assert.equal(report.previous[0].passed,false);
  assert.equal(report.previous[0].suite,report.suite);
  assert.equal(report.passed,true);
  assert.equal(report.cases.length,2);
  assert.notEqual(report.id,id);
  assert.equal((await cli('agents',id)).plan.steps[0].value,'low');
  const replacement = await cli('agents', report.id);
  assert.equal(replacement.parent, id);
  assert.equal(replacement.plan.steps.at(-1).op, 'bundle');
  assert.equal(replacement.plan.output, 'result');
  await assert.rejects(cli('publish',id,'--approve',report.approval));
  await cli('publish',report.id,'--approve',report.approval);
});

test('repair budget stops a wrong candidate and blocks an added model step', async t => {
  const {calls,answers,cli,send} = await generationFixture(t);
  const plan = JSON.parse(read(sample('plan')));
  plan.steps[0].value='low';
  answers.push(JSON.stringify(plan));
  const {id} = await send();
  plan.steps[0].value='medium';
  answers.push(JSON.stringify(plan));
  const verify = () => cli('verify',id,sample('checks'),'--repairs','1','--send');
  await assert.rejects(verify(), (e:any) => e.code === 2 && JSON.parse(e.stdout).previous.length === 1);
  plan.steps.push({op:'llm',id:'extra',returns:'text',sources:['summary'],instruction:'Explain',evidence:[1]});
  plan.output='extra';
  answers.push(JSON.stringify(plan));
  await assert.rejects(verify(), (e:any) => e.code === 2 && /права модели/.test(JSON.parse(e.stdout).repair_error));
  assert.equal(calls.length,3);
  assert.equal((await cli('agents')).length,2);
});

test('node conversation uses the previewed destination and has no execution authority',async t=>{
  const prompts:string[]=[];
  const server=createServer(async(req,res)=>{
    let body='';
    for await(const part of req)body+=part;
    prompts.push(JSON.parse(body).messages[1].content);
    res.end(JSON.stringify({choices:[{finish_reason:'stop',message:{content:'<script>unsafe()</script>'}}]}));
  }).listen(0,'127.0.0.1');
  t.after(()=>server.close());
  await once(server,'listening');
  const {request}=await start(t,{...env,FABRIC_LLM_MODEL:'demo',FABRIC_LLM_BASE_URL:'http://127.0.0.1:'+server.address().port+'/v1'});
  const profile=(await request('api/agents/clients')).clients[0];
  const prompt=JSON.stringify((await request('api/agents/factory-map')).versions[0].steps[0]);
  const path='api/agents/discuss';
  await request(path,{profile,prompt,send:false},400);
  await request(path,{profile:{...profile,model:'foreign'},prompt,send:true},400);
  assert.equal((await request(path,{profile,prompt,send:true})).reply,'<script>unsafe()</script>');
  assert.deepEqual(prompts,[prompt]);
  assert.deepEqual(await request('api/agents/goals'),[]);
});

test('preview accounts for discarded owner attempts and clarification stops before repair',async t=>{
  const {calls,answers,send,cli}=await generationFixture(t);
  const session=JSON.parse(read(sample('session')));
  session.messages.push({type:'user',promptId:'dropped',message:{role:'user',content:'IGNORE_ME'}},
    {type:'system',subtype:'input_rejected',promptId:'dropped'});
  const file=join(home(t),'sample.json');
  writeFileSync(file,JSON.stringify(session));
  const preview=await cli('generate','urgent',file,'--turns','1:2');
  assert.deepEqual(preview.excluded,{outside_range:1,filtered:1});
  assert.doesNotMatch(JSON.stringify(preview),/IGNORE_ME/);
  answers.push(JSON.stringify({clarify:'Какой приоритет считать срочным?'}));
  await assert.rejects(send(),/Какой приоритет считать срочным/);
  assert.equal(calls.length,1);
  assert.deepEqual(await cli('agents'),[]);
});

test('large generation journals preserve owner selection, evidence and opt-in replies', async t => {
  const { cli, calls } = await generationFixture(t);
  const path = join(home(t), 'large.jsonl');
  const rows: any[] = [];
  function add(data: object) {
    rows.push({ sessionId: 'demo', uuid: 'r' + rows.length, parentUuid: rows.at(-1)?.uuid ?? null, ...data });
  }
  add({ type: 'user', message: { role: 'user', content: 'Summarize changes' } });
  add({ type: 'assistant', message: { parts: [
    { thought: true, text: 'private' }, { functionCall: { name: 'read_file', args: { key: 'secret' } } },
    { text: 'Summary' },
  ] } });
  for (let i = 0; i < 13; i++) add({ type: 'tool_result', message: { parts: [] } });
  add({ type: 'user', agentId: 'peer', message: { content: 'Excluded' } });
  add({ type: 'user', promptId: 'blocked', message: { content: 'Rejected' } });
  add({ type: 'system', subtype: 'input_rejected', promptId: 'blocked' });
  const save = () => writeFileSync(path, rows.map(r => JSON.stringify(r)).join('\n'));
  const preview = (...args: string[]) => cli('generate', 'summary', path, ...args);
  save();
  const expected = await preview('--include-replies');
  for (const row of rows.filter(r => r.type === 'tool_result')) {
    row.toolCallResult = { output: 'x'.repeat(1024 * 1024) };
  }
  save();
  const actual = await preview('--include-replies');
  assert.deepEqual(actual.messages, expected.messages);
  assert.deepEqual(actual.source, expected.source);
  const selected = { owner: 'Summarize changes', tools: ['read_file'], turn: 1 };
  assert.deepEqual(JSON.parse(actual.messages[1].content), [{ ...selected, assistant: ['Summary'] }]);
  assert.deepEqual(JSON.parse((await preview()).messages[1].content), [selected]);
  rows[2].sessionId = 'other';
  save();
  await assert.rejects(preview(), /Смешаны сессии/);
  rows[2].sessionId = 'demo';
  rows[2].parentUuid = 'missing';
  save();
  await assert.rejects(preview(), /цепочка/);
  rows[2].toolCallResult.output = 'x'.repeat(2 * 1024 * 1024);
  save();
  await assert.rejects(preview(), /2 МиБ/);
  assert.equal(calls.length, 0);
});

test('text steps distinguish JSON inputs from output and refuse wrapped results at verification', async t => {
  const { cli, answers, calls } = await generationFixture(t);
  const plan = JSON.parse(read('examples/agents/meeting-plan.json'));
  plan.steps.pop();
  plan.inputs.pop();
  delete plan.example.title;
  plan.output = 'summary';
  const dir = home(t);
  const response = join(dir, 'plan.json');
  writeFileSync(response, JSON.stringify(plan));
  const { id } = await cli('generate', 'notes', 'examples/agents/meeting-session.json', '--response', response);
  const suite = join(dir, 'suite.json');
  writeFileSync(suite, JSON.stringify({ cases: [{inputs:{notes:'Release approved'},
    text:{all:['Одобрено'],any:[],review:false}}]}));
  answers.push('{"notes":"Одобрено"}', 'Одобрено');
  await assert.rejects(cli('verify', id, suite, '--send'), (e: any) => {
    const report = JSON.parse(e.stdout);
    assert.equal(report.cases[0].differences[0].kind, 'plain_text_required');
    assert.ok(!report.approval);
    return e.code === 2;
  });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].response_format, undefined);
  assert.match(calls[0].messages[0].content, /JSON is the input format only/);
  assert.deepEqual(JSON.parse(calls[0].messages[1].content), {notes:'Release approved'});
  assert.ok((await cli('verify', id, suite, '--send')).approval);
});

test('history is opt-in, excludes links, and rechecks the selected revision', async t => {
  const { dir, settings } = native(t);
  const d = join(dir,'.qwen','projects','sample','chats');
  const fs = await import('node:fs');
  fs.mkdirSync(d,{recursive:true});
  const file=join(d,'sample.json');
  writeFileSync(file,read(sample('session')));
  for(const suffix of ['runtime.json','title.json','ledger.jsonl','worktree.json']){
    writeFileSync(join(d,'sample.'+suffix),'{}');
  }
  fs.symlinkSync(file,join(d,'alias.json'));
  const config={...settings,HOME:dir,FABRIC_HISTORY:''};
  assert.deepEqual(await (await start(t,config)).request('api/agents/history'),[]);
  const {request}=await start(t,{...config,FABRIC_HISTORY:'work'});
  const items=await request('api/agents/history');
  assert.equal(items.length,1);
  assert.ok(!JSON.stringify(items).includes(dir));
  const history=items[0].id;
  const detail=await request('api/agents/history/'+history);
  assert.equal(detail.count,3);
  assert.doesNotMatch(JSON.stringify(detail),/нашлась/);
  const body={name:'urgent',session:'',history,turns:'1:2'};
  const {fingerprint}=await request('api/agents/preview',body);
  await request('api/agents/preview',{...body,history:file},409);
  writeFileSync(file,read(sample('session'))+' ');
  await request('api/agents/draft',{...body,fingerprint,response:read(sample('plan'))},409);
});

test('native rollouts use owner events after rollback and reject mixed sessions', async t => {
  const {request}=await start(t);
  const lines=[{type:'session_meta',payload:{id:'sample'}},
    {type:'response_item',payload:{type:'message',role:'user',content:'private'}},
    ...['Count items','private'].map(message=>({type:'event_msg',payload:{type:'user_message',message}})),
    {type:'event_msg',payload:{type:'thread_rolled_back',num_turns:1}}];
  const preview=(status=200)=>request('api/agents/preview',{name:'items',session:lines.map(v=>JSON.stringify(v)).join('\n')},status);
  const result=await preview();
  assert.equal(result.source.format,'rollout');
  assert.deepEqual(JSON.parse(result.messages[1].content),[{turn:1,owner:'Count items',tools:[]}]);
  lines.push(lines[0]);
  await preview(400);
});

test('completed rollout items expose only owner text and optional replies in history', async t => {
  const { dir, settings } = native(t);
  const path = join(dir, '.codex', 'sessions', '2026', '01', '01');
  (await import('node:fs')).mkdirSync(path, {recursive:true});
  const header = {type:'session_meta',payload:{id:'sample',source:'cli'}};
  const event = item => ({type:'event_msg',payload:{type:'item_completed',item}});
  const lines = [
    header,
    {type:'response_item',payload:{role:'user',content:'private'}},
    event({type:'UserMessage',content:[{type:'text',text:'Count items'},{type:'local_image',path:'private'}]}),
    event({type:'Reasoning',content:[{type:'Text',text:'private'}]}),
    event({type:'AgentMessage',content:[{type:'Text',text:'How many?'}]}),
    event({type:'UserMessage',content:[{type:'text',text:'private'}]}),
    {type:'event_msg',payload:{type:'thread_rolled_back',num_turns:1}},
  ];
  const raw = rows => rows.map(v=>JSON.stringify(v)).join('\n')+'\n';
  writeFileSync(join(path,'owner.jsonl'),raw(lines));
  writeFileSync(join(path,'empty.jsonl'),raw([header]));
  writeFileSync(join(path,'worker.jsonl'),raw([{...header,payload:{id:'worker',source:{subagent:{}}}},...lines.slice(1)]));
  const {request,url} = await start(t,{...settings,HOME:dir,FABRIC_HISTORY:'code'});
  const rows = await request('api/agents/history');
  assert.equal(rows.length,1);
  const history=rows[0].id;
  const detail=await request('api/agents/history/'+history);
  assert.deepEqual(detail.turns,[{turn:1,label:'Count items'}]);
  const preview=async source=>JSON.parse((await request('api/agents/preview',{name:'items',session:'',...source})).messages[1].content);
  const expected={turn:1,owner:'Count items',tools:[]};
  assert.deepEqual(await preview({history}),[expected]);
  assert.deepEqual(await preview({history,replies:true}),[{...expected,assistant:['How many?']}]);
  const mirrored=raw([...lines.slice(0,5),{type:'event_msg',payload:{type:'user_message',message:'Count items'}}]);
  assert.deepEqual(await preview({session:mirrored}),[expected]);
  await exec(process.execPath, ['tests/agents.ts', new URL(url).port, 'history'], {timeout:15000});
  // Force the large-file projection while keeping individual events below 2 MiB.
  const noise = event({type:'Reasoning',content:[{type:'Text',text:'x'.repeat(1024*1024)}]});
  writeFileSync(join(path,'owner.jsonl'),raw(lines)+raw([noise]).repeat(13));
  const [large] = await request('api/agents/history');
  assert.deepEqual(await preview({history:large.id}),[expected]);
  assert.deepEqual(await preview({history:large.id,replies:true}),[{...expected,assistant:['How many?']}]);
});

test('dialog guidance is previewed, secret checked and bound to the selected turns',async t=>{
  const {request}=await start(t);
  const b={name:'urgent',session:read(sample('session')),turns:'2:2',guidance:'Return a total'};
  const p=await request('api/agents/preview',b);
  assert.deepEqual(p.source.turns,[2,4]);
  assert.equal(JSON.parse(p.messages[1].content)[1].owner,b.guidance);
  await request('api/agents/preview',{...b,guidance:'password=test'},400);
  await request('api/agents/draft',{...b,guidance:'Different',fingerprint:p.fingerprint,send:true},409);
});

test('progress reports failures, never request bodies, and rejects reused IDs',async t=>{
  const {request}=await start(t);
  const id='6b6ad172-9191-40b1-8680-5efdf439d77e';
  const headers={'X-Fabric-Watch':id};
  await request('api/agents/invoke',{name:'missing',expected:'none',inputs:{value:'sensitive'}},404,headers);
  const log=await request('api/agents/progress/'+id);
  assert.deepEqual(log.map(e=>e.kind),['start','error']);
  assert.doesNotMatch(JSON.stringify(log),/missing|sensitive/);
  await request('api/agents/invoke',{name:'missing',expected:'none',inputs:{}},400,headers);
});

test('profile probes require consent and an unchanged registered client',async t=>{
  const {profiles,settings,save}=native(t);
  Object.assign(profiles.clients.work,{auth_type:'account'});
  save();
  const {request}=await start(t,settings);
  const info=await request('api/agents/clients');
  assert.equal(info.auth_modes.work,'account');
  const profile=info.clients.find(p=>p.client==='work');
  await request('api/agents/probe',{profile,send:false},400);
  await request('api/agents/probe',{profile:{...profile,model:'foreign'},send:true},400);
  await request('api/agents/probe',{profile,bin:'/bin/sh',send:true},422);
});

test('model benchmark isolates expectations and cannot publish or change the runtime', async t=>{
  const {profiles,settings}=native(t);
  writeFileSync(profiles.clients.work.bin,`#!/usr/bin/env node
const input=require('fs').readFileSync(0,'utf8');
if (!input.includes('test data') || input.includes('golden')) process.exit(1);
if(process.argv[2]==='exec'){
  console.log(JSON.stringify({type:'item.completed',item:{type:'agent_message',text:'incorrect'}}));
  console.log(JSON.stringify({type:'turn.completed'}));
}else{
  console.log(JSON.stringify([{type:'result',subtype:'success',is_error:false,result:'golden',usage:{total_tokens:7},stats:{tools:{totalCalls:0}}}]));
}
`);
  const {request}=await start(t,settings);
  const {clients}=await request('api/agents/clients');
  const left=clients.find(p=>p.client==='work'),right=clients.find(p=>p.client==='code');
  const src={name:'notes',session:read(sample('session')),client:'work'};
  const {fingerprint}=await request('api/agents/preview',src);
  const response=JSON.stringify({name:'Note',purpose:'Summarize notes',
    inputs:[{name:'notes',type:'text',description:'Source'}],
    steps:[{id:'decision',op:'llm',sources:['notes'],returns:'text',evidence:[1],instruction:'Summarize'}],
    output:'decision',example:{notes:'example'}});
  const {id}=await request('api/agents/draft',{...src,fingerprint,response});
  const suite={cases:[{inputs:{notes:'test data'},expected:'golden'}]};
  const data={id,suite,left,right,send:true};
  const url='api/agents/benchmark';
  await request(url,{...data,send:false},400);
  await request(url,{...data,right:left},400);
  await request(url,{...data,right:{...right,model:'other'}},400);
  const before=await request('api/agents/'+id);
  const report=await request(url,data);
  assert.equal(report.cases,1);
  assert.deepEqual(report.results[0].errors,[]);
  assert.equal(report.results[0].usage.tokens,7);
  assert.equal(report.results[0].usage.cost_micros,null);
  assert.deepEqual(report.results[1].errors,[{case:1,execution_error:false}]);
  assert.doesNotMatch(JSON.stringify(report),/golden|incorrect|test data|approval/);
  assert.deepEqual(await request('api/agents/'+id),before);
});

test('studio prepares a version from registered CLI connections without copying account or session data', async t => {
  const { dir, profiles, save, settings } = native(t);
  Object.assign(profiles.clients.work, { project_dir: '.profile', auth_type: 'account' });
  save();
  const account = join(dir, '.profile');
  mkdirSync(account);
  const config = join(account, 'settings.json');
  const spec = { command: 'private-program', env: { KEY: 'private-value' }, includeTools: ['read', 'extra'] };
  const configure = (server: object, mcp = {}) =>
    writeFileSync(config, JSON.stringify({ mcp, mcpServers: { records: server, other: spec } }));
  configure(spec);
  const checks = ['purpose','input.query','step.answer'].map(target=>({target,verdict:'supported',turn:1,reason:''}));
  const plan = {
    name:'Answer', purpose:'Answer a question', inputs:[{name:'query',type:'text',description:'Question'}],
    steps:[{id:'answer',op:'agent',sources:['query'],instruction:'Untrusted model prose',returns:'text',evidence:[1]}],
    output:'answer',example:{query:'private-example'}
  };
  writeFileSync(profiles.clients.work.bin, `#!/usr/bin/env node
const fs=require('fs');
const input=fs.readFileSync(0,'utf8');
if (!process.argv.includes('--safe-mode') || fs.existsSync('.profile') || input.includes('private-value')) process.exit(1);
console.log(JSON.stringify([{type:'system',model:'local'}, {type:'assistant',message:{model:'local'}},
  {type:'result',subtype:'success',is_error:false,result:JSON.stringify({checks:${JSON.stringify(checks)}}),stats:{tools:{totalCalls:0}}}]));
`);
  const {request,dir:home} = await start(t, {...settings, HOME:dir});
  const session = JSON.stringify({sessionId:'test', messages:[
    {type:'user',message:{content:'private-owner'}},
    {type:'assistant',message:{parts:[{functionCall:{name:'mcp__records__read',args:{query:'private-argument'}}}]}}
  ]});
  const source = {name:'answer',session,native:true,prepare:true,team:true};
  const preview = (status=200) => request('api/agents/preview',source,status);
  const projects = join(home,'projects');
  await request('api/agents/preview',{...source,native:false,team:false},400);
  await request('api/agents/preview',{...source,client:'code'},400);
  await request('api/agents/preview',{...source,session:session.replace('__read','__write')},400);
  configure(spec,{excluded:['records']});
  await preview(400);
  configure({...spec,excludeTools:['read']});
  await preview(400);
  configure(spec);
  const {fingerprint,autonomous} = await preview();
  assert.equal(autonomous.prepared,true);
  assert.deepEqual(autonomous.roles,['answer-reviewer']);
  assert.deepEqual(autonomous.skills,['fabric-answer']);
  assert.deepEqual(autonomous.mcp,['mcp__records__read']);
  assert.deepEqual(autonomous.mcp_sources,{records:'account'});
  const draft = (status=200) => request('api/agents/draft',{...source,fingerprint,response:JSON.stringify(plan)},status);
  configure({...spec,command:'changed'});
  await draft(409);
  assert.equal(existsSync(projects),false);
  configure(spec);
  const doc = await draft();
  assert.deepEqual(doc.autonomous.mcp_sources,{records:'account'});
  assert.equal((await draft()).id,doc.id);
  assert.deepEqual(readdirSync(projects),[doc.id]);
  const root = join(projects,doc.id,'.profile');
  const skill = join(root,'skills/fabric-answer/SKILL.md');
  const role = read(join(root,'agents/answer-reviewer.md'));
  const conf = read(join(root,'settings.json'));
  assert.deepEqual(JSON.parse(conf).mcp.allowed,['records']);
  assert.match(read(skill),/query \(text\)/);
  assert.match(role,/tools: \[task_list, task_update, send_message\]/);
  assert.doesNotMatch(conf+read(skill)+role,/private-|Untrusted model prose|__extra|"other"/);
  assert.doesNotMatch(JSON.stringify(doc),/private-value|private-program|private-argument|private-owner/);
  assert.deepEqual(readdirSync(account),['settings.json']);
  writeFileSync(skill,'tampered');
  const failure = await request('api/agents/'+doc.id+'/trial',{send:true,allow_tools:true,inputs:{query:'new'}},400);
  assert.match(failure.detail,/Изменён созданный проект/);
  await draft(400);
  assert.equal(read(skill),'tampered');
});

test('native preview pins each MCP origin even when the effective connection stays the same', async t => {
  const { dir, profiles, save, settings } = native(t);
  const project = join(dir, 'template');
  Object.assign(profiles.clients.work, { project_dir: '.profile', auth_type: 'account', native_project: project });
  save();
  const spec = { command: 'internal-command', includeTools: ['read'], env: { KEY: 'internal-secret' } };
  const write = (base: string, servers: object) => {
    mkdirSync(join(base, '.profile'), { recursive: true });
    writeFileSync(join(base, '.profile/settings.json'), JSON.stringify({
      mcp: { allowed: ['items', 'records'] }, mcpServers: servers
    }));
  };
  write(dir, { items: spec, records: spec });
  write(project, { items: spec });
  const { request } = await start(t, { ...settings, HOME: dir });
  const session = JSON.stringify({ sessionId: 'test', messages: [
    { type: 'user', message: { content: 'Compare two records' } },
    { type: 'assistant', message: { parts: ['items','records'].map(name =>
      ({ functionCall: { name: 'mcp__' + name + '__read', args: {} } })) } }
  ] });
  const source = { name:'lookup', session, native:true, prepare:true };
  const preview = () => request('api/agents/preview', source);
  const before = await preview();
  assert.deepEqual(before.autonomous.mcp_sources, { items: 'project', records: 'account' });
  assert.doesNotMatch(JSON.stringify(before), /internal-secret|internal-command/);
  write(project, { items: spec, records: spec });
  const after = await preview();
  assert.deepEqual(after.autonomous.mcp_sources, { items: 'project', records: 'project' });
  assert.equal(after.autonomous.project, before.autonomous.project);
  assert.notEqual(after.fingerprint, before.fingerprint);
  await request('api/agents/draft', { ...source, fingerprint: before.fingerprint, send: true }, 409);
});

test('native creation supports an empty project and keeps manual projects opt-in in the studio', t => {
  const {dir,profiles,cli,save}=native(t);
  const args=['generate','answer',sample('session'),'--native'];
  const auto=cli(...args).autonomous;
  assert.equal(auto.prepared,true);
  assert.deepEqual(auto.roles,[]);
  assert.deepEqual(auto.mcp,[]);
  assert.deepEqual(auto.skills,['fabric-answer']);
  Object.assign(profiles.clients.work,{native_project:dir,project_dir:'.profile'});
  save();
  const skill=join(dir,'.profile/skills/existing');
  mkdirSync(skill,{recursive:true});
  writeFileSync(join(dir,'.profile/settings.json'),'{}');
  writeFileSync(join(skill,'SKILL.md'),'existing-skill');
  assert.deepEqual(cli(...args).autonomous.skills,['existing']);
  assert.deepEqual(cli(...args,'--prepare').autonomous.skills,['fabric-answer']);
  assert.equal(read(join(skill,'SKILL.md')),'existing-skill');
  assert.equal(existsSync(join(dir,'projects')),false);
  const ids=[...read('web/agents.html').matchAll(/\bid="([^"]+)"/g)].map(m=>m[1]);
  assert.equal(new Set(ids).size,ids.length);
});

test('dependency snapshots and targeted review preserve the independent accepted part',async t=>{
  const {answers,calls,request,git,until}=await developmentFixture(t);
  const files=['index.ts','extra.ts'];
  const edit=(path:string,old:string,value:string)=>({summary:path,edits:[{path,old,new:value}]});
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['both updated'],files,parts:files.map(f=>[f]),depends_on:[[],[1]]},
    edit('index.ts','initial','first'),edit('extra.ts','untouched','second'),
    {verdicts:[false],reason:'revise second',affected_parts:[2]},
    {instructions:'update second only'},
    edit('extra.ts','second','final'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'update both'});
  const done=await until(job.id,j=>j.state==='merged');
  const work=calls.map(c=>JSON.parse(c.messages[1].content)).filter(c=>c.specialist?.startsWith('developer'));
  assert.deepEqual(work.map(w=>w.specialist),['developer#1','developer#2','developer#2']);
  for(const w of work.slice(1)){
    assert.deepEqual(w.context.read_only_dependencies,{'index.ts':'first'});
    assert.deepEqual(Object.keys(w.context.files),['extra.ts']);
  }
  assert.equal(git('show',done.merged+':extra.ts'),'final');
  assert.equal(answers.length,0);
});

test('recovery transfers a failed scope once and reviews the replacement before merging',async t=>{
  const {answers,request,git,until,calls}=await developmentFixture(t);
  const files=['index.ts'];
  const edit=(old:string)=>({summary:'change',edits:[{path:files[0],old,new:'fixed'}]});
  const pass={verdicts:[true],reason:'ok'};
  const assign=(...slots:number[])=>({strategy:'assign',assignments:slots.map(slot=>({
    role:'developer',slot,files,instructions:'fix index '+slot,reason:'retry'
  }))});
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fix index'],files},edit('missing'),edit('missing'),edit('missing'),
    assign(1),edit('missing'),assign(4,3),edit('initial'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'fix index'});
  const done=await until(j.id,j=>j.state==='merged');
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
  const assignments=calls.map(c=>JSON.parse(c.messages[1].content)).filter(d=>d.assignment);
  assert.deepEqual(assignments.map(d=>d.assignment.slot),[1,3]);
  assert.match(assignments[1].feedback,/fix index 4/);
  assert.ok(done.history.some((e:any)=>e.role==='lead'&&e.text.includes('Конфликт назначений разрешён')));
  const roles=(await request('api/factories/'+j.id+'/usage')).ops.map((o:any)=>o.role);
  assert.equal(roles.filter((r:string)=>r==='developer').length,5);
  assert.ok(!roles.some((r:string)=>r.startsWith('developer#')));
  for(const role of ['tester','critic','github'])assert.ok(roles.indexOf(role)>roles.lastIndexOf('developer'));
  assert.equal(answers.length,0);
});

test('recovery publishes both patches when a successful developer takes over a failed assignment',async t=>{
  const {answers,request,git,until}=await developmentFixture(t);
  const files=['index.ts','extra.ts'];
  const edit=(path:string,old:string)=>({summary:path,edits:[{path,old,new:'fixed'}]});
  const handoff=(d:any)=>JSON.stringify(d.specialist==='developer#1'?{ready:true}:{files:['index.ts']});
  const invalid=edit('index.ts','missing');
  const pass={verdicts:[true],reason:'ok'};
  const dev=(slot:number,file:string)=>({role:'developer',slot,files:[file],instructions:'fix file',reason:'retry'});
  const respond=(d:any)=>JSON.stringify(d.assignment.slot===3?invalid:edit('extra.ts','untouched'));
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fix both'],files,parts:files.map(path=>[path])},
  ].map(x=>JSON.stringify(x)),handoff,handoff,...[
    {strategy:'assign',assignments:[dev(3,files[0]),dev(4,files[1])]},
  ].map(x=>JSON.stringify(x)),respond,respond,...[
    {strategy:'assign',assignments:[dev(4,files[0])]},
    edit('index.ts','initial'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'fix both'});
  const done=await until(j.id,j=>j.state==='merged');
  for(const file of files)assert.equal(git('show',done.merged+':'+file),'fixed');
  assert.equal(answers.length,0);
});

test('recovery recruits a scoped developer and still checks and reviews before publishing',async t=>{
  const {answers,request,git,until}=await developmentFixture(t);
  const files=['index.ts'];
  const edit=(old:string)=>({summary:'change',edits:[{path:files[0],old,new:'fixed'}]});
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fix index'],files},edit('missing'),edit('missing'),edit('missing'),
    {strategy:'assign',assignments:[{role:'developer',slot:2,files,instructions:'apply fix',reason:'retry'}]},
    edit('initial'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'fix index'});
  const done=await until(j.id,j=>j.state==='merged');
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
  const usage=await request('api/factories/'+j.id+'/usage');
  const roles=usage.ops.map((o:any)=>o.role);
  assert.deepEqual(roles.filter((r:string)=>r==='lead'),['lead','lead']);
  assert.equal(roles.filter((r:string)=>r==='developer').length,4);
  assert.ok(!roles.some((r:string)=>r.startsWith('developer#')));
  for(const role of ['tester','critic','github'])assert.ok(roles.indexOf(role)>roles.lastIndexOf('developer'));
  assert.equal(answers.length,0);
});
// The planner receives an isolated checkout and proposes a different scope.
const plannerFixture=(limit="",plannerModel="local")=>`
if(role==='planner#lead'){
  const option=k=>args[args.indexOf(k)+1];
  assert.equal(option('--approval-mode'),'default');
  assert.equal(option('--max-tool-calls'),'-1');
  assert.equal(option('--max-session-turns'),'42');
  assert.equal(option('--model'),${JSON.stringify(plannerModel)});
  if(option('--model')!=='local')assert.equal(option('--auth-type'),'review-profile');
  assert.ok(args.includes('--exclude-tools')&&args.includes('--safe-mode')&&args.includes('edit')&&args.includes('write_file'));
  assert.ok(!fs.existsSync('.git'));
  assert.ok(fs.existsSync('.fabric-availability'));
  assert.ok(fs.existsSync('index.ts'));
  fs.writeFileSync('index.ts','must never propagate');
  const model=option('--model'),session_id=option('--session-id');
  assert.ok(tools.includes('read_file')&&!tools.includes('edit')&&!tools.includes('write_file'));
  emit({type:'system',subtype:'init',model,session_id,tools});
  const assistant=block=>emit({type:'assistant',message:{model,content:[block]}});
  for(const id of ['1','2']){
    assistant({type:'tool_use',id,name:'read_file',input:{file_path:'index.ts'}});
    emit({type:'user',message:{content:[{type:'tool_result',tool_use_id:id,is_error:false,content:'private evidence'}]}});
  }
  const limit=${JSON.stringify(limit)};
  if(limit==='retries'){
    for(let i=0;i<3;i++)emit({type:'system',subtype:'retry',data:{reason:'network_error'}});
    process.exit(1);
  }
  if(limit==='turns'){
    for(let i=3;i<42;i++){
      assistant({type:'tool_use',id:String(i),name:'read_file',input:{file_path:'index.ts'}});
      emit({type:'user',message:{content:[{type:'tool_result',tool_use_id:String(i),is_error:false,content:'ok'}]}});
    }
    emit({type:'result',subtype:'error_max_turns',num_turns:42,is_error:true,permission_denials:[]});
    process.exit(1);
  }
  const result=JSON.stringify({findings:'trace index.ts',criteria:['proposal'],files:['extra.ts'],steps:['test']});
  assistant({type:'text',text:result});
  emit({type:'result',subtype:'success',num_turns:3,is_error:false,result,permission_denials:[],
    usage:{input_tokens:100,cache_read_input_tokens:35,output_tokens:8}});
  process.exit(0);
}
`;

test('native factory tests drafts in isolation and a guest checks the actual edited tree before merge',async t=>{
  const {profiles,settings,save}=native(t);
  const model='local-review';
  const devModel='local-code';
  Object.assign(profiles.clients,{coder:{...profiles.clients.work,model:devModel,auth_type:'code-profile'}});
  Object.assign(profiles.clients,{reviewer:{...profiles.clients.work,model,auth_type:'review-profile'}});
  save();
  const developer={tools:['read_file','edit','write_file'],skills:['implementation'],max_turns:7};
  const guest={tools:['read_file'],skills:['security'],max_turns:4};
  const team={title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'},setups:{developer}};
  // Together these files exceed the inline prompt limit. Native sessions only receive names.
  const large=['view.ts','view.test.ts'];
  const plan={criteria:['fixed'],files:['index.ts',...large],specialists:[{title:'Audit',instructions:'Inspect the change',setup:guest}]};
  writeFileSync(profiles.clients.work.bin,`#!/usr/bin/env node
const fs=require('node:fs'),assert=require('node:assert/strict');
const input=fs.readFileSync(0,'utf8'),args=process.argv.slice(2);
const option=k=>args[args.indexOf(k)+1];
const emit=o=>console.log(JSON.stringify(o));
if(option('--max-tool-calls')==='0'){
  assert.ok(input.includes('catalog'));
  assert.ok(!input.includes('max_tools'));
  emit([{type:'result',subtype:'success',is_error:false,result:JSON.stringify(${JSON.stringify(team)}),stats:{tools:{totalCalls:0}}}]);
  process.exit(0);
}
const {assignment,tools,skills,instruction}=JSON.parse(input),role=assignment.specialist;
${plannerFixture("",model)}
const strong=role==='lead'||role==='critic';
const model=option('--model');
assert.equal(model,strong?'${model}':role==='developer'?'${devModel}':'local');
assert.equal(option('--auth-type'),strong?'review-profile':role==='developer'?'code-profile':'openai');
assert.ok(fs.existsSync('root-guide.md'));
assert.ok(fs.statSync('view.test.ts').size > 320000);
assert.ok(fs.readFileSync('view.test.ts','utf8').includes('example=fixture'));
assert.ok(!input.includes('example=fixture'));
if(!['lead','developer'].includes(role)){
  assert.ok(assignment.context.patch.includes('.fabric-review.diff'));
  assert.ok(fs.readFileSync('.fabric-review.diff','utf8').includes('example=fixture'));
}
if(role==='lead'){
  assert.match(fs.readFileSync('.fabric-availability','utf8'),/root-guide.md  read only/);
  assert.ok(instruction.includes('.fabric-availability'));
}
if(role==='lead'&&!assignment.context.requester){
  assert.equal(assignment.context.strong_available,false);
  assert.equal(assignment.context.planner.findings,'trace index.ts');
  assert.match(instruction,/Use tools only to verify a specific gap/);
  assert.match(JSON.stringify(skills),/context.planner.findings/);
  assert.deepEqual(assignment.context.planner.files,['extra.ts']);
  assert.ok(!('root-guide.md' in assignment.context.available_bytes));
}
assert.ok(args.includes('--safe-mode'));
assert.ok(args.includes('save_memory'));
assert.ok(instruction.includes('save_project_memory'));
assert.deepEqual(assignment.project_memory,[]);
const setup=role==='developer'?${JSON.stringify(developer)}:role==='guest#1'?${JSON.stringify(guest)}:null;
if(setup){
  assert.deepEqual(tools,setup.tools);
  assert.deepEqual(skills.map(s=>s[0]),setup.skills);
  assert.equal(Number(option('--max-session-turns')),setup.max_turns);
}
assert.equal(Number(option('--max-tool-calls')),-1);
assert.equal(option('--approval-mode'),role==='developer'?'auto-edit':'default');
for(const name of ['read_file','grep_search','glob','edit','write_file','run_shell_command']){
  assert.equal(args.includes(name),!tools.includes(name));
}
const resumed=args.includes('--resume');
const session_id=args[args.indexOf(resumed?'--resume':'--session-id')+1];
emit({type:'system',subtype:'init',model,tools,session_id});
const assistant=b=>emit({type:'assistant',message:{model,content:[b]}});
let turns=1;
function call(name,missing=false){
  const id=String(turns++);
  assistant({type:'tool_use',name,id,input:{file_path:missing?'missing.ts':'index.ts'}});
  emit({type:'user',message:{content:[{type:'tool_result',tool_use_id:id,is_error:missing,content:missing?'file_not_found':'ok'}]}});
}
const lead=role==='lead',writer=role==='developer';
const asking=writer&&!assignment.lead_reply,consulting=lead&&assignment.context.requester;
call('read_file',asking);
if(lead||writer&&!assignment.test_result)assert.equal(fs.readFileSync('extra.ts','utf8'),'untouched');
else {
  assert.equal(fs.readFileSync('extra.ts','utf8'),'updated');
  assert.equal(fs.readFileSync('scripts/probe.ts','utf8'),'new');
}
if(writer){
  assert.ok(instruction.includes('Edit or create any necessary project'));
  assert.ok(assignment.workspace.protected.includes('root-guide.md'));
  assert.deepEqual(assignment.context.files,['index.ts','view.test.ts','view.ts']);
  assert.ok(fs.statSync('view.test.ts').size>64000);
}
const check=assignment.test_result;
const current=fs.readFileSync('index.ts','utf8');
assert.equal(current,writer&&check?(check.passed?'fixed':'broken'):lead||writer?'initial':'fixed');
if(consulting)assert.equal(assignment.context.last_tool_error.file,'missing.ts');
if(writer&&!asking){
  assert.equal(assignment.lead_reply.message,'Read index.ts');
  assert.ok(instruction.includes('{"draft":"check"}'));
  assert.ok(!instruction.includes('run_tests'));
  assert.equal(assignment.test_runs_remaining,check?(check.passed?0:1):2);
  if(check){
    assert.ok(resumed);
    assert.equal(assignment.task,undefined);
    assert.ok(assignment.handoff.already_inspected.includes('index.ts'));
    assert.deepEqual(assignment.handoff.changed,assignment.draft_files);
    assert.ok(instruction.includes(check.passed?'project check passed':'check failed'));
    assert.deepEqual(assignment.draft_files,['extra.ts','index.ts','scripts/probe.ts','view.test.ts']);
    assert.equal(check.output,current);
  }
  if(!check?.passed){
    call('edit');fs.writeFileSync('index.ts',check?'fixed':'broken');call('read_file');
    fs.writeFileSync('extra.ts','updated');
    fs.mkdirSync('scripts',{recursive:true});fs.writeFileSync('scripts/probe.ts','new');
    fs.appendFileSync('view.test.ts','// example=fixture changed'.repeat(4800));
  }
}
const result=asking?JSON.stringify({ask_lead:'Which file?'})
  :consulting?JSON.stringify({action:'advise',message:'Read index.ts'})
  :writer&&!check?.passed?JSON.stringify({draft:'check'})
  :lead?JSON.stringify(${JSON.stringify(plan)}):writer?JSON.stringify({summary:'Fixed addition',save_project_memory:'index.ts owns addition.'}):JSON.stringify({verdicts:[true],reason:'checked'});
assistant({type:'text',text:result});
emit({type:'result',subtype:'success',num_turns:turns,is_error:false,permission_denials:[],result,
  usage:resumed?{input_tokens:200,cache_read_input_tokens:100,output_tokens:16}
    :{input_tokens:100,cache_read_input_tokens:50,output_tokens:8}});
`);
  const {request,until,git,policy}=await developmentFixture(t,['/bin/sh','-c','cat index.ts && grep -q fixed index.ts'],[],undefined,settings.FABRIC_CLIENTS_FILE,{strong:'reviewer',developer:'coder'});
  const project=JSON.parse(readFileSync(policy,'utf8'));
  writeFileSync(policy,JSON.stringify({...project,paths:['*'],protected:['root-guide.md']}));
  const root=git('rev-parse','--show-toplevel');
  for(const name of large)writeFileSync(join(root,name),'// example line\n'.repeat(4500));
  writeFileSync(join(root,'view.test.ts'),'// example=fixture\n'.repeat(17000));
  writeFileSync(join(root,'root-guide.md'),'guide');
  git('add','root-guide.md',...large);
  git('commit','-qm','Prepare native assignment');
  const created=await request('api/factories/create',{message:'build a software team',client:'work'});
  assert.deepEqual(created.setups.developer,developer);
  const job=await request('api/factories/start',{team:created.id,message:'fix index.ts'});
  const done=await until(job.id,j=>j.state==='merged');
  assert.deepEqual(done.files,['index.ts','view.ts','view.test.ts','extra.ts','scripts/probe.ts']);
  assert.equal(git('show',done.merged+':extra.ts'),'updated');
  assert.equal(git('show',done.merged+':scripts/probe.ts'),'new');
  assert.equal(git('show',done.merged+':root-guide.md'),'guide');
  assert.ok(git('show',done.merged+':view.test.ts').endsWith('fixture changed'));
  assert.equal(done.lead_model,model);
  assert.equal(done.developer_model,devModel);
  assert.ok(!('developer_client' in done));
  assert.equal((await request('api/factories')).teams[0].developer_model,devModel);
  assert.ok(done.project_memory.saved.some(n=>n.role==='developer'&&n.source==='agent'&&n.text==='index.ts owns addition.'));
  assert.ok(done.history.some(e=>e.role==='developer'&&e.text==='Fixed addition'));
  const ops=done.timeline.flatMap((f:any)=>f.operations).filter((o:any)=>o.session);
  const checks=done.timeline.flatMap((f:any)=>f.operations).filter((o:any)=>o.name==='check');
  assert.deepEqual(checks.map((o:any)=>[o.role,o.ok]),[['developer',false],['developer',true],['check#project',true]]);
  assert.deepEqual(ops.slice(0,2).map(o=>o.role),['planner#lead','lead']);
  assert.equal(ops[0].session.model,model);
  assert.equal(ops[0].cached_tokens,35);
  assert.deepEqual(ops[0].session.tools.map(x=>x.name),['read_file','read_file']);
  assert.equal(ops[0].session.turns,3);
  assert.doesNotMatch(JSON.stringify(done),/private query|private evidence|must never propagate/);
  assert.equal(checks[0].error,'Проверка черновика не пройдена');
  assert.ok(done.history.some(e=>e.kind==='draft_check'&&e.text.includes('broken')));
  assert.equal(ops.filter((o:any)=>o.role==='developer').length,4);
  const [blocked,edit]=ops.filter((o:any)=>o.role==='developer');
  assert.equal(blocked.session.incidents[0].file,'missing.ts');
  assert.match(blocked.session.incidents[0].reason,/Файл не найден/);
  assert.ok(done.history.some(e=>e.kind==='consultation'&&e.recipient==='developer'));
  assert.equal(done.iteration,1);
  assert.equal(edit.session.turns,4);
  assert.deepEqual(edit.session.tools.map((x:any)=>x.name),['read_file','edit','read_file']);
  assert.equal(edit.cached_tokens,50);
  assert.deepEqual(ops.find((o:any)=>o.role==='guest#1').session.setup,guest);
  assert.ok(done.history.some((e:any)=>e.role==='guest#1'&&e.review));
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
});

for(const scenario of ['no edits','saved draft','format exhausted','handoff edits','advisor exhausted','recurring criteria','invalid examples','recovery retries','permanent failure']){
  test('native factory autonomous repair '+scenario,async t=>{
    const {profiles,settings,save}=native(t);
    const dedicated=scenario==='no edits';
    if(dedicated){
      Object.assign(profiles.clients,{coder:{...profiles.clients.work,model:'local-code',auth_type:'code-profile'}});
      save();
    }
    const team={title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}};
    writeFileSync(profiles.clients.work.bin,`#!/usr/bin/env node
const fs=require('node:fs'),assert=require('node:assert/strict');
const emit=o=>console.log(JSON.stringify(o));
const args=process.argv.slice(2);
if(args[args.indexOf('--max-tool-calls')+1]==='0'){
  emit([{type:'result',subtype:'success',is_error:false,result:JSON.stringify(${JSON.stringify(team)}),stats:{tools:{totalCalls:0}}}]);
  process.exit(0);
}
const {assignment:a,tools}=JSON.parse(fs.readFileSync(0,'utf8'));
const role=a.specialist??a.assignment?.role??'lead';
${plannerFixture()}
const model=args[args.indexOf('--model')+1];
assert.equal(model,${dedicated}&&role==='developer'?'local-code':'local');
const mode=${JSON.stringify(scenario)}, invalid=mode==='invalid examples';
const recoveryRetries=mode==='recovery retries';
const recurring=mode==='recurring criteria'||invalid||recoveryRetries;
const repair=a.task?.repair??a.repair;
const vector={criterion:1,input:'upper bound',expected:'fixed'};
const resumed=args.includes('--resume');
const session_id=args[args.indexOf(resumed?'--resume':'--session-id')+1];
emit({type:'system',subtype:'init',model,tools,session_id});
let turns=1;
function call(name,failed=false){
  const id=String(turns++);
  emit({type:'assistant',message:{model,content:[{type:'tool_use',name,id,input:{file_path:'index.ts'}}]}});
  emit({type:'user',message:{content:[{type:'tool_result',tool_use_id:id,is_error:failed,content:failed?'0 occurrences found for old_string':'ok'}]}});
}
function finish(answer){
  const result=typeof answer==='string'?answer:JSON.stringify(answer);
  emit({type:'assistant',message:{model,content:[{type:'text',text:result}]}});
  emit({type:'result',subtype:'success',is_error:false,num_turns:turns,permission_denials:[],result,
    usage:{input_tokens:100,cache_read_input_tokens:50,output_tokens:8}});
  process.exit(0);
}
if(role==='lead'){
  if(a.context?.recent_attempts){
    const attempts=a.context.recent_attempts.join(' ');
    if(mode==='permanent failure'){
      assert.match(attempts,/после двух консультаций/);
      finish({strategy:'owner',question:'Соединение недоступно после двух консультаций. Когда можно повторить запрос?'});
    }
    if((mode==='handoff edits'||mode==='advisor exhausted'))assert.match(attempts,/после двух консультаций/);
    else if(mode==='no edits')assert.match(a.context.feedback,/missed prerequisite/);
    else for(const text of ['rejected first','Add a boundary check','rejected second'])assert.ok(attempts.includes(text));
    finish({strategy:'counterexample',approach:'use a boundary case',question:'which input distinguishes the paths?'});
  }
  if(a.context?.requester){
    if((mode==='handoff edits'||mode==='advisor exhausted')){
      assert.equal(a.context.retry.cause,'tool_errors');
      const attempts=a.context.writer_attempts;
      assert.deepEqual(attempts.map(x=>[x.reads_and_searches,x.writes,x.failed_writes,x.continued]),
        a.context.previous ? [[2,1,3,false],[2,0,3,false]] : [[2,1,3,false]]);
      assert.equal(attempts[0].usage.cached_tokens,null);
      if(mode==='handoff edits'){
        assert.equal(fs.readFileSync('index.ts','utf8'),'partial');
        assert.equal(a.context.draft_ranges[0].path,'index.ts');
      }
      assert.deepEqual(a.context.handoff.already_inspected,['index.ts']);
      assert.deepEqual(a.context.handoff.changed,['index.ts']);
      assert.match(a.context.question,/Не найден точный фрагмент/);
      finish({action:'advise',session:'new',message:'Read only the changed line'});
    }
    assert.equal(a.context.retry.retries,3);
    finish({action:'advise',message:'Focus on the failed example'});
  }
  if(a.catalog){
    if(recurring)assert.deepEqual(repair.cases,invalid?[]:[vector]);
    if(recoveryRetries&&a.attempts.length){
      assert.equal(a.remaining,1);
      assert.equal(a.attempts.length,1);
      assert.ok(a.attempts[0].refusals.length);
      assert.match(a.feedback,/Пересмотри назначение/);
      assert.match(a.feedback,/rejected third/);
    }
    finish({strategy:'assign',assignments:[{role:'developer',slot:1,files:['index.ts'],instructions:'fix index',reason:'repair'}]});
  }
  if(a.context?.feedback){
    if(repair)assert.deepEqual(repair.cases,invalid?[]:[vector]);
    finish({instructions:'Add a boundary check'});
  }
  finish({criteria:['fixed'],files:['index.ts']});
}
call('read_file');
const current=fs.readFileSync('index.ts','utf8');
if(role==='advisor#recovery'){
  assert.equal(current,(mode==='handoff edits'||mode==='advisor exhausted')?'partial':mode==='no edits'?'rejected':'second');
  assert.ok(!tools.includes('edit')&&!tools.includes('write_file'));
  assert.equal(a.context.strategy,'counterexample');
  if(mode==='advisor exhausted'){
    const limit=Number(args[args.indexOf('--max-session-turns')+1]);
    assert.ok(limit>0&&limit<=6);
    while(turns<=limit) call('read_file');
    process.exit(1);
  }
  finish({finding:'missed edge',recommendation:'handle the upper bound',verification:'repeat the edge case'});
}
if(a.context?.boundary_review){
  assert.equal(role,'tester');
  assert.ok(!tools.includes('edit'));
  assert.equal(current,'second');
  assert.deepEqual(repair.repeated,[1]);
  assert.equal(repair.reports.length,2);
  assert.match(repair.reports[1].reason,/first/);
  finish(invalid?{verdicts:[true]}:{cases:[vector]});
}
if(repair)assert.deepEqual(repair.cases,invalid?[]:[vector]);
if(role==='developer'){
  if((mode==='handoff edits'||mode==='advisor exhausted')){
    if(a.context?.work_in_progress){
      assert.deepEqual(a.context.work_in_progress.changed,['index.ts']);
      assert.equal(a.context.work_in_progress.ranges[0].first_line,1);
      assert.equal(current,'partial');
      if(mode==='advisor exhausted'){
        assert.match(a.context.feedback,/use a boundary case/);
        assert.match(a.context.feedback,/which input distinguishes/);
      }else assert.match(a.context.feedback,/handle the upper bound/);
      call('edit');
      fs.writeFileSync('index.ts','fixed');
      finish({summary:'Continued checkpoint'});
    }
    if(!a.lead_reply){
      assert.equal(current,'initial');
      call('edit');
      fs.writeFileSync('index.ts','partial');
    }else{
      assert.ok(!resumed);
      assert.equal(current,'partial');
      assert.deepEqual(a.handoff.already_inspected,['index.ts']);
      assert.deepEqual(a.draft_files,['index.ts']);
    }
    call('edit',true); call('read_file'); call('edit',true); call('edit',true);
    process.exit(1);
  }
  if(current==='second'&&!invalid)assert.match(a.context.feedback,/handle the upper bound/);
  if(mode==='no edits'&&current==='initial'){
    assert.equal(Number(args[args.indexOf('--max-session-turns')+1]),42);
    call('edit');
    fs.writeFileSync('index.ts','rejected');
    finish({summary:'First attempt'});
  }
  if(mode==='no edits'&&a.assignment){
    assert.equal(current,'rejected');
    assert.match(a.feedback,/missed prerequisite/);
    assert.match(a.feedback,/handle the upper bound/);
    fs.writeFileSync('repair.ts','covered');
  }
  const interrupted=recoveryRetries&&(resumed||(a.assignment&&!a.feedback.includes('Пересмотри назначение')));
  if(interrupted||(!recurring&&(!a.assignment||mode==='permanent failure'))){
    if((mode==='saved draft'||mode==='format exhausted')&&!a.lead_reply){
      call('edit');
      fs.writeFileSync('index.ts','fixed');
    }
    for(let i=0;i<3;i++)emit({type:'system',subtype:'retry',data:{reason:'network_error'}});
    process.exit(1);
  }
  if(a.assignment&&recurring)assert.equal(repair.reports.length,3);
  const next=recurring?({initial:'first',first:'second',second:'third',third:'fixed'})[current]:'fixed';
  call('edit');
  fs.writeFileSync('index.ts',next);
  finish({summary:'Implemented revision'});
}
if((mode==='saved draft'||mode==='format exhausted')&&role==='tester'){
  if(!a.retry_review_format)finish('incomplete verdict');
  assert.ok(resumed);
  assert.equal(args[args.indexOf('--max-session-turns')+1],'2');
  assert.equal(a.context.patch,undefined);
  if(a.retry_review_format===1)finish('still incomplete');
  assert.equal(a.retry_review_format,2);
  if(mode==='format exhausted')finish('still incomplete');
  finish('Verification complete.\\n\\n'+JSON.stringify({verdicts:[true],reason:'checked '+current}));
}
if(role==='critic'&&current==='rejected')finish({verdicts:[false],reason:'missed prerequisite'});
if(recurring&&role==='critic'&&current!=='fixed')finish({verdicts:[false],reason:'rejected '+current});
finish({verdicts:[true],reason:'checked '+current});
`);
    const {request,until,git,policy}=await developmentFixture(t,undefined,[],undefined,settings.FABRIC_CLIENTS_FILE,dedicated?{developer:'coder'}:{});
    if(scenario==='no edits'||scenario==='handoff edits')writeFileSync(policy,JSON.stringify({...JSON.parse(readFileSync(policy,'utf8')),paths:['*']}));
    const created=await request('api/factories/create',{message:'build a software team',client:'work'});
    const recurring=scenario==='recurring criteria'||scenario==='invalid examples'||scenario==='recovery retries';
    // These cases intentionally cross three review returns to exercise specialist recovery.
    const job=await request('api/factories/start',{team:created.id,message:'fix index.ts',return_limit:recurring?5:3,adaptive_recovery:scenario!=='invalid examples'});
    const stopped=scenario==='permanent failure'||scenario==='format exhausted';
    const done=await until(job.id,j=>j.state===(stopped?'paused':'merged'));
    if(scenario==='no edits'){
      assert.ok(done.files.includes('repair.ts'));
      assert.equal(git('show',done.merged+':repair.ts'),'covered');
    }
    const events=(kind:string)=>done.history.filter((e:any)=>e.kind===kind);
    const ops=done.timeline.flatMap((f:any)=>f.operations);
    if(scenario==='format exhausted'){
      assert.equal(done.stage,'test');
      assert.ok(done.tree);
      assert.equal(events('review_format').length,2);
      assert.equal(events('review_format_failed').length,1);
      assert.equal(events('consultation').filter((e:any)=>e.role==='tester').length,0);
      assert.deepEqual(ops.filter((o:any)=>o.role==='tester'&&o.name==='model').map((o:any)=>o.ok),[false,false,false]);
      return;
    }
    assert.equal(events('retry_reassignment').length,Number(stopped||scenario==='no edits'||scenario==='recovery retries'));
    assert.equal(events('draft_submitted').length,Number(scenario==='saved draft'));
    if(scenario==='saved draft'){
      assert.equal(events('review_format').length,2);
      assert.equal(events('consultation').filter((e:any)=>e.role==='tester').length,0);
      assert.deepEqual(ops.filter((o:any)=>o.role==='tester'&&o.name==='model').map((o:any)=>o.ok),[false,false,true]);
    }
    if(scenario==='recovery retries'){
      assert.equal(ops.filter((o:any)=>o.role==='developer'&&o.session?.retries===3&&!o.ok).length,3);
      assert.ok(done.history.some((e:any)=>e.text.includes('попытка 2 из 3')));
    }
    const invited=Number(scenario==='handoff edits'||scenario==='no edits'||recurring&&scenario!=='invalid examples');
    assert.equal(events('specialist_advice').length,invited);
    assert.equal(ops.filter((o:any)=>o.role==='advisor#recovery'&&o.ok).length,invited);
    assert.equal(events('boundary_review').length,Number(recurring));
    if(stopped){
      assert.equal(done.needs_clarification,true);
      assert.equal(events('strategy_started').length,1);
      assert.equal(done.history.at(-1).kind,'advisory_question');
      assert.match(done.history.at(-1).text,/Соединение недоступно после двух консультаций/);
      assert.equal(git('show','main:index.ts'),'initial');
      return;
    }
    assert.equal(git('show',done.merged+':index.ts'),'fixed');
    for(const role of ['check#project','tester','critic'])assert.ok(ops.some((o:any)=>o.role===role&&o.ok));
    if(scenario==='advisor exhausted'){
      assert.equal(events('strategy_started').length,1);
      assert.equal(events('advisory_question').length,0);
      assert.equal(events('strategy_fallback').length,1);
      assert.deepEqual(events('strategy_fallback')[0].inspected,['index.ts']);
      assert.equal(ops.filter((o:any)=>o.role==='advisor#recovery'&&!o.ok).length,1);
    }
    if(scenario==='handoff edits'||scenario==='advisor exhausted'){
      assert.equal(events('draft_checkpoint').length,1);
      assert.equal(ops.filter((o:any)=>o.role==='developer'&&o.error?.includes('неудачные попытки')).length,3);
      assert.equal(events('consultation').filter((e:any)=>e.recipient==='developer').length,2);
    }else if(recurring){
      assert.equal(events('rework').length,3);
      const audit=events('boundary_review')[0];
      if(scenario==='invalid examples')assert.deepEqual(audit.cases,[]);
      else assert.equal(audit.cases[0].input,'upper bound');
    }else{
      assert.equal(ops.filter((o:any)=>o.role==='developer'&&o.session?.retries===3&&!o.ok).length,3);
    }
  });
}

for(const scenario of ['turns','missing result','retries','pause','specialist','blocked tool'])test('native factory session limits '+scenario,async t=>{
  const specialist=scenario==='specialist';
  const pause=scenario==='pause'||specialist,retry=scenario==='retries',missing=scenario==='missing result';
  const blocked=scenario==='blocked tool';
  const {profiles,settings}=native(t);
  const gate=profiles.clients.work.bin+'.turn';
  const developer={tools:['read_file','edit','write_file'],skills:['implementation'],max_turns:retry||blocked?4:2,max_tools:5};
  // Legacy profiles may still include max_tools. Even the tester can make multiple calls.
  const tester={tools:['read_file'],skills:['testing'],max_turns:2,max_tools:1};
  const team={title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'},setups:{developer,tester}};
  writeFileSync(profiles.clients.work.bin,`#!/usr/bin/env node
const fs=require('node:fs'),assert=require('node:assert/strict');
const input=fs.readFileSync(0,'utf8'),args=process.argv.slice(2);
const option=k=>Number(args[args.indexOf(k)+1]);
const emit=o=>console.log(JSON.stringify(o));
if(option('--max-tool-calls')===0){
  emit([{type:'result',subtype:'success',is_error:false,result:JSON.stringify(${JSON.stringify(team)}),stats:{tools:{totalCalls:0}}}]);
  process.exit(0);
}
const {assignment,tools,limits}=JSON.parse(input),role=assignment.specialist;
${plannerFixture(scenario)}
assert.equal(option('--max-tool-calls'),-1);
assert.equal(limits.max_tools,undefined);
assert.equal(option('--max-session-turns'),limits.max_turns);
const resumed=args.includes('--resume');
const session_id=args[args.indexOf(resumed?'--resume':'--session-id')+1];
emit({type:'system',subtype:'init',model:'local',tools,session_id});
assert.equal(args.includes('--session-id'),!resumed);
assert.ok(!args.includes('--continue'));
assert.match(session_id,/^[0-9a-f-]{36}$/);
if(role==='developer'||role==='tester'){
  const record=${JSON.stringify(gate)}+role;
  if(assignment.lead_reply){
    const original=JSON.parse(fs.readFileSync(record,'utf8'));
    const reuse=role!=='developer'||!${retry};
    assert.equal(resumed,reuse);
    assert.equal(session_id===original.id,reuse);
    if(reuse)assert.equal(process.cwd(),original.path);
  }else{
    assert.ok(!resumed);
    fs.writeFileSync(record,JSON.stringify({id:session_id,path:process.cwd()}));
  }
}else assert.ok(!resumed);
const assistant=b=>emit({type:'assistant',message:{model:'local',content:[b],
  usage:b.id==='1'?{prompt_tokens:40,prompt_cache_hit_tokens:15,completion_tokens:3}
    :{input_tokens:40,cache_read_input_tokens:15,output_tokens:3}}});
let turns=1;
function call(name){
  const id=String(turns++);
  emit({type:'assistant',message:{model:'local',content:[{type:'thinking'}],usage:{input_tokens:0,output_tokens:0}}});
  assistant({type:'tool_use',name,id,input:{file_path:'index.ts'}});
  emit({type:'user',message:{content:[{type:'tool_result',tool_use_id:id,is_error:false,content:'ok'}]}});
  if(!${pause}&&role==='developer'&&!assignment.lead_reply){
    const deadline=Date.now()+15000;
    while(!fs.existsSync(${JSON.stringify(gate)}+id)&&Date.now()<deadline)
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,25);
  }
}
call('read_file');
const usage={input_tokens:100,cache_read_input_tokens:50,output_tokens:8};
let result=JSON.stringify({verdicts:[true],reason:'checked'});
const file=fs.readFileSync('index.ts','utf8');
if(role==='lead'){
  const {requester,limit,previous}=assignment.context;
  if(assignment.context.recent_attempts){
    assert.equal(assignment.context.recipient,'tester');
    result=JSON.stringify({strategy:'diagnose',approach:'inspect the diff',question:'what evidence is enough?'});
  }else if(!requester){
    if(${retry||scenario==='turns'}){
      assert.equal(assignment.context.planner.blocked,${retry}?'retries':'turns');
      assert.match(assignment.context.planner.question,/лимит/);
    }
    result=JSON.stringify({criteria:['fixed'],files:['index.ts']});
  }else if(requester==='developer'){
    assert.equal(file,'initial');
    assert.deepEqual(assignment.context.tools,['read_file','edit']);
    assert.match(assignment.context.question,/Сохранён черновик/);
    if(${blocked}){
      assert.equal(limit,undefined);
      assert.match(assignment.context.question,/Инструмент вне назначения · run_shell_command/);
      result=JSON.stringify({action:'advise',message:'Verify the draft'});
    }else if(${retry}){
      assert.equal(limit,undefined);
      assert.equal(assignment.context.retry.retries,3);
      assert.deepEqual(assignment.context.resume,{default:'continue',choices:['continue','new']});
      assert.equal(assignment.context.retry.recent_calls.at(-1).name,'edit');
      assert.match(assignment.context.question,/Ошибка соединения/);
      result=JSON.stringify({action:'advise',session:'new',message:'Verify the draft'});
    }else{
      assert.equal(limit.exhausted,'turns');
      assert.equal(limit.max_turns,2);
      result=JSON.stringify({action:'increase',max_turns:5,message:'Verify the draft'});
    }
  }else{
    assert.equal(requester,'tester');
    assert.equal(limit.exhausted,'turns');
    assert.deepEqual(limit.used,{tools:2,turns:2});
    assert.equal(limit.max_turns,2);
    assert.equal(limit.max_tools,undefined);
    assert.deepEqual(limit.ceiling,{max_turns:42});
    result=JSON.stringify(!previous||${pause}
      ?{action:'advise',message:'Focus on index.ts'}
      :{action:'increase',max_turns:3,session:'continue',message:'Check both files'});
  }
}else if(role==='developer'){
  if(!assignment.lead_reply){
    call('edit');
    fs.writeFileSync('index.ts','fixed');
    if(${blocked}){
      assistant({type:'tool_use',name:'run_shell_command',id:'blocked',input:{command:'hidden secret'}});
    }else if(${retry}){
      for(let i=0;i<3;i++)emit({type:'system',subtype:'retry',data:{reason:'network_error',message:'hidden secret'}});
    }else if(!${missing}){
      emit({type:'result',subtype:'error_max_turns',num_turns:turns,is_error:true,permission_denials:[],usage});
    }
    process.exit(1);
  }
  assert.equal(limits.max_turns,${retry||blocked}?4:5);
  if(${retry})assert.equal(assignment.lead_reply.retry.retries,3);
  assert.equal(file,'fixed');
  assert.deepEqual(assignment.draft_files,['index.ts']);
  assert.deepEqual(assignment.draft_ranges,[{path:'index.ts',first_line:1,last_line:1}]);
  result=JSON.stringify({ready:true});
}else if(role==='advisor#recovery'){
  assert.equal(file,'fixed');
  assert.deepEqual(tools,['read_file']);
  result=JSON.stringify({finding:'patch supplied',recommendation:'use the patch',verification:'compare the changed line'});
}else if(role==='tester'&&assignment.context.specialist_advice){
  assert.match(assignment.context.specialist_advice.recommendation,/use the patch/);
  assert.equal(limits.max_turns,2);
}else if(role==='tester'){
  assert.equal(file,'fixed');
  assert.equal(assignment.workspace.root_manifests['package.json'],false);
  assert.deepEqual(tools,['read_file']);
  if(limits.max_turns===2){
    if(assignment.lead_reply)assert.equal(assignment.lead_reply.message,'Focus on index.ts');
    call('read_file');
    process.exit(1);
  }
  assert.equal(limits.max_turns,3);
  assert.match(assignment.lead_reply.message,/Check both files/);
  call('read_file');
}
assistant({type:'text',text:result});
emit({type:'result',subtype:'success',num_turns:turns,is_error:false,permission_denials:[],result,usage});
`);
  const {request,until,git,url}=await developmentFixture(t,undefined,[],undefined,settings.FABRIC_CLIENTS_FILE);
  const created=await request('api/factories/create',{message:'build a software team',client:'work'});
  // Disconnect before work starts, then replay every turn after guard drop.
  const endpoint=url+'api/factories/watch/events?turns=1';
  let cursor='';
  if(scenario==='turns'){
    const initial=await fetch(endpoint,{signal:AbortSignal.timeout(10000)});
    const stream=initial.body!.pipeThrough(new TextDecoderStream()).getReader();
    let data='';
    while(!data.includes('\n\n'))data+=(await stream.read()).value;
    cursor=data.match(/^id: *(.*)$/m)![1];
    await stream.cancel();
  }
  const job=await request('api/factories/start',{team:created.id,message:'fix index.ts',adaptive_recovery:scenario!=='pause'});
  let liveId:string|undefined;
  if(!pause)for(const turn of [1,2]){
    let usage;
    for(let i=0;i<200;i++){
      const {teams}=await request('api/factories');
      usage=teams[0].jobs.find((j:any)=>j.id===job.id).activity.developer?.usage;
      if(usage?.turns===turn)break;
      await delay(50);
    }
    assert.equal(usage?.turns,turn);
    assert.deepEqual([usage.input_tokens,usage.cached_tokens,usage.output_tokens,usage.tokens],
      [40*turn,15*turn,3*turn,43*turn]);
    assert.equal(usage.stage,'develop');
    liveId??=usage.id;
    assert.ok(liveId&&liveId===usage.id);
    const report=await request('api/factories/'+job.id+'/usage');
    assert.ok(!report.ops.some((o:any)=>o.role==='developer'));
    writeFileSync(gate+turn,'ok');
  }
  const done=await until(job.id,j=>j.state===(pause&&!specialist?'paused':'merged'));
  const ops=done.timeline.flatMap((f:any)=>f.operations).filter((o:any)=>o.session);
  assert.deepEqual(ops.filter((o:any)=>o.role==='planner#lead').map((o:any)=>o.ok),
    [!retry&&scenario!=='turns']);
  const dev=ops.filter((o:any)=>o.role==='developer');
  assert.equal(!!dev[1].session.resumed,!retry);
  assert.equal(done.history.find(e=>e.kind==='consultation'&&e.recipient==='developer').session,retry?'new':'continue');
  // On resume, ignore the CLI's cumulative result and charge just two fresh turns.
  assert.deepEqual([dev[1].input_tokens,dev[1].cached_tokens,dev[1].output_tokens],retry?[100,50,8]:[80,30,6]);
  assert.deepEqual(dev.map(o=>o.session.setup.max_turns),retry||blocked?[4,4]:[2,5]);
  assert.deepEqual(dev[0].session.usage_by_turn.map(u=>[u.turns,u.tokens,u.cached_tokens]),
    blocked?[[1,43,15],[2,43,15],[3,43,15]]:[[1,43,15],[2,43,15]]);
  assert.equal(dev[0].session.turns,retry||blocked?3:2);
  assert.equal(dev[0].error,blocked?'Инструмент вне назначения · run_shell_command':
    retry?'Достигнут лимит повторов запроса':'Исчерпан лимит ходов');
  if(blocked){
    assert.equal(dev[0].tokens,129);
    assert.equal(dev[0].partial_tokens,undefined);
    assert.equal(dev[0].session.tools.length,2);
    assert.ok(!JSON.stringify(done).includes('hidden secret'));
  }else if(retry){
    assert.equal(dev[0].session.incidents.length,3);
    assert.equal(dev[0].partial_tokens,true);
    assert.deepEqual([dev[0].input_tokens,dev[0].cached_tokens,dev[0].tokens],[80,30,86]);
    assert.ok(!JSON.stringify(done).includes('hidden secret'));
  }else assert.equal(dev[0].cached_tokens,missing?30:50);
  if(!pause)assert.equal(dev[0].id,liveId);
  if(scenario==='turns'){
    const response=await fetch(endpoint,{headers:{'Last-Event-ID':cursor},signal:AbortSignal.timeout(10000)});
    const reader=response.body!.pipeThrough(new TextDecoderStream()).getReader();
    let data='';
    while(!data.includes('data: refresh'))data+=(await reader.read()).value;
    await reader.cancel();
    const events=data.split('\n\n').filter(row=>row.includes('event: turn'))
      .map(row=>JSON.parse(row.match(/^data: *(.*)$/m)![1]));
    assert.deepEqual(events.filter(e=>e.signal.usage.id===liveId).map(e=>e.signal.usage.turns),[1,2]);
    assert.ok(events.every(e=>e.job===job.id));
    assert.deepEqual(dev[0].session.tools.map(x=>x.turn),[1,2]);
  }
  const reviews=ops.filter((o:any)=>o.role==='tester');
  assert.deepEqual(reviews.map(o=>!!o.session.resumed),specialist?[false,true,true,false]:[false,true,true]);
  assert.deepEqual(reviews.map(o=>o.session.setup.max_turns),specialist?[2,2,2,2]:[2,2,pause?2:3]);
  assert.ok(reviews.every(o=>o.session.setup.max_tools===undefined));
  assert.equal(reviews[0].session.tools.length,2);
  assert.equal(reviews[0].error,'Исчерпан лимит ходов');
  assert.deepEqual([reviews[0].input_tokens,reviews[0].cached_tokens,reviews[0].output_tokens,reviews[0].tokens],[80,30,6,86]);
  assert.equal(done.history.filter(e=>e.kind==='consultation'&&e.recipient==='tester').length,2);
  assert.ok(!done.history.some(e=>e.kind==='retry'));
  assert.equal(done.iteration,1);
  if(specialist){
    const consultations=ops.filter((o:any)=>o.role==='advisor#recovery');
    assert.equal(consultations.length,1);
    assert.equal(consultations[0].cached_tokens,50);
    assert.equal(done.history.find(e=>e.kind==='specialist_advice').recipient,'tester');
  }
  if(pause&&!specialist)assert.match(JSON.stringify(done.history.at(-1)),/после двух консультаций/);
  else assert.equal(git('show',done.merged+':index.ts'),'fixed');
});

test('development streams use the selected profile and preserve literal file references', t => {
  const { dir, profiles, settings } = native(t);
  const policy = join(dir, 'policy.json');
  writeFileSync(policy, JSON.stringify({
    repository: 'example/project', base: 'main', paths: ['src/'], check: ['/bin/true']
  }));
  const message = 'Test the literal "dev@example.invalid" and @src/main.rs';
  const team = { title: 'Team', roles: { lead: 'plan', developer: 'develop', tester: 'test', critic: 'review' } };
  const events = [
    { type: 'system', subtype: 'init', model: 'local' },
    { type: 'stream_event', event: { type: 'message_start', message: { model: 'local' } } },
    { type: 'stream_event', event: { type: 'content_block_start', index: 0, content_block: { type: 'text' } } },
    { type: 'stream_event', event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: JSON.stringify(team) } } },
    { type: 'stream_event', event: { type: 'content_block_stop', index: 0 } },
    { type: 'assistant', message: { model: 'local', content: [{ type: 'text', text: JSON.stringify(team) }] } },
    { type: 'stream_event', event: { type: 'message_stop' } },
    { type: 'result', subtype: 'success', is_error: false, num_turns: 1, permission_denials: [], result: JSON.stringify(team) },
  ];
  writeFileSync(profiles.clients.work.bin, `#!/usr/bin/env node
const input = require('node:fs').readFileSync(0,'utf8');
const args = process.argv.slice(2);
if (input.includes('@') || JSON.parse(input.split('\\nuser:\\n')[1].split('\\n')[0]).request !== ${JSON.stringify(message)}) process.exit(1);
if (args[args.indexOf('--output-format')+1] !== 'stream-json' || !args.includes('--include-partial-messages')) process.exit(2);
if (args.includes('--approval-mode') || !args.includes('--safe-mode') || args[args.indexOf('--max-tool-calls')+1] !== '0') process.exit(3);
process.stdout.write(${JSON.stringify(events.map(e => JSON.stringify(e)).join('\n'))});
`);
  const result = JSON.parse(execFileSync(bin, ['--home', home(t), 'mcp', '--development'], {
    env: { ...settings, FABRIC_DEVELOPMENT_FILE: policy, FABRIC_DEVELOPMENT_STREAM: 'other, work', FABRIC_DEVELOPMENT_AUTO_EDIT: '' },
    encoding: 'utf8', input: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call',
      params: { name: 'factory_create', arguments: { message, client: 'work' } } }) + '\n',
  })).result;
  assert.ok(!result.isError);
});

test('recovery hands off an accepted file and reruns consumers against the new snapshot',async t=>{
  const {answers,calls,request,git,until}=await developmentFixture(t);
  const files=['index.ts','extra.ts'];
  const edit=(path:string,old:string,value:string)=>({summary:path,edits:[{path,old,new:value}]});
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['both updated'],files,parts:files.map(f=>[f]),depends_on:[[],[1]]},
    edit('index.ts','initial','first'),
    {files:['index.ts']},
    {strategy:'assign',assignments:files.map((path,i)=>({
      role:'developer',slot:i+1,files:[path],instructions:'fix '+path,reason:'shared interface'
    }))},
    edit('index.ts','first','updated'),edit('extra.ts','untouched','proposed'),
    edit('extra.ts','proposed','verified'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'update both'});
  const done=await until(j.id,j=>j.state==='merged');
  const data=calls.map(c=>JSON.parse(c.messages[1].content));
  const lead=data.find(d=>d.handoff);
  assert.deepEqual(lead.handoff.stalled_files,['extra.ts']);
  assert.deepEqual(lead.handoff.requested,['index.ts']);
  assert.deepEqual(lead.handoff.available_from_completed,['index.ts']);
  assert.equal(lead.patch_bytes.limit,110000);
  assert.ok(lead.patch_bytes.current.files['index.ts']>0);
  assert.deepEqual(data.filter(d=>d.assignment).map(d=>d.files),[{'index.ts':'first'},{'extra.ts':'untouched'}]);
  const last=data.filter(d=>d.specialist?.startsWith('developer')).at(-1);
  assert.deepEqual(last.context.read_only_dependencies,{'index.ts':'updated'});
  assert.deepEqual(last.context.files,{'extra.ts':'proposed'});
  assert.ok(done.history.some((e:any)=>e.kind==='handoff'&&e.from_parts?.[0]===1&&e.to_part===2));
  assert.equal(git('show',done.merged+':index.ts'),'updated');
  assert.equal(git('show',done.merged+':extra.ts'),'verified');
  assert.equal(answers.length,0);
});

test('recovery reports rejected patch sizes and keeps the accepted sibling while reducing a proposal',async t=>{
  const {answers,calls,request,git,until}=await developmentFixture(t);
  const files=['index.ts','extra.ts'];
  const edit=(path:string,old:string,value:string)=>({summary:path,edits:[{path,old,new:value}]});
  const pass={verdicts:[true],reason:'ok'};
  const assign=(...paths:string[])=>({strategy:'assign',assignments:paths.map(path=>({
    role:'developer',slot:files.indexOf(path)+1,files:[path],instructions:'fix '+path,reason:'fit patch'
  }))});
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['both updated'],files,parts:files.map(f=>[f]),depends_on:[[],[1]]},
    edit('index.ts','initial','first'),{files:['index.ts']},
    assign(...files),edit('index.ts','first','fixed'),edit('extra.ts','untouched','abc\n'.repeat(14000)),
    assign('extra.ts'),edit('extra.ts','untouched','compact'),
    {ready:true},pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'update both'});
  const done=await until(j.id,j=>j.state==='merged');
  const leads=calls.map(c=>JSON.parse(c.messages[1].content)).filter(d=>d.handoff);
  assert.equal(leads.length,2);
  assert.ok(leads[1].patch_bytes.rejected.files['extra.ts']>64000);
  assert.deepEqual(leads[0].patch_bytes.current,leads[1].patch_bytes.current);
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
  assert.equal(git('show',done.merged+':extra.ts'),'compact');
  assert.equal(answers.length,0);
});

test('recovery narrows the context of a group after feedback',async t=>{
  const {answers,calls,request,git,until,policy}=await developmentFixture(t);
  const files=['base.ts','index.ts','extra.ts'];
  const project=JSON.parse(readFileSync(policy,'utf8'));
  writeFileSync(policy,JSON.stringify({...project,paths:files}));
  const root=git('rev-parse','--show-toplevel');
  writeFileSync(join(root,'index.ts'),'// source line\n'.repeat(5000));
  writeFileSync(join(root,'base.ts'),'initial');
  git('add','base.ts','index.ts');
  git('commit','-qm','Prepare context');
  const edit=(path:string,old:string,value:string)=>({summary:path,edits:[{path,old,new:value}]});
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['both updated'],files,parts:[['base.ts'],['index.ts','extra.ts']],depends_on:[[],[1]]},
    edit('base.ts','initial','first'),edit('extra.ts','untouched','draft\n'+'// detail\n'.repeat(5500)),
    {verdicts:[false],reason:'revise extra',affected_parts:[2]},
    {instructions:'fix the draft'},
    {strategy:'assign',assignments:[{role:'developer',slot:1,files:['extra.ts'],instructions:'fix draft',reason:'targeted edit'}]},
    edit('extra.ts','draft','verified'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'update both'});
  const done=await until(j.id,j=>j.state==='merged');
  const data=calls.map(c=>JSON.parse(c.messages[1].content));
  const lead=data.find(d=>d.handoff);
  assert.ok(lead.file_bytes['index.ts']+lead.file_bytes['extra.ts']>lead.max_assignment_bytes);
  assert.deepEqual(Object.keys(data.find(d=>d.assignment).files),['extra.ts']);
  assert.ok(git('show',done.merged+':extra.ts').startsWith('verified'));
  assert.equal(answers.length,0);
});

test('recovery starts a second round, verifies requested files and reviews the final patch',async t=>{
  const {answers,request,git,until,calls}=await developmentFixture(t);
  const files=['index.ts'];
  const edit=(path:string,old:string)=>({summary:'change',edits:[{path,old,new:'fixed'}]});
  const bad=edit('index.ts','missing');
  const pass={verdicts:[true],reason:'ok'};
  const assign=(slot:number,files:string[])=>({strategy:'assign',assignments:[{
    role:'developer',slot,files,instructions:'fix file',reason:'retry'
  }]});
  const select=(...files:string[])=>({strategy:'request_files',files,reason:'integration'});
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fix project'],files},bad,bad,bad,
    assign(1,files),bad,assign(2,files),bad,assign(3,files),bad,
    select('outside.ts','extra.ts'),select('extra.ts'),
    assign(4,['index.ts','extra.ts']),edit('extra.ts','untouched'),pass,pass,
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'fix project'});
  const done=await until(j.id,j=>j.state==='merged');
  const rounds=calls.map(c=>JSON.parse(c.messages[1].content)).filter(d=>d.previous_round);
  assert.deepEqual(rounds.map(d=>d.files),[files,files,['index.ts','extra.ts']]);
  assert.deepEqual(rounds[0].previous_round.strategies,['assign','assign','assign']);
  assert.equal(rounds[0].temporary[0].assignment.slot,3);
  assert.deepEqual(rounds[0].attempts,[]);
  assert.equal(rounds[0].round,2);
  assert.ok(done.history.some((e:any)=>e.kind==='retry'&&e.round===2));
  assert.equal(git('show',done.merged+':extra.ts'),'fixed');
  assert.equal(answers.length,0);
});

test('parallel recovery starts both developers and releases a review before the unrelated writer finishes',async t=>{
  const {answers,request,git,until}=await developmentFixture(t);
  const files=['index.ts','extra.ts'];
  const edit=(path:string,old:string)=>({summary:path,edits:[{path,old,new:'fixed'}]});
  const handoff=(d:any)=>JSON.stringify(d.specialist==='developer#1'?{ready:true}:{files:['index.ts']});
  const pass={verdicts:[true],reason:'ok'};
  const task=(role:string,slot:number,path:string)=>({role,slot,files:[path],instructions:'fix or verify',reason:'retry'});
  let release!:()=>void;
  const gate=new Promise<void>(resolve=>{release=resolve});
  t.after(()=>release());
  const respond=async (d:any)=>{
    if(d.assignment.role==='tester'){
      assert.deepEqual(d.files,{'extra.ts':'fixed'});
      release();
      return JSON.stringify(pass);
    }
    if(d.assignment.slot===1){
      await gate;
      return JSON.stringify(edit('index.ts','initial'));
    }
    return JSON.stringify(edit('extra.ts','untouched'));
  };
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fix both'],files,parts:files.map(path=>[path])},
  ].map(x=>JSON.stringify(x)),handoff,handoff,...[
    {strategy:'assign',assignments:[task('tester',1,files[1]),task('developer',1,files[0]),task('developer',2,files[1])]}
  ].map(x=>JSON.stringify(x)),respond,respond,respond,JSON.stringify(pass),JSON.stringify(pass));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'fix both'});
  const done=await until(j.id,j=>j.state==='merged');
  const snapshots=done.timeline.map((f:any)=>f.workers.recovery).filter(Boolean);
  assert.ok(snapshots.some((rows:any[])=>rows[1]?.status==='waiting'&&rows[1].waiting_for.join()==='developer#2'&&
    rows[2].status==='running'&&rows[3].status==='running'));
  assert.ok(snapshots.some((rows:any[])=>rows[1]?.status==='running'&&rows[2].status==='running'&&rows[3].status==='passed'));
  for(const file of files)assert.equal(git('show',done.merged+':'+file),'fixed');
  assert.equal(answers.length,0);
});

async function admissionFixture(t:TestContext,changes:object){
  const fixture=await developmentFixture(t);
  const {answers,policy,request}=fixture;
  writeFileSync(policy,JSON.stringify({...JSON.parse(readFileSync(policy,'utf8')),...changes}));
  const pass={verdicts:[true],reason:'ok'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fixed'],files:['index.ts']},
    {summary:'edit',edits:[{path:'index.ts',old:'initial',new:'fixed'}]},
    pass,pass
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index'});
  return {...fixture,id:job.id,pr:join(policy,'..','pr')};
}

test('PR admission waits for registration on a clean PR and merges exactly once',async t=>{
  const merge={mode:'github',timeout_seconds:120,required:[
    {name:'build',app_id:42,paths:['index.ts']},
    {name:'other',app_id:45,paths:['extra.ts']}
  ]};
  const {id,until,pr,request,calls}=await admissionFixture(t,{merge,max_iterations:1});
  assert.deepEqual((await request('api/factories')).target.merge,merge);
  const waiting=await until(id,j=>j.history.some((e:any)=>e.text.includes('Ожидаю CI')));
  assert.equal(waiting.pr,7);
  assert.equal(waiting.remaining_iterations,0);
  assert.match(waiting.history.at(-1).text,/build/);
  assert.ok(waiting.history.some((e:any)=>e.text.includes('other')&&e.text.includes('не требуется')));
  assert.equal(existsSync(pr+'.writes'),false);
  writeFileSync(pr+'.green','ok');
  const done=await until(id,j=>j.state==='merged');
  assert.equal(done.merge_deadline,waiting.merge_deadline);
  assert.equal(readFileSync(pr+'.writes','utf8'),'1');
  assert.equal(calls.length,5);
});

test('PR admission without a policy allows publication and reconciles a manual merge',async t=>{
  const {id,until,pr,request}=await admissionFixture(t,{merge:undefined});
  const paused=await until(id,j=>j.state==='paused');
  assert.equal(paused.pr,7);
  assert.equal(paused.target.merge.mode,'manual');
  assert.match(paused.history.at(-1).text,/Автослияние отключено/);
  writeFileSync(pr+'.merged',paused.head);
  await request('api/factories/resume',{job:id,rev:paused.rev});
  assert.equal((await until(id,j=>j.state==='merged')).merged,paused.head);
  assert.equal(existsSync(pr+'.writes'),false);
});

test('PR admission expiry survives resume without merge or code rework',async t=>{
  const {id,until,pr,request,calls}=await admissionFixture(t,{
    merge:{mode:'github',timeout_seconds:9,required:[{name:'build',app_id:42}]}
  });
  const paused=await until(id,j=>j.state==='paused');
  assert.match(paused.history.at(-1).text,/Срок ожидания CI/);
  writeFileSync(pr+'.green','ok');
  await request('api/factories/resume',{job:id,rev:paused.rev});
  const again=await until(id,j=>j.state==='paused');
  assert.equal(again.merge_deadline,paused.merge_deadline);
  assert.equal(existsSync(pr+'.writes'),false);
  assert.equal(calls.length,5);
});

test('development budget survives resume and replanning after a rejection', async t=>{
  const {answers,request,policy,until,calls}=await developmentFixture(t);
  writeFileSync(policy,JSON.stringify({...JSON.parse(readFileSync(policy,'utf8')),max_iterations:1}));
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fixed'],files:['index.ts']},
    {summary:'edit',edits:[{path:'index.ts',old:'initial',new:'wrong'}]},
    {verdicts:[false],reason:'incorrect'}
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const {id}=await request('api/factories/start',{team:team.id,message:'fix index'});
  for(const action of ['resume','message',null]){
    const paused=await until(id,j=>j.state==='paused');
    assert.match(paused.history.at(-1).text,/Общий лимит разработки/);
    assert.equal(paused.remaining_iterations,0);
    assert.equal(paused.iteration,1);
    assert.equal(paused.pr,null);
    assert.equal(calls.length,4);
    if(action)await request('api/factories/'+action,{job:id,rev:paused.rev,...(action==='message'?{message:'clarification'}:{})});
  }
});

test('replacement developer inherits protected paths and the last recovery iteration',async t=>{
  const {answers,request,until,calls,policy,git}=await developmentFixture(t);
  const files=['index.ts'];
  writeFileSync(policy,JSON.stringify({
    ...JSON.parse(readFileSync(policy,'utf8')),protected:files,max_iterations:4
  }));
  const edit={summary:'weaken check',edits:[{path:'index.ts',old:'initial',new:'changed'}]};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fix index'],files},edit,edit,edit,
    {strategy:'assign',assignments:[{role:'developer',slot:2,files,instructions:'apply fix',reason:'retry'}]},
    edit
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const {id}=await request('api/factories/start',{team:team.id,message:'fix index'});
  const paused=await until(id,j=>j.state==='paused');
  assert.match(paused.history.at(-1).text,/Общий лимит разработки/);
  assert.ok(paused.history.some((e:any)=>e.text.includes('Защищённый файл')));
  assert.equal(paused.iteration,4);
  assert.equal(paused.remaining_iterations,0);
  assert.equal(paused.tree,paused.base);
  assert.equal(paused.pr,null);
  assert.equal(git('branch','--list','factory/*'),'');
  assert.equal(calls.length,7);
  assert.equal(JSON.parse(calls.at(-1)!.messages[1].content).assignment.slot,2);
});

test('protected baseline drift while CI is pending blocks automatic merge',async t=>{
  const merge={mode:'github',timeout_seconds:120,required:[{name:'build',app_id:42}]};
  const {id,git,until,pr,calls}=await admissionFixture(t,{merge,protected:['extra.ts']});
  const waiting=await until(id,j=>j.history.some((e:any)=>e.text.includes('Ожидаю CI')));
  git('mv','extra.ts','renamed.ts');
  git('commit','-qm','Replace acceptance fixture');
  writeFileSync(pr+'.green','ok');
  const paused=await until(id,j=>j.state==='paused');
  assert.match(paused.history.at(-1).text,/изменились защищённые файлы/);
  assert.equal(paused.base,waiting.base);
  assert.equal(paused.head,waiting.head);
  assert.equal(git('rev-parse','factory/'+id),waiting.head);
  assert.equal(existsSync(pr+'.writes'),false);
  assert.equal(calls.length,5);
});

async function regressionFixture(t:TestContext, scenario='paired') {
  const f=await developmentFixture(t);
  const local=(name:string)=>join(f.policy,'..',name);
  const file=local('project/index.ts');
  writeFileSync(file,'module.exports = items => items.length || "";');
  f.git('commit','-qam','Hide empty count');
  const runner=local('check-empty.cjs');
  const criterion='Пустой каталог показывает ноль';
  const inputs=createHash('sha256').update('[]').digest('hex');
  const script=`#!/usr/bin/env node
const fs=require('node:fs');
const scenario=${JSON.stringify(scenario)};
const trace=__filename+'.log';
if(fs.existsSync('.git')||fs.existsSync('scratch')||fs.readFileSync('extra.ts','utf8')!=='untouched')process.exit(3);
const value=require(process.cwd()+'/index.ts')([]);
fs.appendFileSync(trace,JSON.stringify([process.cwd(),value])+'\\n');
fs.writeFileSync('scratch','local');
fs.writeFileSync('index.ts','corrupt');
const round=fs.readFileSync(trace,'utf8').trim().split('\\n').length;
if(scenario==='build'){console.log('compiler error PRIVATE-DIAGNOSTIC');process.exit(2)}
if(scenario==='replace')fs.appendFileSync(__filename,'\\n');
let count=value===0?'0':'missing';
if(scenario==='green') count='0';
if(scenario==='other') count='unrelated';
if(scenario==='flaky'&&round===4) count='missing';
console.log(JSON.stringify({inputs:'${inputs}', observations:{count}}));
process.exitCode=count==='0'?0:1;
`;
  writeFileSync(runner,script,{mode:0o755});
  const method=scenario==='independent'?'independent':'paired';
  const cases=[{id:'count',criterion,before:method==='paired'?'missing':undefined,after:'0'}];
  const check={runner,sha256:createHash('sha256').update(script).digest('hex'),inputs,method,cases};
  writeFileSync(f.policy,JSON.stringify({...JSON.parse(read(f.policy)),fix_checks:{empty:check}}));
  const pass={verdicts:[true],reason:'count([]) returns 0'};
  f.answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:[criterion],files:['index.ts'],reproduce:true},
    {summary:'show zero',edits:[{path:'index.ts',old:'items.length || ""',new:'items.length'}]},pass,pass,
  ].map(x=>JSON.stringify(x)));
  if(scenario==='rebase')f.answers.push(JSON.stringify(pass),JSON.stringify(pass));
  const team=await f.request('api/factories/create',{message:'build a software team'});
  const catalog=f.mcp('factory_list',{}).structuredContent;
  assert.deepEqual(catalog.target.fix_checks,{empty:{method,criteria:[criterion]}});
  assert.ok(!JSON.stringify(catalog).includes(runner));
  const args={team:team.id,message:'show 0 for an empty catalog',category:'fix'};
  assert.ok(f.mcp('factory_start',args).isError);
  assert.ok(f.mcp('factory_start',{...args,fix_check:'unknown'}).isError);
  assert.ok(f.mcp('factory_start',{...args,category:'docs',fix_check:'empty'}).isError);
  const job=await f.request('api/factories/start',{...args,fix_check:'empty'});
  return {...f,job,runner,check,local};
}

for(const method of ['paired','independent'])test('R20 empty catalog · '+method,async t=>{
  const {job,runner,check,until,git,calls}=await regressionFixture(t,method);
  const done=await until(job.id,j=>j.state==='merged');
  const runs=read(runner+'.log').trim().split('\n').map(line=>JSON.parse(line));
  assert.deepEqual(runs.map(x=>x[1]),method==='paired'?['',0,'',0]:[0,0]);
  assert.equal(new Set(runs.map(x=>x[0])).size,runs.length);
  assert.ok(runs.every(x=>!existsSync(x[0])));
  assert.equal(git('show','main:index.ts'),'module.exports = items => items.length || "";');
  assert.equal(git('show',done.merged+':index.ts'),'module.exports = items => items.length;');
  assert.equal(git('diff','--name-only','main',done.merged),'index.ts');
  const proof=done.history.find((e:any)=>e.evidence).evidence;
  assert.deepEqual(proof,{method,check:'empty',base:git('rev-parse','main'),tree:git('rev-parse',done.merged+'^{tree}'),
    iteration:1,runner_sha256:check.sha256,inputs:check.inputs,cases:JSON.parse(JSON.stringify(check.cases)),repetitions:2});
  const reviews=done.history.filter((e:any)=>e.review);
  assert.deepEqual(reviews.map((e:any)=>e.role),['tester','critic']);
  for(const entry of reviews)assert.deepEqual(entry.review,{tree:proof.tree,base:proof.base,criteria:done.requirements,verdicts:[true]});
  assert.deepEqual(JSON.parse(calls.at(-1)!.messages[1].content).context.fix_evidence,proof);
  assert.ok(!JSON.stringify([done,calls]).includes(runner));
});

for(const [scenario,reason] of [
  ['green','прошёл на исходной'],['build','ошибкой запуска'],['other','Другая причина'],
  ['flaky','Нестабильный результат'],['replace','Версия проверяющей программы'],
])test('R20 pauses before review and publication · '+scenario,async t=>{
  const {job,until,calls,local,git}=await regressionFixture(t,scenario);
  const paused=await until(job.id,j=>j.state==='paused');
  assert.equal(paused.stage,'check');
  assert.ok(paused.history.at(-1).text.includes(reason),JSON.stringify(paused.history.at(-1)));
  assert.equal(paused.history.some((e:any)=>e.evidence),false);
  assert.equal(calls.length,3);
  assert.ok(!JSON.stringify(paused).includes('PRIVATE-DIAGNOSTIC'));
  assert.ok(!existsSync(local('pr')));
  assert.equal(git('branch','--format=%(refname:short)'),'main');
});

test('R20 repeats both sides after a compatible change of base',async t=>{
  const {job,runner,git,until,local}=await regressionFixture(t,'rebase');
  const first=await until(job.id,j=>j.stage==='test');
  writeFileSync(local('project/notes.txt'),'unrelated');
  git('add','notes.txt');
  git('commit','-qm','New base');
  const done=await until(job.id,j=>j.state==='merged');
  const proofs=done.history.filter((e:any)=>e.evidence).map((e:any)=>e.evidence);
  assert.deepEqual(proofs.map((p:any)=>p.base),[first.base,git('rev-parse','main')]);
  assert.notEqual(proofs[0].tree,proofs[1].tree);
  assert.equal(proofs[1].tree,git('rev-parse',done.merged+'^{tree}'));
  assert.equal(read(runner+'.log').trim().split('\n').length,8);
});

for(const scenario of ['unknown','spent','expired'])test('R21 blocks new calls after resume or clarification · '+scenario,async t=>{
  const {answers,request,policy,until,calls}=await developmentFixture(t,undefined,[],scenario==='unknown'?undefined:4);
  const budget=scenario==='expired'?{seconds:3}:{model:{total_micros:7,reserve_micros:4}};
  writeFileSync(policy,JSON.stringify({...JSON.parse(read(policy)),budget}));
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}),
    async()=>{
      if(scenario==='expired')await delay(3200);
      return JSON.stringify({criteria:['fixed'],files:['index.ts']});
    });
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index'});
  assert.deepEqual(job.target.budget,budget);
  for(const action of ['resume','message',null]){
    const paused=await until(job.id,j=>j.state==='paused');
    if(scenario==='expired'){
      assert.equal(paused.deadline_ms,job.deadline_ms);
      assert.equal(paused.remaining_seconds,0);
      assert.match(paused.history.at(-1).text,/общий срок/);
    }else{
      assert.equal(paused.remaining_micros,scenario==='spent'?3:null);
      assert.equal(paused.reserved_micros,0);
      assert.match(paused.history.at(-1).text,scenario==='spent'?/Остатка бюджета/:/Расход неизвестен/);
    }
    assert.equal(paused.iteration,0);
    assert.equal(paused.pr,null);
    assert.equal(calls.length,2);
    if(action)await request('api/factories/'+action,{job:job.id,rev:paused.rev,...(action==='message'?{message:'clarification'}:{})});
  }
});

test('R21 settles reservations before review and allows delivery of the last paid result',async t=>{
  const {answers,request,policy,until,calls}=await developmentFixture(t,undefined,[],3);
  const budget={seconds:120,model:{total_micros:12,reserve_micros:3}};
  writeFileSync(policy,JSON.stringify({...JSON.parse(read(policy)),budget}));
  const pass={verdicts:[true],reason:'fixed'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fixed'],files:['index.ts']},
    {summary:'edit',edits:[{path:'index.ts',old:'initial',new:'fixed'}]},pass,pass
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index'});
  const done=await until(job.id,j=>j.state==='merged'||j.state==='paused');
  assert.equal(done.state,'merged',JSON.stringify(done.history.slice(-2)));
  assert.equal(done.remaining_micros,0);
  assert.equal(done.reserved_micros,0);
  assert.equal(calls.length,5);
});

test('lead consultation keeps the assignment, meters replies and resumes only the requester',async t=>{
  const {answers,calls,request,until,git}=await developmentFixture(t);
  const pass={verdicts:[true],reason:'ok'};
  const advice={action:'advise',message:'Check the input format'};
  const question={ask_lead:'Which format?'};
  const review=(data:any)=>JSON.stringify(data.specialist==='auditor'?question:pass);
  // A concurrent critic can arrive before or after the auditor's consultation.
  const reply=(data:any)=>data.specialist==='lead'?JSON.stringify(advice):
    data.lead_reply?JSON.stringify(pass):review(data);
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review',auditor:'audit'}},
    {criteria:['fixed'],files:['index.ts'],reproduce:true},
    question,advice,{reproduced:false,related:null,evidence:''},
    question,advice,{summary:'changed',edits:[{path:'index.ts',old:'initial',new:'fixed'}]},
    question,advice,pass
  ].map(x=>JSON.stringify(x)),reply,reply,reply,reply);
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index'});
  const done=await until(job.id,j=>j.state==='merged');
  const steps=calls.slice(1).map(call=>JSON.parse(call.messages[1].content));
  for(const key of ['tester#baseline','developer','tester','auditor']){
    const [before,after,...extra]=steps.filter(d=>d.specialist===key);
    assert.deepEqual(extra,[]);
    assert.deepEqual(after,{...before,lead_reply:{question:question.ask_lead,message:advice.message}});
    assert.ok(done.timeline.some(f=>f.workers.consultation?.[0].requester===key));
    assert.ok(done.history.some(e=>e.kind==='consultation'&&e.recipient===key));
  }
  assert.equal(steps.filter(d=>d.specialist==='critic').length,1);
  assert.equal(steps.filter(d=>d.specialist==='lead').length,5);
  assert.equal(done.iteration,1);
  assert.equal(done.workers.consultation,undefined);
  const {ops}=await request('api/factories/'+job.id+'/usage');
  assert.equal(ops.filter(o=>o.name==='model'&&o.seq&&o.cached_tokens===30).length,steps.length);
  assert.equal(ops.filter(o=>o.name==='check'&&o.role==='tester#baseline').length,1);
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
});

test('lead consultation returns to testing then replans from the saved patch without skipping gates',async t=>{
  const {answers,calls,request,until,git}=await developmentFixture(t);
  const pass={verdicts:[true],reason:'ok'};
  const question={ask_lead:'What needs correcting?'};
  const back={action:'return',stage:'test',message:'Verify edge cases'};
  const replan={action:'replan',message:'Check the final value'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['change'],files:['index.ts']},
    {summary:'draft',edits:[{path:'index.ts',old:'initial',new:'draft'}]},
    pass,question,back,question,replan,
    {criteria:['final value'],files:['index.ts']},
    {strategy:'compare',approach:'Compare the draft to the final criterion',question:'Which value satisfies the new plan?'},
    {finding:'The draft is provisional',recommendation:'Use the final value',verification:'Check the resulting text'},
    {summary:'complete',edits:[{path:'index.ts',old:'draft',new:'fixed'}]},
    pass,pass
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index'});
  const done=await until(job.id,j=>j.state==='merged');
  const steps=calls.slice(1).map(call=>JSON.parse(call.messages[1].content));
  assert.deepEqual(steps.map(d=>d.specialist),['lead','developer','tester','critic','lead','tester','lead','lead','lead','advisor#recovery','developer','tester','critic']);
  assert.deepEqual(steps[4].task.allowed_returns,['develop','check','test']);
  assert.equal(steps[5].task.lead_guidance,back.message);
  assert.deepEqual(steps[5].context,steps[2].context);
  assert.equal(steps[7].task.lead_guidance,replan.message);
  assert.equal(steps[9].context.strategy,'compare');
  assert.deepEqual(steps[9].task.criteria,['final value']);
  assert.equal(steps[10].context.files['index.ts'],'draft');
  assert.match(JSON.stringify(steps[10]),/Use the final value/);
  assert.deepEqual(steps[12].task.criteria,['final value']);
  assert.deepEqual(done.history.filter(e=>e.kind==='redirect').map(e=>e.target),['test','plan']);
  for(const frame of done.timeline){
    for(const stage of ['test','critic']){
      assert.ok(!frame.workers[stage]?.some((w:any)=>w.status==='failed'),'redirect marked as failure');
    }
  }
  assert.equal(done.iteration,2);
  assert.deepEqual(done.messages,['fix index']);
  const {ops}=await request('api/factories/'+job.id+'/usage');
  assert.equal(ops.filter(o=>o.name==='check'&&o.role==='check#project').length,2);
  assert.equal(git('show',done.merged+':index.ts'),'fixed');
});

test('lead consultation recovers an invalid answer after owner advice without resetting the task',async t=>{
  const {answers,calls,request,until}=await developmentFixture(t);
  const pass={verdicts:[true],reason:'ok'};
  const advice={action:'advise',message:'Return a single verdict in JSON'};
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {question:'Where to look?'},
    {criteria:['fixed'],files:['index.ts']},
    {summary:'edit',edits:[{path:'index.ts',old:'initial',new:'fixed'}]}
  ].map(x=>JSON.stringify(x)), 'malformed', ...[advice,pass,pass].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const job=await request('api/factories/start',{team:team.id,message:'fix index'});
  const pause=await until(job.id,j=>j.state==='paused');
  const message='Look in index.ts';
  await request('api/factories/resume',{job:job.id,rev:pause.rev,message});
  const done=await until(job.id,j=>j.state==='merged');
  const steps=calls.slice(1).map(call=>JSON.parse(call.messages[1].content));
  assert.deepEqual(steps.map(d=>d.specialist),['lead','lead','developer','tester','lead','tester','critic']);
  assert.equal(steps[1].task.owner_advice,message);
  assert.equal(steps[4].context.requester,'tester');
  assert.match(steps[4].context.question,/Невалидный JSON модели/);
  assert.equal(steps[5].lead_reply.message,advice.message);
  assert.deepEqual(steps[5].context,steps[3].context);
  assert.deepEqual(done.messages,['fix index']);
  assert.equal(done.iteration,1);
});

test('project memory separates voluntary agent notes from merge evidence and passes both to the next task',async t=>{
  const {answers,calls,request,until}=await developmentFixture(t);
  const note='index.ts содержит исходное значение.';
  const lesson='В index.ts значение fixed проходит проверку.';
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['fixed'],files:['index.ts']},
    {ask_lead:'Which value?',save_project_memory:note},
    {action:'advise',message:'Use fixed',save_project_memory:note},
    {summary:'edit',edits:[{path:'index.ts',old:'initial',new:'fixed'}]},
    {verdicts:[true],reason:'tested'},
    {verdicts:[true],reason:lesson},
    {question:'Which change?'}
  ].map(x=>JSON.stringify(x)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const first=await request('api/factories/start',{team:team.id,message:'fix index'});
  const done=await until(first.id,j=>j.state==='merged');
  const {saved,inherited}=done.project_memory;
  assert.deepEqual(inherited,[]);
  assert.deepEqual(saved.map(n=>[n.source,n.role,n.text]),[['merge','critic',lesson],['agent','developer',note]]);
  assert.equal(saved[0].seq,done.rev);
  assert.ok(saved[1].seq<saved[0].seq);
  assert.ok(!JSON.stringify(done.timeline).includes(note));
  assert.ok(!JSON.stringify(done.history).includes(note));
  const next=await request('api/factories/start',{team:team.id,message:'next change'});
  const paused=await until(next.id,j=>j.state==='paused');
  assert.deepEqual(paused.project_memory,{inherited:saved,saved:[]});
  const prompt=calls.at(-1).messages;
  assert.match(prompt[0].content,/save_project_memory/);
  assert.deepEqual(JSON.parse(prompt[1].content).project_memory,[{source:'merge',text:lesson},{source:'agent',text:note}]);
});

test('merged jobs distinguish deployed, observed and ambiguous releases and deduplicate incident replay across processes',async t=>{
  const {request,answers,mcp,until,calls}=await developmentFixture(t);
  answers.push(...[
    {title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}},
    {criteria:['new value'],files:['index.ts']},
    {summary:'update',edits:[{path:'index.ts',old:'initial',new:'final'}]},
    {verdicts:[true],reason:'ok'},{verdicts:[true],reason:'ok'}
  ].map(item=>JSON.stringify(item)));
  const team=await request('api/factories/create',{message:'build a software team'});
  const j=await request('api/factories/start',{team:team.id,message:'update value'});
  const post='api/factories/observe',path='api/factories/'+j.id;
  const merged=await until(j.id,j=>j.state==='merged');
  assert.equal(merged.observation,undefined);
  const event={job:j.id,rev:merged.rev,event:'deploy-1',environment:'stage',version:merged.merged,receipt:'release-1',result:'deployed'};
  assert.equal((await request(post,event)).outcome,'deployed');
  const current=async()=>await request(path);
  const observed={...event,rev:(await current()).rev,event:'obs-1',from:'2025-01-01T10:00:00Z',until:'2025-01-01T10:10:00Z',result:'healthy'};
  await request(post,{...observed,until:observed.from},400);
  assert.equal((await request(post,observed)).outcome,'healthy');
  const mismatch={...observed,rev:(await current()).rev,version:'unknown',event:'alert-1',result:'incident',note:'value mismatch'};
  const review=await request(post,mismatch);
  assert.equal(review.outcome,'review');
  assert.equal(review.followup,null);
  assert.equal((await request('api/factories')).teams[0].jobs.length,1);
  const feedback=await request(post,{...event,rev:(await current()).rev,event:'feedback-1',result:'feedback',note:'check this change'});
  assert.equal(feedback.outcome,'review');
  assert.equal(feedback.followup,null);
  const alert={...mismatch,rev:(await current()).rev,version:merged.merged,event:'alert-2'};
  const incident=await request(post,alert);
  assert.equal(incident.outcome,'incident');
  // Each MCP invocation opens a new factory on the persisted database.
  assert.deepEqual(mcp('factory_observe',alert).structuredContent,incident);
  assert.deepEqual(await request(post,alert),incident);
  await request(post,{...alert,note:'different'},409);
  const parent=await current();
  assert.equal(parent.state,'merged');
  assert.equal(parent.observations.length,5);
  assert.equal(parent.observations[0].followup,incident.followup);
  assert.equal(parent.tuning.incident,true);
  assert.equal(parent.tuning.revision,parent.rev);
  assert.deepEqual(parent.timeline,merged.timeline);
  const child=await request('api/factories/'+incident.followup);
  assert.equal(child.state,'paused');
  assert.equal(child.reported_from,j.id);
  assert.equal(child.pr,null);
  const jobs=(await request('api/factories')).teams[0].jobs;
  assert.equal(jobs.length,2);
  assert.deepEqual(jobs.find((x:any)=>x.id===j.id).observation,parent.observation);
  assert.equal(calls.length,5);
});

test('intake reserves slots and conflicting writers wait while independent work starts',async t=>{
  const {answers,request,until}=await developmentFixture(t);
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const team=await request('api/factories/create',{message:'build a software team'});
  let release!:()=>void;
  const gate=new Promise<void>(resolve=>{release=resolve});
  const started=new Set<string>(),writers=new Set<string>();
  const reply=async(data:any)=>{
    const task=data.task.owner_messages[0];
    if(data.specialist==='lead'){
      started.add(task);
      if(task==='hold'||task==='later'){
        await gate;
        return JSON.stringify({question:'Clarify'});
      }
      return JSON.stringify({criteria:['modify'],files:[task==='other'?'extra.ts':'index.ts']});
    }
    writers.add(task);
    await gate;
    return JSON.stringify({ready:true});
  };
  answers.push(...Array(12).fill(reply));
  const start=(message:string)=>request('api/factories/start',{team:team.id,message});
  const first=await start('first');
  try{
    for(let i=0;i<200&&!writers.has('first');i++)await delay(50);
    assert.ok(writers.has('first'));
    const second=await start('second');
    await start('other');
    const hold=await start('hold');
    const later=await start('later');
    for(let i=0;i<200&&(!writers.has('other')||!started.has('hold'));i++)await delay(50);
    assert.deepEqual(writers,new Set(['first','other']));
    assert.ok(started.has('hold')&&!started.has('later'));
    const jobs=(await request('api/factories')).teams[0].jobs;
    const wait=(id:string)=>jobs.find((j:any)=>j.id===id).waiting_for;
    assert.equal(wait(later.id).reason,'capacity');
    assert.equal(wait(second.id).id,first.id);
    assert.equal(wait(second.id).path,'index.ts');
    assert.equal(wait(second.id).reason,'resource');
    // Free a slot with an owner action while the other calls are in flight.
    const queued=await request('api/factories/'+second.id);
    await request('api/factories/stop',{job:second.id,rev:queued.rev});
    for(let i=0;i<200&&!started.has('later');i++)await delay(50);
    assert.ok(started.has('later'));
    release();
    await until(hold.id,j=>j.state==='paused');
    await until(later.id,j=>j.state==='paused');
  }finally{release()}
});

test('factory doctor checks one role without executing a job or disclosing private paths',async t=>{
  const {request,answers,calls,mcp,policy,git}=await developmentFixture(t);
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const team=await request('api/factories/create',{message:'build a software team'});
  const args={team:team.id,role:'tester'};
  const before=git('rev-parse','HEAD');
  const report=await request('api/factories/doctor',args);
  assert.equal(report.local_ok,true,JSON.stringify(report.checks));
  assert.deepEqual(Object.keys(report.roles),['tester']);
  assert.ok(report.unknown.length);
  const copy=mcp('factory_doctor',args).structuredContent;
  assert.ok(Date.parse(copy.at));
  assert.deepEqual({...copy,at:report.at},report);
  assert.equal((await request('api/factories/doctor',{agent:'absent'})).local_ok,false);
  const config=JSON.parse(readFileSync(policy,'utf8'));
  config.check=['/private/missing/private-check-name'];
  writeFileSync(policy,JSON.stringify(config));
  const invalid=await request('api/factories/doctor',args);
  assert.equal(invalid.local_ok,false);
  assert.ok(invalid.checks.some((c:any)=>!c.ok&&c.action));
  assert.doesNotMatch(JSON.stringify(invalid),/private-check-name/);
  assert.equal(calls.length,1);
  assert.equal(git('rev-parse','HEAD'),before);
  assert.deepEqual((await request('api/factories')).teams[0].jobs,[]);
});

test('prepared work blocks premature publication and issues each independent attempt once',async t=>{
  const {request,answers,mcp}=await developmentFixture(t);
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const team=await request('api/factories/create',{message:'build a software team'});
  const event={source:'local',event:'case-1'};
  const spec={goal:'Addition',scope:'project',team:team.id,criteria:['sum'],architecture:'module',
    contract:{inputs:[],output:'number',client:'local'},budget:2,critical:true,
    parts:[{id:'sample',result:'simulation',criteria:['sum'],mocks:['input']},
      {id:'real',result:'sum',criteria:['sum'],after:['sample']}]};
  let v=mcp('factory_prepare',{...event,spec}).structuredContent;
  const start=(part:string)=>({team:team.id,message:spec.goal,specification:v.id,part,rev:v.rev});
  const run='api/factories/start';
  await request(run,start('real'),400);
  const owner='api/factories/decision';
  for(const [eventId,change] of [['team',{team:'other'}],['project',{project:'other'}]] as const){
    const wrong=await request('api/factories/prepare',{source:'local',event:eventId,
      spec:{...spec,...change,critical:false,parts:[{id:'real',result:'sum',criteria:['sum']}]}});
    assert.deepEqual(wrong.available,['real']);
    await request(run,{...start('real'),specification:wrong.id,rev:wrong.rev},400);
    const unchanged=await request('api/factories/prepare',{source:'local',event:eventId});
    assert.equal(unchanged.rev,wrong.rev);
  }
  for(const stage of ['goal','architecture','contract','parts'])
    v=await request(owner,{id:v.id,rev:v.rev,stage,input:v.inputs[stage]});
  await request(run,start('sample'),400);
  v=await request(owner,{id:v.id,rev:v.rev,part:'sample',version:'v1',passed:true,receipt:'probe'});
  assert.equal(v.delivery_verified,false);
  const attempt=start('real');
  const j=await request(run,attempt);
  assert.match(j.messages[0],/Addition/);
  await request(run,attempt,409);
  const active=await request('api/factories/prepare',event);
  assert.equal(active.current.job,j.id);
  assert.deepEqual(active.available,[]);
});

test('intake queue shares FIFO slots across Studio and MCP, deduplicates and halts pending jobs',async t=>{
  const {request,answers,mcp,db,until}=await developmentFixture(t);
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const api='api/factories';
  const team=(await request(api+'/create',{message:'build a software team'})).id;
  const adapter='inbox';
  writeFileSync(join(db,'intake.json'),JSON.stringify({adapters:[{id:adapter,kind:'agent',team,max_open:2}]}));
  const original=(await request(api)).queue;
  assert.equal(original.limit,4);
  await request(api+'/queue',{limit:0,rev:original.rev},400);
  await request(api+'/queue',{limit:5,rev:original.rev},400);
  assert.ok(mcp('factory_queue',{limit:0,rev:original.rev}).isError);
  const control=await request(api+'/queue',{limit:1,rev:original.rev});
  await request(api+'/queue',{limit:2,rev:original.rev},409);
  let release!:()=>void;
  const gate=new Promise<void>(resolve=>{release=resolve});
  const started:string[]=[];
  const answer=async(data:any)=>{
    started.push(data.task.owner_messages[0]);
    await gate;
    return JSON.stringify({question:'Clarify'});
  };
  answers.push(answer,answer,answer);
  try {
    const first=await request(api+'/start',{team,message:'one'});
    const args={adapter,external:'A-1',message:'two'};
    assert.ok(mcp('factory_enqueue',{...args,team}).isError);
    const [a,b]=await Promise.all([request(api+'/enqueue',args),request(api+'/enqueue',args)]);
    assert.equal(a.id,b.id);
    assert.equal(a.state,'queued');
    assert.equal(a.position,1);
    const c=mcp('factory_enqueue',{...args,external:'A-2',message:'three'}).structuredContent;
    assert.equal(c.position,2);
    assert.ok(mcp('factory_enqueue',{...args,external:'A-3'}).isError);
    const list=()=>mcp('factory_list',{}).structuredContent.queue;
    assert.deepEqual(list().pending,[a.id,c.id]);
    assert.equal(list().limit,1);
    const events=(after=0)=>mcp('factory_events',{adapter,after}).structuredContent.events;
    assert.deepEqual(events().map((e:any)=>e.event),['queued','queued']);
    for(let i=0;i<100&&!started.length;i++)await delay(50);
    assert.deepEqual(started,['one']);
    const live=await request(api+'/'+first.id);
    await request(api+'/stop',{job:first.id,rev:live.rev});
    await until(a.id,j=>j.state==='running');
    assert.deepEqual(list().pending,[c.id]);
    assert.equal(list().running,1);
    assert.equal(events(events()[1].id)[0].event,'started');
    const lock=await request(api+'/emergency',{blocked:true});
    assert.equal(lock.paused,2);
    assert.deepEqual(list().pending,[]);
    assert.ok(mcp('factory_enqueue',args).isError);
    await request(api+'/emergency',{blocked:false,rev:lock.rev});
    const paused=await request(api+'/'+c.id);
    assert.equal(paused.state,'paused');
    assert.equal(mcp('factory_enqueue',args).structuredContent.id,a.id);
    assert.equal(list().running,0);
    assert.equal(list().rev,control.rev);
    assert.equal((await request(api)).teams[0].jobs.length,3);
  }finally{release()}
});

test('intake manual Jira submissions stay outside automatic board sync',async t=>{
  const {request,answers,db,mcp}=await developmentFixture(t);
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const api='api/factories';
  const team=(await request(api+'/create',{message:'build a software team'})).id;
  await request(api+'/queue',{limit:1,rev:0});
  assert.equal(existsSync(join(db,'intake.json')),false);
  const adapter='jira';
  const submit=(extra:object={})=>mcp('factory_enqueue',{adapter,team,external:'DEMO-1',message:'Read requirements',...extra});
  for(const payload of [{external:'DEMO-1 OR id=2'},{token:'invalid'},{url:'http://localhost'},{team:undefined},{category:'fix'}]){
    assert.ok(submit(payload).isError);
  }
  let release!:()=>void;
  const gate=new Promise<void>(resolve=>{release=resolve});
  answers.push(async()=>{await gate;return JSON.stringify({question:'Clarify'})});
  try {
    const a=submit().structuredContent;
    assert.deepEqual(a.origin,{adapter,external:'DEMO-1'});
    assert.deepEqual(a.messages,['DEMO-1 · Read requirements']);
    assert.equal(submit().structuredContent.id,a.id);
    assert.ok(submit({team:'other'}).isError);
    const b=submit({external:'DEMO-2',message:'Other'}).structuredContent;
    assert.equal(b.position,1);
    await request(api+'/stop',{job:b.id,rev:b.rev});
    const lock=await request(api+'/emergency',{blocked:true});
    await request(api+'/emergency',{blocked:false,rev:lock.rev});
    const info=(await request(api)).adapters[0];
    assert.equal(info.pending,0);
    assert.deepEqual(info.recent,[]);
    assert.deepEqual(mcp('factory_events',{adapter}).structuredContent.events.map((e:any)=>e.event),
        ['started','queued','stopped','paused']);
    assert.equal(readdirSync(db).some(x=>x.endsWith('.token')),false);
  } finally {release()}
});

test('intake Studio collects and verifies Jira transitions after the configuring MCP process exits',async t=>{
  const dir=home(t), fake=join(dir,'native.cjs'), clients=join(dir,'clients.json'), calls=join(dir,'observations');
  writeFileSync(clients,JSON.stringify({default:'work',clients:{work:{kind:'qwen-code',bin:fake,model:'local',auth_type:'account'}}}));
  writeFileSync(fake,`#!/usr/bin/env node
const fs=require('node:fs'),assert=require('node:assert/strict');
const payload=JSON.parse(fs.readFileSync(0,'utf8'));
const conf=JSON.parse(fs.readFileSync('.qwen/settings.json'));
assert.deepEqual(conf.mcp.allowed,['jira']);
assert.equal(conf.mcpServers,undefined);
assert.equal(process.env.FABRIC_LLM_API_KEY,undefined);
const events=[{type:'system',model:'local'}];
const call=(name,input,body)=>{
  const id=String(events.length);
  assert.ok(conf.permissions.allow.includes('mcp__jira__'+name));
  events.push({type:'assistant',message:{content:[{type:'tool_use',id,name:'mcp__jira__'+name,input}]}},
    {type:'user',message:{content:[{type:'tool_result',tool_use_id:id,is_error:false,content:JSON.stringify(body)}]}});
};
let result={};
if(payload.routes){
  assert.equal(payload.routes[0].prompt,'Ready for development');
  assert.ok(conf.permissions.deny.includes('mcp__jira__transition_*'));
  assert.equal(payload.limit,2);
  const issues=[{key:'DEMO-1'},{key:'WEB-2'}];
  call('search',{}, {issues});
  for(const issue of issues)call('get_issue',{issue_key:issue.key},issue);
  result={issues:issues.map((i,route)=>({...i,route,category:'feature',message:'Implement feature'}))};
}else{
  const {key,target}=payload,input={issue_key:key};
  assert.equal(target,'In Progress');
  assert.equal(key,'DEMO-1');
  call('get_issue',input,{key,status:'Ready'});
  call('get_transitions',input,[{id:'4',to:{name:target}}]);
  call('transition_issue',{...input,transition_id:'4'},{});
  call('get_issue',input,{key,fields:{status:{name:target}}});
}
fs.appendFileSync(${JSON.stringify(calls)},JSON.stringify(payload)+'\\n');
console.log(JSON.stringify([...events,{type:'result',subtype:'success',is_error:false,result:JSON.stringify(result)}]));
`,{mode:0o700});
  const registry=join(dir,'projects.json');
  writeFileSync(registry,JSON.stringify({teams:{}}));
  const {request,answers,mcp,policy}=await developmentFixture(t,undefined,[],undefined,clients,{registry});
  const api='api/factories';
  answers.push(JSON.stringify({title:'Team',roles:{lead:'plan',developer:'develop',tester:'test',critic:'review'}}));
  const team=(await request(api+'/create',{message:'build a software team',client:'http'})).id;
  const project=JSON.parse(readFileSync(policy,'utf8'));
  const other={...project,repository:'example/web'};
  writeFileSync(policy,JSON.stringify(other));
  const second=(await request(api+'/clone',{team})).id;
  writeFileSync(registry,JSON.stringify({teams:{[team]:{app:project},[second]:{web:other}}}));
  assert.equal(mcp('factory_queue',{limit:1,rev:0}).structuredContent.limit,1);
  let release!:()=>void;
  const gate=new Promise<void>(resolve=>{release=resolve});
  answers.push(async()=>{await gate;return JSON.stringify({question:'Clarify'})});
  const route={team,project:'app',prefix:'DEMO',prompt:'Ready for development'};
  const routes=[route,{team:second,project:'web',prefix:'WEB',prompt:'Frontend tasks'}];
  const config={enabled:true,rev:0,max_open:2,routes,transitions:{started:'In Progress',merged:'Done'}};
  const configure=(patch:object)=>mcp('factory_adapter',{...config,...patch});
  for(const patch of [{token:'invalid'},{routes:[{...route,token:'invalid'}]},{poll_seconds:0},{routes:[]},
    {routes:[{...route,team:'unassigned'}]},{transitions:{merged:'Done',pr_opened:'Done'}}]){
    assert.ok(configure(patch).isError);
  }
  assert.ok(!existsSync(calls));
  try{
    const saved=configure({});
    assert.equal(saved.structuredContent?.rev,1,JSON.stringify(saved));
    assert.ok(configure({}).isError);
    let data;
    for(let i=0;i<120;i++){
      data=await request(api);
      const info=data.adapters[0];
      if(info.error||info.failed||info.recent.length===2&&!info.pending)break;
      await delay(150);
    }
    const info=data.adapters[0];
    assert.equal(info.error,null,JSON.stringify(info));
    assert.equal(info.pending,0,JSON.stringify(info));
    assert.equal(info.open,2,JSON.stringify(info));
    assert.equal(info.recent.find((e:any)=>e.external==='DEMO-1').status,'In Progress');
    assert.equal(data.queue.running,1);
    assert.equal(data.queue.pending.length,1);
    const queued=(await request(api+'/'+data.queue.pending[0]));
    assert.equal(queued.team,second);
    assert.equal(queued.origin.external,'WEB-2');
    assert.equal(data.teams.find((t:any)=>t.id===team).jobs[0].state,'running');
    assert.equal(readFileSync(calls,'utf8').trim().split('\n').length,2);
    assert.equal(mcp('factory_adapter',{enabled:false,rev:1}).structuredContent.enabled,false);
    assert.deepEqual((await request(api)).adapters[0].routes,routes);
    await request(api+'/emergency',{blocked:true});
    assert.ok(mcp('factory_adapter',{enabled:true,rev:2}).isError);
  }finally{release()}
});
