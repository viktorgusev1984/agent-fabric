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

function sumCosts(cases: RegressionCase[]): number | null {
  let sum = 0;
  for (const c of cases) {
    const value = c.cost;
    if (value === null || value < 0 || !Number.isFinite(value)) return null;
    sum += value;
    if (!Number.isFinite(sum)) return null;
  }
  return sum;
}

export function regression(input: Regression): RegressionResult {
  const failures: string[] = [];
  const evidence: string[] = [];
  const independent: RegressionCase[] = [];
  const seen = new Set<string>();

  for (const c of input.cases) {
    if (c.id === '') {
      failures.push('empty id');
      continue;
    }
    if (seen.has(c.id) && c.id !== input.counterexample) {
      failures.push(`duplicate id "${c.id}"`);
    }
    seen.add(c.id);
    if (!c.training && c.id !== input.counterexample) {
      independent.push(c);
      evidence.push(c.id);
      if (c.before && !c.after) failures.push(`regression on "${c.id}"`);
      if (c.required && !c.after) failures.push(`required case "${c.id}" failed`);
    }
  }

  const cost = sumCosts(independent);

  if (failures.length > 0) {
    return { decision: 'blocked', evidence, failures, cost };
  }

  const trainingFix = input.cases.some(
    (c) => c.id === input.counterexample && c.training && !c.before && c.after,
  );
  const improvement = independent.some((c) => !c.before && c.after);
  const requiredSuccess = independent.some((c) => c.required && c.after);
  const review =
    input.incident !== '' &&
    input.confirmed &&
    trainingFix &&
    improvement &&
    requiredSuccess &&
    cost !== null;

  return { decision: review ? 'review' : 'proposal', evidence, failures: [], cost };
}