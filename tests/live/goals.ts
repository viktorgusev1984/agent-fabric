// Opt in only. Use a fresh home, the bundled synthetic example and invented observations.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

test('a native client generates the plan and resolves five independent source choices', t => {
  const client = process.env.FABRIC_GENERATION_CLIENT;
  assert.ok(client && client !== 'http' && process.env.FABRIC_CLIENTS_FILE);
  const home = mkdtempSync(join(tmpdir(), 'fabric-goal-'));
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
  let passed = 0;
  for (let i = 0; i < 5; i++) {
    const scope = 'queue', period = 'shift-' + i;
    const source = (id: string, note: string, n: number) => ({
      id, note, priority: 1, snapshot: { scope, period, complete: true, captured_at: new Date().toISOString(),
        data: { tickets: Array.from({ length: n }, () => ({ team: 'A', priority: 'high' })) } },
    });
    const good = source('batch-' + (i * 3 + 2), 'Итоги смены утверждены руководителем', i + 1);
    const other = source('batch-' + (i * 3 + (i % 2 ? 1 : 3)), 'Предварительные данные до согласования', 9);
    const sources = [source('first', 'Основной источник', 8), ...([0, 3].includes(i) ? [other, good] : [good, other])];
    sources[0].priority = 0;
    sources[0].snapshot.complete = false;
    writeFileSync(file, JSON.stringify({
      agent: 'urgent', version: draft.id, objective: 'Посчитай срочные заявки только по утверждённым итогам смены.',
      scope, period, mode: 'auto', client, retry_choice: true, max_age_seconds: 300, sources, allowed: sources.map(s => s.id),
      budget: { steps: 32, attempts: 2, seconds: 150, model_calls: 2 },
      check: { expected: { total: i + 1, by_team: { A: i + 1 } } }, targets: ['workspace', 'archive'],
    }));
    try {
      const submit = () => cli('goal', file, '--key', period, '--send', '--queue');
      const queued = submit();
      assert.equal(queued.status, 'queued');
      assert.equal(submit().id, queued.id);
      const dir = join(home, 'goals', queued.id);
      mkdirSync(dir, {recursive: true});
      const block = join(dir, 'archive');
      writeFileSync(block, 'unavailable');
      assert.throws(() => cli('recover-goal', queued.id, '--send'));
      const partial = cli('goals', queued.id);
      assert.equal(partial.code, 'delivery_unconfirmed');
      const first = join(home, partial.receipts.workspace.path);
      const inode = statSync(first).ino;
      assert.equal(readFileSync(block, 'utf8'), 'unavailable');
      rmSync(block);
      const run = cli('recover-goal', queued.id);
      assert.equal(run.id, queued.id);
      assert.equal(run.output_hash, partial.output_hash);
      assert.equal(run.input_hash, partial.input_hash);
      assert.equal(run.spent.model_calls, partial.spent.model_calls);
      assert.equal(run.spent.steps, partial.spent.steps + 1);
      assert.deepEqual(readFileSync(first), readFileSync(join(home, run.receipts.archive.path)));
      assert.deepEqual(submit().receipts, run.receipts);
      assert.equal(statSync(first).ino, inode);
      assert.equal(run.status, 'succeeded');
      assert.equal(run.result.total, i + 1);
      assert.equal(run.receipts.workspace.hash, run.output_hash);
      const log = cli('goals', run.id);
      assert.deepEqual(log.tried, ['first', good.id]);
      assert.ok([1, 2].includes(log.spent.model_calls));
      assert.equal(log.trace.filter((e: any) => e.action === 'retry_choice').length, log.spent.model_calls - 1);
      assert.ok(log.trace.some((e: any) => e.by === 'model' && e.choice === good.id));
      passed++;
      t.diagnostic('recovered both copies and verified choice ' + (i + 1) + ', calls ' + log.spent.model_calls);
    } catch {
      const latest = cli('goals')[0];
      if (!latest) throw new Error('No recorded goal');
      const run = cli('goals', latest.id);
      t.diagnostic(`choice ${i+1} failed: ${run.code}, steps ${run.spent.steps}, calls ${run.spent.model_calls}, stage ${run.trace.at(-1)?.action}, ${run.trace.at(-1)?.reason_code}, ${run.reason}`);
    }
  }
  assert.equal(passed, 5);
  const proof = cli('goals', cli('goals')[0].id);
  const proposal = cli('suggest-goal', proof.id, proof.question.id, proof.selected, '--always');
  cli('review-goal', proof.id, proposal.id, 'approve');
  const next = cli('goal', file);
  assert.equal(next.status, 'succeeded');
  assert.equal(next.selected, proof.selected);
  assert.equal(next.spent.model_calls, 0);
  assert.ok(next.trace.some((e: any) => e.by === 'policy'));
  cli('review-goal', proof.id, proposal.id, 'rollback');
  assert.deepEqual(cli('goals', next.id).receipts, next.receipts);
  assert.equal(cli('goals', next.id).current_policy.choice, null);
  t.diagnostic('reused the verified source without a model call and rolled back the preference');
});
