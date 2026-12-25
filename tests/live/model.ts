import assert from 'node:assert/strict';
import { conflict, names, subjects, type Decision, type State } from './team-policy.ts';

const leaderTools = ['agent', 'task_create', 'task_list', 'team_delete', 'request_shutdown', 'team_create'];
const reviewerTools = ['task_list', 'task_update', 'send_message'];
export const tools = [...new Set([...leaderTools, ...reviewerTools])];

// Constrain the local model to the subset of native argument shapes used by
// this fixture. All role capabilities are offered on every new CLI turn.
function schema(who: string, actions: string[]) {
  const fields: Record<string, Record<string, string | (string | boolean)[]>> = {
    team_create: { team_name: ['fabric-test'] }, team_delete: {},
    agent: { name: names, subagent_type: ['urgent-reviewer'], description: 'string', prompt: 'string', read_only: [true] },
    task_list: {}, task_create: { subject: Object.values(subjects), description: 'string' },
    request_shutdown: { to: names }, send_message: { to: ['leader'], message: 'string' },
    task_update: { taskId: 'string', owner: [who], status: ['in_progress', 'completed'] },
    respond: { text: 'string' },
  };
  return { oneOf: actions.map(action => {
    const properties = Object.fromEntries(Object.entries({ action: [action], ...fields[action] })
      .map(([key, value]) => [key, Array.isArray(value) ? { enum: value } : { type: value }]));
    return { type: 'object', properties, required: Object.keys(properties), additionalProperties: false };
  }) };
}

export async function choose(model: string, who: string, instructions: string, task: string,
  history: string, state: State, assigned?: string) {
  const leader = who === 'leader';
  const allowed = leader ? leaderTools : reviewerTools;
  const goals = leader
    ? 'Goal: review AND delete team after 2 PASS reports, 2 completed tasks and 2 shutdown approvals. For messages choose respond and wait.'
    : 'Goal: own task, send evidence and complete task. You may finish ONLY when the task status is completed. Finish with respond when done. On native shutdown request send shutdown_approved.';
  const prompt = 'You are ' + who + '. ' + task + '\n' + goals + '\nAvailable actions: ' + allowed.join(', ') +
    ', respond (end turn to wait or finish).\nActual history so far:\n' + history +
    '\nChoose ONE next action. Do not repeat successful actions. Meet all goals. ' + goals;
  const rejected = new Set<string>();
  let feedback = '';
  for (let retry = 0; retry < 7; retry++) {
    const actions = [...allowed, 'respond'].filter(action => !rejected.has(action));
    if (!actions.length) break;
    const response = await fetch('http://127.0.0.1:11434/api/chat', {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      signal: AbortSignal.timeout(90000),
      body: JSON.stringify({
        model, stream: false, think: false, format: schema(who, actions),
        messages: [{ role: 'system', content: instructions }, { role: 'user', content: prompt + feedback }],
        options: { temperature: retry * 0.1, num_predict: 320 },
      }),
    });
    assert.ok(response.ok, 'Local Ollama request failed');
    const choice: Decision = JSON.parse((await response.json()).message.content);
    assert.ok(actions.includes(choice.action));
    const issue = conflict(who, state, choice, assigned);
    if (!issue) return { choice, retry };
    // Preserve calls that could succeed with different arguments.
    if (!['task_create', 'agent', 'task_update', 'send_message', 'request_shutdown'].includes(choice.action)
        || feedback.includes(issue)) rejected.add(choice.action);
    feedback += '\nRejected ' + choice.action + ': ' + issue + ' Choose a valid action.';
  }
  throw Error(who + ' exhausted retries: ' + [...rejected].join(', '));
}
