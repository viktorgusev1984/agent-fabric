// Opt-in check of a real model step. Use only bundled synthetic data.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

test('verify a text contract through a native client and require owner review', t => {
  const client = process.env.FABRIC_VERIFY_CLIENT;
  assert.ok(client && process.env.FABRIC_CLIENTS_FILE, 'Set FABRIC_CLIENTS_FILE and FABRIC_VERIFY_CLIENT');
  const home = mkdtempSync(join(tmpdir(), 'fabric-checks-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const cli = (...args: string[]) => JSON.parse(execFileSync('./target/debug/fabric',
    ['--home', home, ...args], { encoding: 'utf8', stdio: 'pipe' }));
  const sample = (name: string) => 'examples/agents/meeting-' + name + '.json';
  const { id, runtime } = cli('generate', 'minutes', sample('session'),
    '--response', sample('plan'), '--client', client);
  assert.equal(runtime.client, client);
  const report = cli('verify', id, sample('checks'), '--send');
  assert.equal(report.passed, true);
  assert.equal(report.review, true);
  assert.ok(report.approval);
  assert.equal(report.cases.length, 1);
  assert.match(report.cases[0].actual, /макет/);
  assert.throws(() => cli('publish', id, '--approve', report.approval), /ручную оценку/);
  assert.equal(cli('agents', id).active, false);
});
