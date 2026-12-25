// The test exercises a successful two-review contract. Only native tool results
// and delivered messages count as observations. Assistant prose is never proof.
export const subjects: Record<string, string> = {
  'input-check': 'Input contract', 'output-check': 'Output consistency',
};
export const names = Object.keys(subjects);
export type Decision = { action: string; [field: string]: string | boolean };
export type Event = { role: string; text: string };

// Compare the synthetic fixture with the actual delivered review. A task
// number or a stray digit in the input is not evidence for a group count.
export function passes(name: string, id: string, report: string) {
  const verdicts = report.match(/\b(PASS|FAIL|INCONCLUSIVE)\b/g);
  if (verdicts?.length !== 1 || verdicts[0] !== 'PASS') return false;
  if (!new RegExp('task(?:_id| id)?[^0-9]*' + id + '\\b', 'i').test(report)) return false;
  if (name === 'input-check') return /North/i.test(report) && /South/i.test(report) && /array|low/i.test(report);
  return /\bNorth\W+(?:has |is )?2\b/i.test(report) &&
    /\bSouth\W+(?:has |is )?1\b/i.test(report) && /\btotal\W+(?:is )?3\b/i.test(report);
}

export function observe(events: Event[]) {
  const results = events.filter(e => e.role === 'tool').map(e => e.text);
  const inbox = events.filter(e => e.role === 'user').map(e => e.text).join('\n');
  const reviews = names.map(name => {
    const subject = subjects[name];
    const id = results.map(line => /^Task #(\d+) created: "([^"]+)"/.exec(line))
      .find(match => match?.[2] === subject)?.[1];
    const messages = Array.from(inbox.matchAll(/<teammate_message from="([^"]+)">\n([\s\S]*?)\n<\/teammate_message>/g))
      .filter(match => match[1] === name).map(match => match[2].trim());
    return {
      name, id, subject, messages,
      launched: results.some(r => r.startsWith('Teammate "' + name + '" is now running concurrently.')),
      completed: !!id && results.some(r => r.split('\n').includes('#' + id + ' [completed] @' + name + ' — ' + subject)),
      reported: messages.some(text => /\b(PASS|FAIL|INCONCLUSIVE)\b/.test(text)),
      requested: results.some(r => r.startsWith('Shutdown requested for "' + name + '".')),
      approved: messages.includes('shutdown_approved'),
    };
  });
  return {
    reviews,
    created: results.some(r => r.startsWith('Team "fabric-test" created.')),
    deleted: results.some(r => r.startsWith('Team "fabric-test" deleted.')),
    shutdown: inbox.includes('The team leader has requested that you shut down.'),
    sent: results.some(r => r.startsWith('Message sent to "leader".')),
    updates: results.flatMap(r => {
      const match = /^Task #(\d+) updated \(status: (\w+), owner: ([\w-]+)\)/.exec(r);
      return match ? [{ id: match[1], status: match[2], owner: match[3] }] : [];
    }),
  };
}

export type State = ReturnType<typeof observe>;

// Reject proposals that cannot make progress or violate ownership. No fallback
// call is supplied. Every retry is another inference against the same history.
export function conflict(who: string, state: State, choice: Decision, assigned?: string) {
  const { action } = choice;
  const { reviews, created, deleted, updates, shutdown, sent } = state;
  if (who !== 'leader') {
    const complete = updates.some(u => u.status === 'completed');
    if (action === 'respond' && (!sent || !complete || shutdown))
      return 'Review unfinished. Delivered=' + sent + ', completed=' + complete + ', shutdown pending=' + shutdown;
    if (action === 'task_update') {
      if (!assigned || choice.taskId !== assigned || choice.owner !== who) return 'Own task ID is ' + assigned;
      if (complete || updates.some(u => u.status === choice.status)) return 'Status already recorded.';
      if (choice.status === 'completed' && !sent) return 'No delivered review.';
    }
    if (action === 'send_message') {
      if (shutdown && choice.message !== 'shutdown_approved' && !String(choice.message).startsWith('shutdown_rejected'))
        return 'Invalid shutdown acknowledgement.';
      if (!shutdown && choice.message === 'shutdown_approved') return 'No shutdown request.';
      if (!shutdown && sent) return 'Review already delivered.';
    }
    return;
  }
  if (deleted && action !== 'respond') return 'Team already deleted.';
  if (created && action === 'team_create') return 'Team already exists.';
  if (!created && action !== 'team_create') return 'No owned team.';
  if (action === 'task_create' && reviews.some(r => r.subject === choice.subject && r.id))
    return 'Duplicate subject ' + choice.subject;
  if (action === 'agent') {
    const reviewer = reviews.find(r => r.name === choice.name);
    if (!reviewer?.id || reviewer.launched) return 'Missing task or duplicate reviewer ' + choice.name;
  }
  const reported = reviews.every(r => r.reported);
  const completed = reviews.every(r => r.completed);
  const requested = reviews.every(r => r.requested);
  const approved = reviews.every(r => r.approved);
  if (action === 'request_shutdown') {
    if (!reported || !completed) return 'Missing reports or board confirmation.';
    if (reviews.some(r => r.name === choice.to && r.requested)) return 'Already requested for ' + choice.to;
  }
  if (action === 'team_delete' && !(reported && completed && requested && approved))
    return 'Missing review, completed board or shutdown acknowledgements.';
  if (action === 'respond' && !deleted && (!reviews.every(r => r.launched) || (reported && !requested) || approved))
    return 'Text ends your turn. No pending event will do outstanding work. ' +
      JSON.stringify({ reported, completed, requested, approved });
}
