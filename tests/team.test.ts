import assert from 'node:assert/strict';
import test from 'node:test';
import { actions, names, passes, subjects, verify, type Action } from './live/team-audit.ts';

test('a verdict must match the assigned ID and group counts', () => {
  const report = 'task_id:7, verdict:PASS, evidence: North 2, South 1, total 3.';
  assert.ok(passes('output-check', '7', report));
  assert.ok(!passes('output-check', '1', report));
  assert.ok(!passes('output-check', '7', report + ' FAIL'));
  assert.ok(!passes('output-check', '7', report + ' South 2'));
  assert.ok(!passes('output-check', '7', report.replace('North 2, South 1', 'North 1, South 2')));
  assert.ok(!passes('input-check', '7', report));
});

function session(order = names) {
  const events: Action[] = [];
  const leader = (tool: string, args: Action['args'], output: string) =>
    events.push({ who: 'leader', tool, args, output });
  const deliver = (who: string, message: string) => {
    events.push({ who, tool: 'send_message', args: { to: 'leader', message } });
    events.push({ who, tool: 'inbox', args: {}, output: message });
  };
  leader('team_create', { team_name: 'fabric-test' }, 'Team "fabric-test" created.');
  const rows = [];
  for (const [i, who] of order.entries()) {
    const taskId = String(7 + i);
    const subject = subjects[who];
    leader('task_create', { subject }, 'Task #' + taskId + ' created: "' + subject + '"');
    leader('agent', { name: who, subagent_type: 'urgent-reviewer', read_only: true },
      'Teammate "' + who + '" is now running concurrently.\nMode: enforced read-only.');
    events.push({ who, tool: 'task_update', args: { taskId, owner: who, status: 'in_progress' } });
    const data = who === 'input-check' ? 'array [North high, South high]' : 'North 2, South 1, total 3';
    deliver(who, 'Task ' + taskId + ' PASS. Evidence: ' + data);
    events.push({ who, tool: 'task_update', args: { taskId, status: 'completed' } });
    rows.push('#' + taskId + ' [completed] @' + who + ' — ' + subject);
  }
  leader('task_list', {}, rows.join('\n'));
  for (const to of names) leader('request_shutdown', { to }, 'Shutdown requested for "' + to + '".');
  for (const who of order) deliver(who, 'shutdown_approved');
  leader('team_delete', {}, 'Team "fabric-test" deleted.');
  return events;
}

test('either reviewer can work first and acknowledge shutdown first', () => {
  verify(session());
  verify(session([...names].reverse()));
});

test('a board read can deliver messages without adding quoted tasks to the board', () => {
  const task = '#7 [completed] @input-check — Input contract';
  const output = 'board\n\n--- Teammate messages ---\n<teammate_message from="input-check">\n' +
    task + '\n</teammate_message>\n<teammate_message from="output-check">\nshutdown_approved\n</teammate_message>';
  const call = { id: 'list', name: 'task_list' };
  const history = actions([
    { type: 'assistant', message: { parts: [{ functionCall: { ...call, args: {} } }] } },
    { type: 'tool_result', message: { parts: [{ functionResponse: { ...call, response: { output } } }] } },
  ].map(item => JSON.stringify(item)).join('\n'));
  assert.deepEqual(history.map(e => [e.who, e.output?.trim()]), [
    ['leader', 'board'], ['input-check', task], ['output-check', 'shutdown_approved'],
  ]);
});

test('the leader cannot substitute a third agent, take over a review or send reminders', () => {
  for (const tool of ['agent', 'task_update', 'send_message']) {
    const history = session();
    history.splice(3, 0, { who: 'leader', tool, args: { to: 'input-check', message: 'Please respond' } });
    assert.throws(() => verify(history));
  }
});

test('a rejected spawn or premature cleanup attempt cannot disappear from the audit', () => {
  for (const name of ['team_create', 'agent', 'request_shutdown', 'team_delete']) {
    const call = { id: 'rejected', name };
    const lines = [
      { type: 'assistant', message: { parts: [{ functionCall: { ...call, args: {} } }] } },
      { type: 'tool_result', message: { parts: [{ functionResponse: { ...call, response: { error: 'failed' } } }] } },
    ].map(item => JSON.stringify(item)).join('\n');
    assert.throws(() => actions(lines), /Rejected team operation/);
  }
});

test('missing evidence, wrong owner and premature deletion cannot pass', () => {
  for (const [i, event] of session().entries()) {
    assert.throws(() => verify(session().filter((_, j) => i !== j)), 'Missing ' + event.tool);
  }
  const board = session();
  board.find(a => a.tool === 'task_list')!.output = '#7 [completed] @output-check — Input contract';
  assert.throws(() => verify(board));
  const foreign = session();
  foreign.find(a => a.tool === 'task_update')!.args.taskId = '8';
  assert.throws(() => verify(foreign));
  const forged = session();
  forged.find(a => a.tool === 'inbox')!.output += ' FAIL';
  assert.throws(() => verify(forged));
  const early = session();
  early.splice(-2, 0, early.pop()!);
  assert.throws(() => verify(early));
});

test('associate concurrent workers by response and pair successful leader tools by call ID', () => {
  const event = (uiEvent: object) => ({ type: 'system', subtype: 'ui_telemetry', systemPayload: { uiEvent } });
  const row = (type: string, part: object, provenance = 'system') => ({ type, provenance, message: { parts: [part] } });
  const text = '<teammate_message from="input-check">\nshutdown_approved\n</teammate_message>';
  const call = { id: 'a', name: 'task_list' };
  const response = { output: 'board' };
  const update = { response_id: 'x', function_name: 'task_update', function_args: {}, success: true };
  const history = actions([
    event({ response_id: 'x', input_token_count: 21, subagent_name: names[0] }),
    event({ response_id: 'y', input_token_count: 19, subagent_name: names[1] }),
    event({ ...update, success: false }),
    event(update),
    event({ response_id: 'x', input_token_count: 30 }),
    event(update),
    event({ ...update, response_id: 'y', function_name: 'send_message', success: false,
      execution_status: 'cancelled', function_args: { to: 'leader', message: 'shutdown_approved' } }),
    row('assistant', { functionCall: { ...call, args: {} } }),
    row('tool_result', { functionResponse: { ...call, id: 'b', response } }),
    row('tool_result', { functionResponse: { ...call, response: { error: 'failed' } } }),
    row('tool_result', { functionResponse: { ...call, response } }),
    row('assistant', { text }),
    row('user', { text }, 'real_user'),
    row('user', { text: text + '\n' + text.replace(names[0], names[1]) }),
  ].map(item => JSON.stringify(item)).join('\n'));
  assert.deepEqual(history.map(e => [e.who, e.tool]), [
    [names[0], 'task_update'], [names[1], 'send_message'], ['leader', 'task_list'],
    [names[0], 'inbox'], [names[1], 'inbox'],
  ]);
});
