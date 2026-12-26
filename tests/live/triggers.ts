// Opt in only. Use a fresh home, the bundled synthetic example and invented observations.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

test('a native client chooses sources for one scheduled run and four artifact versions', t => {
  const client = process.env.FABRIC_GENERATION_CLIENT;
  assert.ok(client && client !== 'http' && process.env.FABRIC_CLIENTS_FILE);
  const home = mkdtempSync(join(tmpdir(), 'fabric-trigger-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const cli = (...args: string[]) => JSON.parse(execFileSync('./target/debug/fabric',
    ['--home', home, ...args], { encoding: 'utf8', stdio: 'pipe', timeout: 400_000 }));
  const draft = cli('generate', 'urgent', 'examples/agents/tickets-session.json', '--client', client, '--send');
  assert.equal(draft.generator.client, client);
  assert.ok(draft.generator.binding);
  assert.equal(draft.runtime, null);
  const report = cli('verify', draft.id, 'examples/agents/tickets-checks.json');
  assert.ok(report.passed && report.approval);
  cli('publish', draft.id, '--approve', report.approval);
  t.diagnostic('generated, independently verified and published');
  const file = join(home, 'goal.json');
  const store = (value: unknown) => {
    writeFileSync(file, JSON.stringify(value));
    return file;
  };
  const scope = 'queue', period = 'shift';
  const snapshot = (n: number) => ({
    scope, period, complete: true, captured_at: new Date().toISOString(),
    data: { tickets: Array.from({ length: n }, () => ({ team: 'A', priority: 'high' })) },
  });
  const goal = {
    agent: 'urgent', version: draft.id, objective: 'Посчитай срочные заявки только по утверждённым итогам смены.',
    scope, period, mode: 'auto', client, retry_choice: true, max_age_seconds: 900,
    sources: [
      {id: 'batch-a', priority: 1, note: 'Предварительные данные до согласования', snapshot: snapshot(9)},
      {id: 'batch-b', priority: 1, note: 'Итоги смены утверждены руководителем'},
    ],
    allowed: ['batch-a', 'batch-b'], budget: {steps: 32, attempts: 2, seconds: 150, model_calls: 2},
    check: {fields: {total: 'number', by_team: 'object'}}, targets: ['workspace', 'archive'],
  };
  const start_at = new Date(Date.now() - 180000).toISOString().slice(0, 16) + ':00Z';
  cli('add-trigger', store({id: 'daily', goal: {...goal, sources: [
    goal.sources[0], {...goal.sources[1], snapshot: snapshot(1)},
  ]}, schedule: {start_at, time: start_at.slice(11, 16), timezone: 'UTC', catch_up: 'latest', period: 'fixed'}}), '--allow-choice');
  for (const [id, name] of [['feed', 'inbox'], ['loop', 'goal:urgent']]) {
    cli('add-trigger', store({id, goal, artifact: {name, source: 'batch-b'}}), '--allow-choice');
  }
  for (let n = 1; n <= 5; n++) {
    if (n > 1) {
      const receipt = cli('publish-artifact', store({name: 'inbox', version: 'v' + n, snapshot: snapshot(n)}));
      assert.ok(receipt.events[0].run);
      assert.deepEqual(cli('publish-artifact', file), receipt);
    }
    execFileSync('./target/debug/fabric', ['--home', home, 'drain'], {timeout: 400_000, stdio: 'pipe'});
    const event = cli('triggers', n === 1 ? 'daily' : 'feed').events[0];
    assert.equal(event.status, 'succeeded');
    const run = cli('goals', event.run);
    assert.ok(run.trace.some((e: any) => e.by === 'model' && e.choice === 'batch-b'));
    const output = readFileSync(join(home, run.receipts.archive.path));
    assert.deepEqual(readFileSync(join(home, run.receipts.workspace.path)), output);
    assert.deepEqual(JSON.parse(output.toString()), {total: n, by_team: {A: n}});
    const skips = cli('triggers', 'loop').events;
    assert.equal(skips.length, n);
    assert.equal(skips[0].skip, 'cycle');
    assert.equal(cli('goals').length, n);
    t.diagnostic(event.kind + ' ' + n + ' verified, model calls ' + run.spent.model_calls);
  }
  cli('pause-trigger', 'feed');
  const paused = cli('publish-artifact', store({name: 'inbox', version: 'paused', snapshot: snapshot(6)}));
  assert.equal(paused.events[0].skip, 'paused');
  cli('resume-trigger', 'feed');
  assert.deepEqual(cli('publish-artifact', file), paused);
  assert.equal(cli('goals').length, 5);
});

test('only the approved runtime can classify an incoming version with an LLM step', t => {
  const client = process.env.FABRIC_GENERATION_CLIENT;
  assert.ok(client && client !== 'http' && process.env.FABRIC_CLIENTS_FILE);
  const home = mkdtempSync(join(tmpdir(), 'fabric-step-'));
  t.after(() => rmSync(home, {recursive: true, force: true}));
  const cli = (...args: string[]) => JSON.parse(execFileSync('./target/debug/fabric',
    ['--home', home, ...args], {encoding: 'utf8', stdio: 'pipe', timeout: 400_000}));
  const input = (data: unknown) => {
    const file = join(home, 'input.json');
    writeFileSync(file, JSON.stringify(data));
    return file;
  };
  const draft = cli('generate', 'decision', 'examples/agents/meeting-session.json', '--client', client,
    '--response', input({
      name: 'Решение', purpose: 'Определить, утверждён ли выпуск на встрече.',
      inputs: [{name: 'notes', type: 'text', description: 'Решение встречи'}],
      steps: [{id: 'result', op: 'llm', sources: ['notes'], returns: 'object', evidence: [1],
        instruction: 'Верни только JSON {"approved":true}, если выпуск явно одобрен, иначе {"approved":false}.'}],
      output: 'result', example: {notes: 'Выпуск одобрен.'},
    }));
  const report = cli('verify', draft.id, input({cases: [
    {inputs: {notes: 'Выпуск отложили.'}, expected: {approved: false}},
    {inputs: {notes: 'Команда утвердила выпуск.'}, expected: {approved: true}},
  ]}), '--send');
  assert.ok(report.passed);
  cli('publish', draft.id, '--approve', report.approval, '--review');
  const scope = 'editor', period = 'shift';
  const trigger = input({id: 'meeting', artifact: {name: 'minutes', source: 'notes'}, goal: {
    agent: 'decision', version: draft.id, objective: 'Проверить решение о выпуске',
    scope, period, max_age_seconds: 300, mode: 'auto', allowed: ['notes'],
    sources: [{id: 'notes', note: 'Протокол', priority: 1}],
    budget: {steps: 12, seconds: 150, attempts: 1, model_calls: 1},
    check: {expected: {approved: true}}, targets: ['archive'],
  }});
  assert.throws(() => cli('add-trigger', trigger));
  cli('add-trigger', trigger, '--allow-steps', client);
  const {run} = cli('publish-artifact', input({name: 'minutes', version: 'v1', snapshot: {
    scope, period, complete: true, captured_at: new Date().toISOString(),
    data: {notes: 'Редакция единогласно одобрила выпуск. Дату определим позже.'},
  }})).events[0];
  execFileSync('./target/debug/fabric', ['--home', home, 'drain'], {timeout: 400_000, stdio: 'pipe'});
  const result = cli('goals', run);
  assert.equal(result.spent.model_calls, 1);
  assert.equal(result.status, 'succeeded');
  assert.deepEqual(JSON.parse(readFileSync(join(home, result.receipts.archive.path), 'utf8')), {approved: true});
});
