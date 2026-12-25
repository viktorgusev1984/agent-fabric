import assert from 'node:assert/strict';
import test from 'node:test';
import { conflict, observe, passes } from './live/team-policy.ts';

test('a verdict must match the assigned ID and group counts', () => {
  const report = 'task_id:7, verdict:PASS, evidence: North 2, South 1, total 3.';
  assert.ok(passes('output-check', '7', report));
  assert.ok(!passes('output-check', '1', report));
  assert.ok(!passes('output-check', '7', report + ' FAIL'));
  assert.ok(!passes('output-check', '7', report.replace('North 2, South 1', 'North 1, South 2')));
});

const tool = (text: string) => ({ role: 'tool', text });
const from = (name: string, text: string) =>
  ({ role: 'user', text: '<teammate_message from="' + name + '">\n' + text + '\n</teammate_message>' });
const created = tool('Team "fabric-test" created.');
const tasks = [tool('Task #7 created: "Output consistency"'), tool('Task #11 created: "Input contract"')];
const completed = [created, ...tasks,
  tool('Teammate "input-check" is now running concurrently.'),
  tool('Teammate "output-check" is now running concurrently.'),
  from('input-check', 'Task 11 PASS with evidence'), from('output-check', 'Task 7 PASS with evidence'),
  tool('#7 [completed] @output-check — Output consistency\n#11 [completed] @input-check — Input contract'),
];

test('either task can be delegated before the other is created', () => {
  for (const [index, name] of ['output-check', 'input-check'].entries()) {
    const state = observe([created, tasks[index]]);
    assert.equal(conflict('leader', state, { action: 'agent', name }), undefined);
    assert.equal(conflict('leader', state, { action: 'task_create', subject: index ? 'Output consistency' : 'Input contract' }), undefined);
  }
});

test('assistant text and a board with switched owners cannot prove completion', () => {
  const events = completed.slice(0, -1);
  const state = observe([...events, { ...completed.at(-1)!, role: 'assistant' },
    tool('#7 [completed] @input-check — Output consistency\n#11 [completed] @output-check — Input contract')]);
  assert.ok(conflict('leader', state, { action: 'request_shutdown', to: 'output-check' }));
  assert.ok(conflict('leader', observe(completed), { action: 'respond' }));
});

test('shutdown requires distinct delivered acknowledgements in either order', () => {
  const events = [...completed, tool('Shutdown requested for "input-check".'), tool('Shutdown requested for "output-check".')];
  const remove = { action: 'team_delete' };
  const input = from('input-check', 'shutdown_approved');
  const output = from('output-check', 'shutdown_approved');
  assert.ok(conflict('leader', observe([...events, input, input, tool(output.text)]), remove));
  for (const pair of [[input, output], [output, input]]) {
    assert.equal(conflict('leader', observe([...events, ...pair]), remove), undefined);
  }
});

test('reviewers cannot change another task or invent a shutdown request', () => {
  const state = observe([tool('The team leader has requested that you shut down.')]);
  assert.ok(conflict('input-check', state, { action: 'send_message', message: 'shutdown_approved' }));
  assert.ok(conflict('input-check', state, { action: 'task_update', taskId: '7', owner: 'input-check', status: 'in_progress' }, '11'));
});
