// Local opt-in. The model chooses actions. The native CLI executes them.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { choose, tools } from './model.ts';
import { names, observe, passes, type Event } from './team-policy.ts';

const read = (file: string) => readFileSync(file, 'utf8');
type Message = {
  role: string;
  content: { text: string }[];
  tool_calls?: { function: { name: string; arguments: string } }[];
};

test('native team with two local model reviews', async t => {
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
  cli('publish', id, '--approve', cli('trial', id).approval);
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
  const tickets = JSON.parse(read(input)).tickets.map((t: { team: string; priority: string }) =>
    t.team + ' ' + t.priority).join(', ');
  const counts = Object.entries(result.by_team).map(([name, count]) => name + ' ' + count).join(', ');
  const evidence = 'Review tickets. Contract: tickets is an array. Data: ' + tickets +
    '. Count only high. Result ' + counts + ', total ' + result.total + '. Include data for both reviewers.';
  const config = join(home, root);
  mkdirSync(config);
  writeFileSync(join(config, 'settings.json'), JSON.stringify({
    experimental: { agentTeam: true }, agents: { team: { maxTeammates: 2 } },
    memory: { enableManagedAutoMemory: false, enableManagedAutoDream: false },
    tools: { toolSearch: { enabled: false }, eager: tools }, telemetry: { enabled: false },
  }));

  let board = observe([]);
  const workers = new Map<string, ReturnType<typeof observe>>();
  const reports = new Map<string, string>();
  const acknowledgements = new Set<string>();
  let retries = 0;
  let count = 0;
  let failure: unknown;
  const key = crypto.randomUUID();
  const server = createServer(async (req, res) => {
    if (req.headers.authorization !== 'Bearer ' + key) return res.writeHead(403).end();
    try {
      let raw = '';
      for await (const chunk of req) raw += chunk;
      const body = JSON.parse(raw);
      const n = ++count;
      assert.ok(n <= 48 && body.stream && body.model === profile.model);
      const [system, first, ...history] = body.messages;
      const leader = system.content.includes(skill.trim());
      const who = leader ? 'leader' : names.find(name => system.content.includes('read-only agent "' + name + '"'));
      assert.ok(who && (leader || system.content.includes(role)), 'Missing native role');
      const instructions = leader ? skill.slice(skill.indexOf('## Native team review')) : role;
      const task = leader ? evidence : first.content.map((c: { text: string }) => c.text)
        .find((text: string) => text && !text.startsWith('<system-reminder>') && !text.startsWith('Current memory'));
      assert.ok(task, 'Missing assignment');
      const events = history.flatMap((m: Message) => {
        if (m.role === 'assistant') return (m.tool_calls ?? []).map(({ function: call }) =>
          ({ role: m.role, text: call.name + ' ' + call.arguments }));
        return m.content.filter(c => c.text && !c.text.startsWith('<system-reminder>') && !c.text.startsWith('Current memory'))
          .map(c => ({ role: m.role, text: c.text.split('\n\nYou will receive')[0] }));
      });
      const state = observe(events);
      if (leader) board = state;
      else workers.set(who, state);
      const transcript = events.map((e: Event) => e.role === 'tool' ? 'CLI: ' + e.text : e.text).join('\n');
      const assigned = board.reviews.find(r => r.name === who)?.id;
      const { choice, retry } = await choose(profile.model, who, instructions, task, transcript, state, assigned);
      retries += retry;
      const { action: name, ...args } = choice;
      const action = name === 'respond' ? null : { name, arguments: JSON.stringify(args) };
      if (action) assert.ok(body.tools.some((tool: { function: { name: string } }) => tool.function.name === name));
      if (name === 'send_message') {
        if (!state.shutdown) reports.set(who, String(args.message));
        else if (args.message === 'shutdown_approved') acknowledgements.add(who);
      }
      if (name === 'team_delete') {
        assert.ok(names.every(member => acknowledgements.has(member)), 'Missing native shutdown approval');
        for (const dir of ['teams', 'tasks']) assert.ok(existsSync(join(config, dir, 'fabric-test')));
      }
      const chunk = (delta: object, finish_reason: string | null) => 'data: ' + JSON.stringify({
        id: 'chatcmpl-' + n, object: 'chat.completion.chunk', model: body.model,
        choices: [{ index: 0, delta, finish_reason }],
      }) + '\n\n';
      const delta = action
        ? { tool_calls: [{ index: 0, id: 'call_' + n, type: 'function', function: action }] }
        : { content: args.text };
      res.writeHead(200, { 'Content-Type': 'text/event-stream' });
      res.end(chunk({ role: 'assistant', ...delta }, null) + chunk({}, action ? 'tool_calls' : 'stop') + 'data: [DONE]\n\n');
    } catch (error) {
      failure ??= error;
      res.writeHead(400).end();
    }
  });
  server.listen(0, '127.0.0.1');
  t.after(() => { server.close(); server.closeAllConnections(); });
  await once(server, 'listening');
  const address = server.address();
  assert.ok(address && typeof address !== 'string');
  const child = spawn(profile.bin, [
    ...(profile.sandbox ? ['--sandbox', profile.sandbox] : []),
    '--auth-type', 'openai', '--openai-base-url', 'http://127.0.0.1:' + address.port + '/v1',
    '--model', profile.model, '--approval-mode', 'default', '--max-tool-calls', '30',
    '--max-session-turns', '30', '--max-subagent-depth', '1', '--telemetry=false',
    '--output-format', 'stream-json', '--core-tools', ...tools, '--allowed-tools', ...tools,
    '--system-prompt', 'Follow this skill. Only use native coordination tools.\n' + skill,
    '-p', 'I authorize two read-only teammates and sharing synthetic evidence. The pinned invocation succeeded. Review only.',
  ], {
    cwd: project, timeout: 420000, stdio: 'ignore',
    env: { HOME: home, PATH: process.env.PATH, OPENAI_API_KEY: key, NO_PROXY: '*', LANG: 'en_US.UTF-8' },
  });
  const [code] = await once(child, 'close');
  if (failure) throw failure;
  assert.equal(code, 0);
  assert.ok(board.created && board.deleted, 'Missing native creation or deletion confirmation');
  assert.equal(new Set(board.reviews.map(r => r.id)).size, 2);
  for (const r of board.reviews) {
    const worker = workers.get(r.name);
    assert.ok(r.id && r.launched && r.completed, 'Missing completed task for ' + r.name);
    assert.ok(worker?.sent && worker.shutdown && r.requested && r.approved && acknowledgements.has(r.name),
      'Missing delivery or shutdown acknowledgement for ' + r.name);
    for (const status of ['in_progress', 'completed']) {
      assert.ok(worker.updates.some(u => u.id === r.id && u.owner === r.name && u.status === status),
        'Missing ' + status + ' confirmation for ' + r.name);
    }
    const report = reports.get(r.name);
    assert.ok(report && r.messages.includes(report), 'Report missing at leader');
    assert.ok(passes(r.name, r.id, report), 'Missing or incorrect verdict, ID or evidence from ' + r.name);
  }
  for (const dir of ['teams', 'tasks']) assert.ok(!existsSync(join(config, dir, 'fabric-test')));
  t.diagnostic(count + ' CLI turns, ' + retries + ' model retries');
});
