import assert from 'node:assert/strict';

export const subjects: Record<string, string> = {
  'input-check': 'Input contract', 'output-check': 'Output consistency',
};
export const names = Object.keys(subjects);
export type Action = {
  who: string;
  tool: string;
  args: Record<string, unknown>;
  output?: string;
};

// Read only the CLI's fresh project transcript, after the process has exited.
// A worker's tool event has no name tag. Associate it with the native API
// response that caused it, never with the most recently active teammate.
export function actions(lines: string, diagnostic?: (message: string) => void): Action[] {
  const calls = new Map<string, Action>();
  const authors = new Map<string, string>();
  const history: Action[] = [];
  function inbox(messages: string) {
    for (const [, sender, text] of messages.matchAll(/<teammate_message from="([^"]+)">\n([\s\S]*?)\n<\/teammate_message>/g)) {
      history.push({ who: sender, tool: 'inbox', args: {}, output: text.trim() });
    }
  }
  for (const line of lines.trim().split('\n')) {
    const row = JSON.parse(line);
    if (row.type === 'system' && row.subtype === 'ui_telemetry') {
      const event = row.systemPayload.uiEvent;
      if (event.input_token_count && event.response_id) {
        authors.set(event.response_id, event.subagent_name ?? '');
      }
      const who = authors.get(event.response_id);
      // The runtime aborts a worker as soon as it accepts its shutdown
      // message. Keep this attempt only to pair it with the leader's receipt.
      const exiting = event.execution_status === 'cancelled' &&
        event.function_name === 'send_message' && event.function_args?.message === 'shutdown_approved';
      if (who && event.function_name && (event.success === true || exiting)) {
        history.push({ who, tool: event.function_name, args: event.function_args });
      } else if (who && event.function_name && event.success === false) {
        // A reviewer can correct an invalid ID itself. Surface the attempt
        // without counting it as a transition or printing the native error.
        diagnostic?.(event.function_name === 'task_update'
          ? 'Rejected reviewer task update' : 'Unsuccessful reviewer tool call');
      }
    }
    for (const part of row.message?.parts ?? []) {
      if (row.type === 'assistant' && part.functionCall) {
        const { id, name, args } = part.functionCall;
        // A reminder or an ownership change is a violation even when
        // the CLI rejects it or the leader later undoes it.
        assert.ok(['team_create', 'task_create', 'agent', 'task_list', 'request_shutdown', 'team_delete'].includes(name),
          'Unexpected leader tool');
        assert.ok(id && !calls.has(id), 'Missing or duplicate leader call ID');
        calls.set(id, { who: 'leader', tool: name, args });
      }
      if (row.type === 'tool_result' && part.functionResponse) {
        const { id, name, response } = part.functionResponse;
        const call = calls.get(id);
        // Never print native error contents, which can include local paths.
        if (call && call.tool === name) {
          if (response.error) assert.fail('Rejected team operation: ' + name);
          assert.ok(typeof response.output === 'string', 'Missing leader tool result');
          // A board read can consume pending messages. Do not treat any
          // lines quoted by a teammate as authoritative task status.
          const [output, messages] = name === 'task_list'
            ? response.output.split('\n--- Teammate messages ---\n', 2) : [response.output];
          history.push({ ...call, output });
          if (messages) inbox(messages);
          calls.delete(id);
        }
      }
      if (row.type === 'user' && row.provenance === 'system' && typeof part.text === 'string') {
        inbox(part.text);
      }
    }
  }
  assert.equal(calls.size, 0, 'Unresolved leader call');
  return history;
}

// Compare the synthetic fixture with the actual delivered review. A task
// number or a stray digit in the input is not evidence for a group count.
export function passes(name: string, id: string, report: string) {
  const verdicts = report.match(/\b(PASS|FAIL|INCONCLUSIVE)\b/g);
  if (verdicts?.length !== 1 || verdicts[0] !== 'PASS') return false;
  const taskIds = [...report.matchAll(/\btask(?:_id| id)?[\s:#*]*(\d+)\b/gi)];
  if (!taskIds.length || taskIds.some(m => m[1] !== id)) return false;
  if (name === 'input-check') return /\barray\b/i.test(report) && /\b(North|South)\b/i.test(report)
    && /\b(high|low)\b/i.test(report);
  const counts = (pattern: RegExp, expected: string) => {
    const matches = [...report.matchAll(pattern)];
    return matches.length > 0 && matches.every(m => m[1] === expected);
  };
  return counts(/\bNorth\W+(?:(?:has|is|high)\W+)?(\d+)\b/gi, '2') &&
    counts(/\bSouth\W+(?:(?:has|is|high)\W+)?(\d+)\b/gi, '1') &&
    counts(/\btotal\W+(?:(?:is|high)\W+)?(\d+)\b/gi, '3');
}

export function verify(history: Action[], team = 'fabric-test') {
  const before = (a: Action, b: Action) => history.indexOf(a) < history.indexOf(b);
  const leader = (tool: string) => history.filter(a => a.who === 'leader' && a.tool === tool);
  const once = (events: Action[], label: string) => {
    assert.equal(events.length, 1, 'Expected one ' + label);
    return events[0];
  };
  const creation = once(leader('team_create'), 'creation');
  assert.ok(creation.output?.startsWith('Team "' + team + '" created.'));
  const removal = once(leader('team_delete'), 'deletion');
  assert.ok(removal.output?.startsWith('Team "' + team + '" deleted.'));
  const tasks = leader('task_create');
  assert.equal(tasks.length, 2);
  assert.equal(leader('agent').length, 2);
  const requests = leader('request_shutdown');
  assert.equal(requests.length, 2, 'Expected exactly two shutdown requests');
  const board = leader('task_list').filter(a => before(a, requests[0])).at(-1);
  assert.ok(board, 'Missing board before shutdown');
  assert.equal(leader('task_update').length, 0);
  assert.equal(leader('send_message').length, 0, 'Unexpected message from the leader');
  const ids = new Set<string>();
  for (const name of names) {
    const subject = subjects[name];
    const task = once(tasks.filter(a => a.args.subject === subject), subject);
    const match = /^Task #(\d+) created: "([^"]+)"/.exec(task.output ?? '');
    assert.ok(match && match[2] === subject, 'Missing task ID for ' + name);
    const id = match[1];
    ids.add(id);
    const agent = once(leader('agent').filter(a => a.args.name === name), 'spawn for ' + name);
    assert.ok(agent.args.read_only === true && agent.args.subagent_type === 'urgent-reviewer');
    assert.ok(agent.output?.startsWith('Teammate "' + name + '" is now running concurrently.') &&
      agent.output.includes('Mode: enforced read-only.'));
    const mine = history.filter(a => a.who === name);
    const updates = mine.filter(a => a.tool === 'task_update');
    assert.equal(updates.length, 2, 'Unexpected task transition for ' + name);
    assert.ok(updates.every(a => a.args.taskId === id && (!a.args.owner || a.args.owner === name)));
    const claim = once(updates.filter(a => a.args.status === 'in_progress' && a.args.owner === name), 'claim for ' + name);
    const close = once(updates.filter(a => a.args.status === 'completed'), 'completion for ' + name);
    const sent = mine.filter(a => a.tool === 'send_message');
    assert.ok(sent.every(a => a.args.to === 'leader'), 'Unexpected recipient for ' + name);
    const report = once(sent.filter(a => a.args.message !== 'shutdown_approved'), 'report from ' + name);
    assert.ok(typeof report.args.message === 'string' && passes(name, id, report.args.message), 'Invalid review from ' + name);
    const delivery = once(mine.filter(a => a.tool === 'inbox' && a.output === report.args.message), 'delivery from ' + name);
    const shutdown = once(requests.filter(a => a.args.to === name), 'shutdown request for ' + name);
    assert.ok(shutdown.output?.startsWith('Shutdown requested for "' + name + '".'));
    const reply = once(sent.filter(a => a.args.message === 'shutdown_approved'), 'approval from ' + name);
    const receipt = once(mine.filter(a => a.tool === 'inbox' && a.output === 'shutdown_approved'), 'approval delivery from ' + name);
    assert.ok(before(creation, task) && before(task, agent) && before(agent, claim));
    assert.ok(before(claim, report) && before(report, close) && before(report, delivery));
    assert.ok(before(delivery, requests[0]) && before(close, board) &&
      board.output?.split('\n').includes('#' + id + ' [completed] @' + name + ' — ' + subject),
    'Missing review or completed board before shutdown for ' + name);
    assert.ok(before(shutdown, reply) && before(reply, receipt) && before(receipt, removal));
    if (shutdown === requests[0]) {
      assert.ok(before(receipt, requests[1]), 'Another shutdown is still pending');
    }
  }
  assert.equal(ids.size, 2);
}
