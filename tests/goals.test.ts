import test, { type TestContext } from 'node:test';
import assert from 'node:assert/strict';
import { execFile, execFileSync, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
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
    res.end(JSON.stringify({ choices: [{ finish_reason: 'stop', message: { content: JSON.stringify(responses.shift() ?? output) } }] }));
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
  assert.deepEqual(recovered.tried, ['second']);
  assert.equal(recovered.trace.filter((e: any) => e.action === 'retry_choice').length, 1);
  responses.push({ ...valid, choice: 'private' });
  assert.equal((await send(retry,2)).spent.model_calls,1);
  responses.push('invalid', 'invalid');
  const failed = await send(retry,2);
  assert.equal(failed.spent.model_calls,2);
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
