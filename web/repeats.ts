export type Example = { id: string; project: string; client: string; task: string; at: number };
export type Filter = {
  enabled: boolean;
  project: string | readonly string[];
  client: string | readonly string[];
  from: number;
  until: number;
  exclude: string[];
  reject: string[];
};
export function repeats(load: () => readonly Example[], filter: Filter): { task: string; ids: string[] }[] {
  const scope = (v:string|readonly string[]) => new Set((typeof v==='string'?[v]:v).filter(s=>s.trim()));
  const projects=scope(filter.project),clients=scope(filter.client);
  if (
    !filter.enabled ||
    !projects.size ||
    !clients.size ||
    !Number.isFinite(filter.from) ||
    !Number.isFinite(filter.until) ||
    filter.from >= filter.until
  )
    return [];
  const excluded = new Set(filter.exclude);
  const rejected = new Set(filter.reject);
  const groups = new Map<string, string[]>();
  const order: string[] = [];
  for (const e of load()) {
    if (!projects.has(e.project) || !clients.has(e.client)) continue;
    if (!(e.at >= filter.from && e.at < filter.until)) continue;
    if (e.id === '' || e.task === '' || excluded.has(e.id) || rejected.has(e.task)) continue;
    let ids = groups.get(e.task);
    if (!ids) {
      ids = [];
      groups.set(e.task, ids);
      order.push(e.task);
    }
    if (!ids.includes(e.id)) ids.push(e.id);
  }
  return order.filter((task) => (groups.get(task)?.length ?? 0) >= 2).map((task) => ({ task, ids: groups.get(task)! }));
}
