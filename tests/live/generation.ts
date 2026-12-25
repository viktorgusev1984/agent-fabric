// Opt in explicitly. Only the bundled synthetic conversation goes to the client.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const sample = (name: string) => 'examples/agents/tickets-' + name + '.json';

test('generate, verify and run independent ticket agents through a native client', t => {
  const client = process.env.FABRIC_GENERATION_CLIENT;
  const runs = Number(process.env.FABRIC_GENERATION_RUNS ?? 1);
  assert.ok(client && process.env.FABRIC_CLIENTS_FILE && client !== 'http', 'Set FABRIC_CLIENTS_FILE and FABRIC_GENERATION_CLIENT');
  assert.ok(Number.isInteger(runs) && runs >= 1 && runs <= 10, 'Use 1 to 10 runs');
  const root = mkdtempSync(join(tmpdir(), 'fabric-generation-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const suite = JSON.parse(readFileSync(sample('checks'), 'utf8'));
  suite.cases.push(
    { inputs: { tickets: [] }, expected: { by_team: {}, total: 0 } },
    { inputs: { tickets: [
      { team: 'Смена 7', priority: 'high' },
      { team: 'Смена 7', priority: 'high' },
      { team: 'Смена 7', priority: 'medium' },
      { team: 'Запад', priority: 'HIGH' },
      { team: 'Запад', priority: 'high' },
      { team: 'East', priority: 'high' },
    ] }, expected: { by_team: { 'Смена 7': 2, 'Запад': 1, East: 1 }, total: 4 } },
  );
  const checks = join(root, 'checks.json');
  writeFileSync(checks, JSON.stringify(suite));
  let binding: string | undefined;
  let passed = 0;
  let first = 0;
  let attempts = 0;
  for (let i = 1; i <= runs; i++) {
    const cli = (...args: string[]) => JSON.parse(execFileSync('./target/debug/fabric',
      ['--home', join(root, String(i)), ...args], { encoding: 'utf8', stdio: 'pipe', timeout: 400_000 }));
    let stage = 'generate';
    try {
      const draft = cli('generate', 'urgent', sample('session'), '--client', client, '--send');
      attempts += draft.attempts;
      stage = 'contract';
      assert.equal(draft.generator.client, client);
      assert.ok(draft.generator.binding);
      binding ??= draft.generator.binding;
      assert.equal(draft.generator.binding, binding);
      assert.deepEqual(draft.source.skipped, [3]);
      assert.equal(draft.runtime, null);
      assert.equal(draft.plan.inputs.length, 1);
      assert.equal(draft.plan.inputs[0].name, 'tickets');
      assert.equal(draft.plan.inputs[0].type, 'array');
      stage = 'verify';
      const report = cli('verify', draft.id, checks);
      assert.equal(report.passed, true);
      assert.equal(report.cases.length, suite.cases.length);
      assert.ok(report.approval);
      stage = 'publish';
      cli('publish', draft.id, '--approve', report.approval);
      stage = 'invoke';
      const run = cli('invoke', 'urgent', sample('input'), '--expected', draft.id);
      assert.deepEqual(run.result, { by_team: { North: 2, South: 1 }, total: 3 });
      passed++;
      if (draft.attempts === 1) first++;
      t.diagnostic(`run ${i} passed in ${draft.attempts} attempt(s)`);
    } catch {
      // Neither CLI output nor model responses belong in shared test logs.
      t.diagnostic(`run ${i} failed at ${stage}`);
    }
  }
  t.diagnostic(`passed ${passed}/${runs}, first try ${first}, generation attempts for returned plans ${attempts}`);
  assert.equal(passed, runs);
});
