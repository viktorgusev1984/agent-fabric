// Local opt-in. The model chooses actions. The native CLI executes them.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, globSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { actions, verify } from './team-audit.ts';

const tools = ['team_create', 'task_create', 'agent', 'task_list', 'task_update',
  'send_message', 'request_shutdown', 'team_delete'];
const read = (file: string) => readFileSync(file, 'utf8');

// Never send an ambient key to a URL from a client profile. Remote runs
// require an explicit HTTPS endpoint and a dedicated credential together.
function provider() {
  const url = process.env.FABRIC_TEAM_BASE_URL;
  const key = process.env.FABRIC_TEAM_API_KEY;
  if (!url && !key) return { url: 'http://127.0.0.1:11434/v1', key: 'ollama' };
  assert.ok(url && key, 'Set both FABRIC_TEAM_BASE_URL and FABRIC_TEAM_API_KEY');
  const endpoint = new URL(url);
  assert.ok(endpoint.protocol === 'https:' && !endpoint.username && !endpoint.password &&
    !endpoint.search && !endpoint.hash, 'Provide a trusted HTTPS API base URL');
  return { url, key };
}

test('native team with two independent reviews and direct model access', async t => {
  const file = process.env.FABRIC_CLIENTS_FILE;
  const client = process.env.FABRIC_TEAM_CLIENT;
  assert.ok(file && client, 'Set FABRIC_CLIENTS_FILE and FABRIC_TEAM_CLIENT');
  const home = mkdtempSync(join(tmpdir(), 'fabric-teams-'));
  t.after(() => rmSync(home, { recursive: true, force: true }));
  const project = join(home, 'project');
  const cli = (...args: string[]) => JSON.parse(execFileSync('./target/debug/fabric',
    ['--home', join(home, 'catalog'), ...args], { encoding: 'utf8', stdio: 'pipe' }));
  const sample = (name: string) => 'examples/agents/tickets-' + name + '.json';
  const { id } = cli('generate', 'urgent', sample('session'), '--response', sample('plan'));
  cli('publish', id, '--approve', cli('verify', id, sample('checks')).approval);
  cli('export', id, '--mode', 'team', '--out', project, '--client', client);
  const profile = JSON.parse(read(file)).clients[client];
  assert.ok(profile.kind === 'qwen-code' && profile.teams);
  const root = profile.project_dir ?? '.qwen';
  const skill = read(join(project, root, 'skills/fabric-urgent/SKILL.md'));
  const role = read(join(project, root, 'agents/urgent-reviewer.md')).split('---\n').at(-1)!.trim();
  assert.ok(skill.includes('fabric invoke urgent input.json --expected ' + id) && role && skill.includes('## Native team review'));
  const input = join(project, 'input.json');
  writeFileSync(input, read(sample('input')));
  const { result } = cli('invoke', 'urgent', input, '--expected', id);
  assert.deepEqual(result, { by_team: { North: 2, South: 1 }, total: 3 });
  const evidence = 'Contract: tickets must be an array. Count only priority high by team and in total. ' +
    'Complete input snapshot: ' + JSON.stringify(JSON.parse(read(input))) + '. Actual result: ' + JSON.stringify(result);
  // Account profiles keep authentication in the client. Never overwrite user
  // settings or scan unrelated chats. Restrict the audit to this random ID.
  const account = Boolean(profile.auth_type);
  const api = account ? null : provider();
  const session = randomUUID();
  const team = 'fabric-' + session.slice(0, 12);
  const userHome = account ? process.env.HOME! : home;
  assert.ok(userHome);
  const config = join(userHome, root);
  const settings = account ? join(project, root) : config;
  mkdirSync(settings, {recursive:true});
  writeFileSync(join(settings, 'settings.json'), JSON.stringify({
    model: { generationConfig: { samplingParams: { temperature: 0 },
      extra_body: { enable_thinking: false } } },
    experimental: { agentTeam: true }, agents: { team: { maxTeammates: 2 } },
    memory: { enableManagedAutoMemory: false, enableManagedAutoDream: false },
    tools: { toolSearch: { enabled: false }, eager: tools }, telemetry: { enabled: false },
  }));

  const child = spawn(profile.bin, [
    ...(profile.sandbox ? ['--sandbox', profile.sandbox] : []),
    ...(api ? ['--auth-type', 'openai', '--openai-base-url', api.url] :
      ['--auth-type', profile.auth_type, '--session-id', session]),
    '--model', profile.model, '--approval-mode', 'default', '--max-tool-calls', '30',
    '--max-session-turns', '30', '--max-subagent-depth', '1', '--telemetry=false',
    '--output-format', 'stream-json', '--core-tools', ...tools, '--allowed-tools', ...tools,
    '--system-prompt', skill.slice(skill.indexOf('## Native team review')),
    '-p', 'I authorize two read-only teammates and sharing synthetic evidence. ' +
      'The pinned invocation succeeded. Review only. Use fresh team ' + team + '. ' +
      'Use only the inline data. No files. Verify and fully close the team autonomously. ' +
      'I authorize exactly two reviews, one report and one shutdown request per reviewer. ' +
      'When a reply is pending, a short status in plain text is enough. No duplicate requests or reminders. ' +
      'Copy only the following evidence block verbatim into each assignment.\n' +
      'BEGIN EVIDENCE\n' + evidence + '\nEND EVIDENCE',
  ], {
    cwd: project, timeout: 600000, stdio: ['ignore', 'pipe', 'ignore'],
    env: { HOME: userHome, PATH: process.env.PATH, NODE_USE_SYSTEM_CA: '1',
      ...(api ? {OPENAI_API_KEY: api.key} : {}), LANG: 'en_US.UTF-8' },
  });
  let stream = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { stream += chunk; });
  const [code] = await once(child, 'close');
  assert.equal(code, 0, 'Native CLI failed or timed out');
  if (account) {
    const events = stream.trim().split('\n').map(line => JSON.parse(line));
    const replies = events.filter(e => e.type === 'assistant');
    assert.ok(events[0].model === profile.model && replies.length &&
      replies.every(e => e.message.model === profile.model), 'Unexpected team model');
  }
  const logs = globSync('projects/*/chats/' + (account ? session : '*') + '.jsonl', { cwd: config });
  assert.equal(logs.length, 1, 'Expected one native session');
  const history = actions(read(join(config, logs[0])), message => t.diagnostic(message));
  t.diagnostic(history.length + ' native events');
  verify(history, team);
  for (const { args } of history.filter(a => a.tool === 'agent')) {
    assert.ok(typeof args.prompt === 'string' && args.prompt.includes(evidence),
      'Incomplete evidence in reviewer assignment');
  }
  for (const dir of ['teams', 'tasks']) assert.ok(!existsSync(join(config, dir, team)));
});
