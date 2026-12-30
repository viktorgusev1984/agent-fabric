export type RegressionCase = {
  id: string;
  training: boolean;
  required: boolean;
  before: boolean;
  after: boolean;
  cost: number | null;
};

export type Regression = {
  incident: string;
  confirmed: boolean;
  counterexample: string;
  cases: RegressionCase[];
};

export type RegressionResult = {
  decision: 'proposal' | 'blocked' | 'review';
  evidence: string[];
  failures: string[];
  cost: number | null;
};

// Group before filtering. A repeated training example must never become
// independent evidence by changing its position or its training flag.
export function regression(input: Regression): RegressionResult {
  const cases = new Map<string, RegressionCase>();
  const trained = new Set<string>();
  const conflicts = new Set<string>();
  const unknown = new Set<string>();
  for (const row of input.cases) {
    const id = row.id.trim();
    const seen = cases.get(id);
    if (!id) conflicts.add(id);
    if (row.training) trained.add(id);
    if (row.cost === null || !Number.isFinite(row.cost) || row.cost < 0) unknown.add(id);
    if (!seen) {
      cases.set(id, row);
      continue;
    }
    const differentCost = seen.cost !== row.cost && !(Number.isNaN(seen.cost) && Number.isNaN(row.cost));
    if (differentCost) unknown.add(id);
    if (differentCost || seen.training !== row.training || seen.required !== row.required ||
        seen.before !== row.before || seen.after !== row.after) conflicts.add(id);
  }

  const example = input.counterexample.trim();
  const fix = cases.get(example);
  const evidence: string[] = [];
  let improvement = false;
  let mandatory = false;
  let cost: number | null = 0;
  for (const [id, row] of cases) {
    if (!id || id === example || trained.has(id)) continue;
    evidence.push(id);
    if ((row.before || row.required) && !row.after) conflicts.add(id);
    improvement ||= !row.before && row.after;
    mandatory ||= row.required && row.after;
    cost = cost === null || unknown.has(id) || row.cost === null ? null : cost + row.cost;
  }
  if (!Number.isFinite(cost)) cost = null;
  const failures = [...cases.keys()].filter(id => conflicts.has(id));
  const ready = input.confirmed && input.incident.trim() !== '' &&
    fix?.training && !fix.before && fix.after && improvement && mandatory && cost !== null;
  const decision = failures.length ? 'blocked' : ready ? 'review' : 'proposal';
  return {decision, evidence, failures, cost};
}
