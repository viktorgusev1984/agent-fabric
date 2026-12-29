export type Trial = {
  id: string;
  training: boolean;
  inScope: boolean;
  expected: string;
  baseline: string;
  candidate: string;
  usedCandidate: boolean;
};

export type Verdict = {
  allowed: boolean;
  failures: string[];
  inside: number;
  outside: number;
};

// Оценка специализации только по независимым примерам. Обучающие id
// исключаются из оценки, счётчиков и failures независимо от порядка строк.
// Каждый уникальный независимый id учитывается один раз; идентичные повторы
// не меняют результат, противоречивые дубли запрещают допуск.
export function assess(rows: readonly Trial[]): Verdict {
  const trained = new Set<string>();
  for (const row of rows) if (row.training && row.id !== '') trained.add(row.id);
  const seen = new Map<string, Trial>();
  const contradictory = new Set<string>();
  for (const row of rows) {
    if (row.training || row.id === '' || trained.has(row.id)) continue;
    const first = seen.get(row.id);
    if (!first) {
      seen.set(row.id, row);
      continue;
    }
    // Результат кандидата значим только при обязательном вызове (внутри
    // области с usedCandidate). Вне области результат невызванного кандидата
    // не влияет на оценку, поэтому дубли, различающиеся только им, не
    // противоречивы.
    const candidateMatters =
      first.inScope && first.usedCandidate && row.inScope && row.usedCandidate;
    if (
      first.inScope !== row.inScope ||
      first.expected !== row.expected ||
      first.baseline !== row.baseline ||
      first.usedCandidate !== row.usedCandidate ||
      (candidateMatters && first.candidate !== row.candidate)
    ) {
      contradictory.add(row.id);
    }
  }
  const failures: string[] = [];
  let inside = 0;
  let outside = 0;
  for (const row of seen.values()) {
    if (row.inScope) inside++;
    else outside++;
    const badBaseline = row.baseline !== row.expected;
    const badRouting = row.inScope
      ? !row.usedCandidate || row.candidate !== row.expected
      : row.usedCandidate;
    if (badBaseline || badRouting) failures.push(row.id);
  }
  for (const id of contradictory) if (!failures.includes(id)) failures.push(id);
  return {
    allowed: inside > 0 && outside > 0 && failures.length === 0,
    failures,
    inside,
    outside,
  };
}