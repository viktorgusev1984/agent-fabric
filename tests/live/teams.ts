// Opt in only. A loopback fixture sequences native calls. Ollama judges the two
// reviews. Tool results, ownership, deliveries and shutdown come from the CLI.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';

const tools = ['team_create', 'task_create', 'agent', 'task_list', 'task_update',
  'send_message', 'request_shutdown', 'team_delete'];
const names = ['input-check', 'output-check'];
const read = (file: string) => readFileSync(file, 'utf8');
type Message = {
  role: string;
  content: { text: string }[];
  tool_calls?: { function: { name: string } }[];
};

async function review(model: string, role: string, task: string) {
  const response = await fetch('http://127.0.0.1:11434/api/chat', {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    signal: AbortSignal.timeout(90000),
    body: JSON.stringify({
      model, stream: false, think: false, options: { temperature: 0, num_predict: 180 },
      messages: [
        { role: 'system', content: role + '\nReturn only your verdict and a specific reason. No tools.' },
        { role: 'user', content: task },
      ],
      format: {
        type: 'object', required: ['verdict', 'reason'],
        properties: { verdict: { type: 'string', enum: ['PASS', 'FAIL', 'INCONCLUSIVE'] }, reason: { type: 'string' } },
      },
    }),
  });
  assert.ok(response.ok, 'Local Ollama request failed');
  const { verdict, reason } = JSON.parse((await response.json()).message.content);
  assert.ok(['PASS', 'FAIL', 'INCONCLUSIVE'].includes(verdict) && typeof reason === 'string' && reason.trim());
  return verdict + '. ' + reason;
}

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
  assert.ok(skill.includes('fabric invoke urgent input.json --expected ' + id) && role);
  const input = join(project, 'input.json');
  writeFileSync(input, read(sample('input')));
  const { result } = cli('invoke', 'urgent', input, '--expected', id);
  assert.deepEqual(result, { by_team: { North: 2, South: 1 }, total: 3 });
  const evidence = ['Contract: tickets must be an array. Actual: ' + read(input),
    'Count only high tickets by team and in total. Input: ' + read(input) + ' Result: ' + JSON.stringify(result)];
  const examples = [...skill.matchAll(/^   - (\{.*\})$/gm)].map(([, line]) => JSON.parse(line));
  assert.equal(examples.length, 4);
  const config = join(home, root);
  mkdirSync(config);
  writeFileSync(join(config, 'settings.json'), JSON.stringify({
    experimental: { agentTeam: true }, agents: { team: { maxTeammates: 2 } },
    tools: { toolSearch: { enabled: false }, eager: tools }, telemetry: { enabled: false },
  }));

  const done = new Set<string>();
  const approvals = new Set<string>();
  const reports = new Map<string, string>();
  const ids = new Map<string, string>();
  let shutdownRequests = 0;
  let deleted = false;
  const call = (name: string, args: object) => ({ name, arguments: JSON.stringify(args) });
  async function step(system: string, messages: Message[]) {
    const turn = messages.flatMap(m => m.tool_calls ?? []).length;
    const received = messages.filter(m => m.role === 'user').flatMap(m => m.content).map(c => c.text).join('\n');
    const results = messages.filter(m => m.role === 'tool').flatMap(m => m.content).map(c => c.text).join('\n');
    if (system.includes(skill.trim())) {
      if (turn === 0) return call('team_create', { team_name: 'fabric-test' });
      if (turn <= 2) {
        assert.ok(results.includes('Team "fabric-test" created.'));
        return call('task_create', { ...examples[turn - 1], description: evidence[turn - 1] });
      }
      if (turn <= 4) {
        const i = turn - 3;
        const spec = examples[i + 2];
        const taskId = /Task #(\d+) created/.exec(results.split('\n').find(line => line.includes(examples[i].subject)) ?? '')?.[1];
        assert.ok(taskId);
        ids.set(names[i], taskId);
        return call('agent', { ...spec, prompt: spec.prompt.replace('<id>', taskId).replace(/<.* evidence>/, evidence[i]) });
      }
      // Inboxes are drained asynchronously at native turn boundaries. A sent
      // request isn't evidence of delivery. Bound retries by the call budget.
      if (messages.some(m => m.tool_calls?.some(c => c.function.name === 'team_delete'))) {
        deleted = results.includes('Team "fabric-test" deleted.');
        return;
      }
      if (shutdownRequests !== 1) {
        const waiting = shutdownRequests === 0 ? done : approvals;
        for (let i = 0; i < 1000 && waiting.size < 2 && !failure; i++) await delay(100);
        assert.equal(waiting.size, 2);
        const delivered = names.every(name => {
          const message = shutdownRequests === 0 ? reports.get(name) : 'shutdown_approved';
          return received.includes('<teammate_message from="' + name + '">\n' + message + '\n</teammate_message>');
        });
        if (!delivered || turn === 5) {
          await delay(500);
          return call('task_list', {});
        }
      }
      if (shutdownRequests < 2) {
        for (const dir of ['teams', 'tasks']) assert.ok(existsSync(join(config, dir, 'fabric-test')));
        for (const name of names) assert.ok(results.includes('#' + ids.get(name) + ' [completed] @' + name));
        return call('request_shutdown', { to: names[shutdownRequests++] });
      }
      return call('team_delete', {});
    }
    assert.ok(system.includes(role), 'Missing exported reviewer instructions');
    const name = names.find(n => system.includes('read-only agent "' + n + '"'));
    assert.ok(name);
    const task = messages[0].content.find(c => c.text?.startsWith('Check '))?.text;
    assert.ok(task);
    const taskId = /task (\d+)/.exec(task)?.[1];
    assert.equal(taskId, ids.get(name));
    if (received.includes('The team leader has requested that you shut down')) {
      assert.ok(done.has(name));
      approvals.add(name);
      return call('send_message', { to: 'leader', message: 'shutdown_approved' });
    }
    if (turn === 0) return call('task_list', {});
    if (turn === 1) return call('task_update', { taskId, owner: name, status: 'in_progress' });
    if (turn === 2) {
      const message = 'Task ' + taskId + ' ' + await review(profile.model, role, task);
      reports.set(name, message);
      return call('send_message', { to: 'leader', message });
    }
    if (turn === 3) return call('task_update', { taskId, status: 'completed' });
    done.add(name);
  }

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
      assert.ok(n <= 36 && body.stream && body.model === profile.model);
      const [system, ...messages] = body.messages;
      const action = await step(system.content, messages);
      if (action) assert.ok(body.tools.some((tool: { function: { name: string } }) => tool.function.name === action.name));
      const chunk = (delta: object, finish_reason: string | null) => 'data: ' + JSON.stringify({
        id: 'chatcmpl-' + n, object: 'chat.completion.chunk', model: body.model,
        choices: [{ index: 0, delta, finish_reason }],
      }) + '\n\n';
      const delta = action
        ? { tool_calls: [{ index: 0, id: 'call_' + n, type: 'function', function: action }] }
        : { content: 'End of test turn.' };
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
    cwd: project, timeout: 180000, stdio: 'ignore',
    env: { HOME: home, PATH: process.env.PATH, OPENAI_API_KEY: key, NO_PROXY: '*', LANG: 'en_US.UTF-8' },
  });
  const [code] = await once(child, 'close');
  if (failure) throw failure;
  assert.equal(code, 0);
  assert.ok(deleted, 'No native deletion confirmation');
  for (const dir of ['teams', 'tasks']) assert.ok(!existsSync(join(config, dir, 'fabric-test')));
  for (const name of names) {
    assert.ok(reports.get(name)?.startsWith('Task ' + ids.get(name) + ' PASS. '), 'Review did not pass: ' + name);
  }
});
