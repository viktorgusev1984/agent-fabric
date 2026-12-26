export interface Metrics {
  merged_count: number;
  missing_duration_count: number;
  avg_hours: number | null;
}
export interface Run {
  id: string;
  status: string;
  step: string;
  version: number;
  source: 'gitlab' | 's3';
  mode: 'auto' | 'ask';
  parent: string | null;
  header: string;
  created_at: string;
  updated_at: string;
  deadline: string | null;
  error: string | null;
  summary: string | null;
  period: string;
  size: number | null;
  metrics: Metrics | null;
  input_hash: string;
  output_hash: string | null;
  decision: { action: string; published?: number; at: string } | null;
  events: { at: string; step: string; message: string }[];
  deliveries: { target: 'workspace' | 'archive'; status: string; at: string; error: string | null }[];
}
export interface Owner {
  header: string;
  exclude_bots: boolean;
}
export interface Evidence {
  sample: string;
  first: number;
  last: number;
  skipped: number[];
  evidence: Record<string, number>;
  verified_reports: number;
}
export interface Release extends Owner {
  version: number;
  reason: string;
  created_at: string;
  description: string;
  graph: Record<string, string[]>;
  learning?: Evidence;
  checks: { control: Metrics; sources_equal: boolean; empty: boolean };
}
export interface State {
  active: number;
  releases: Release[];
  runs: Run[];
}
export interface Review {
  base: number;
  source: Evidence;
  before: Owner;
  task: { owner: Owner; expected: Metrics };
  baseline: Metrics;
  changed: boolean;
  approval: string;
}
export interface Provider {
  teams?: boolean;
  client?: string;
  kind?: string;
  model: string;
  base: string;
}
export interface AgentSummary {
  id: string;
  title: string;
  name: string;
  revision: number;
  active: boolean;
}
export interface Agent extends Omit<AgentSummary, 'title'> {
  history: { revision: number; id: string; created: string | null; rollback: boolean; suite: string | null }[];
  trials: { id: number; status: 'pending' | 'failed' | 'succeeded'; run: number | null; started: string }[];
  autonomous?: {rounds:number;seconds:number} & (
    {native?:false} | {native:true;prepared?:boolean;skills:string[];roles:string[];team:boolean;mcp:string[];mcp_sources?:Record<string,'account'|'project'>;max_tool_calls:number}
  );
  tools?: Record<string,{params:Record<string,string>; description:string}>;
  grounding?: { reviewer: Provider; targets: Record<string,number> };
  attempts?: number;
  base: number;
  runtime: Provider | null;
  generator: Provider | 'harness';
  source: unknown;
  plan: {
    example: object;
    name: string;
    purpose: string;
    steps: {
      field?: string;
      compare?: string;
      value?: unknown;
      template?: string;
      tool?: string;
      instruction?: string;
      op: string;
      sources: string[];
      id: string;
      evidence: number[];
    }[];
  };
}
export interface DraftSource {
  client?: string;
  name: string;
  session: string;
  turns: string | null;
  replies: boolean;
  fingerprint: string;
}
export interface Preview {
  autonomous?: Agent['autonomous'];
  tools?: Agent['tools'];
  excluded?: { filtered: number; outside_range: number };
  generation: { max_attempts: number; profile: string } | null;
  fingerprint: string;
  provider: Provider | null;
  messages: { content: string }[];
  source: { turns: number[]; skipped: number[] };
}
export interface Assessment {
  verdict: 'supported' | 'unsupported' | 'uncertain' | 'unavailable' | 'invalid';
  omitted?: number;
  findings: {quote: string; reason: string}[];
}
export interface Trial {
  actions?: {action:string;tool?:string}[];
  semantic?: Assessment;
  run: number;
  revision?: number;
  elapsed_ms: number;
  result: unknown;
}
export interface CheckReport {
  id: string;
  suite: string;
  current: boolean;
  passed: boolean;
  failures: number;
  review: boolean;
  approval?: string;
  repair_error?: string;
  cases: { actions?:Trial['actions']; passed: boolean; expected: unknown; actual: unknown; differences: unknown[]; semantic?: Assessment }[];
  previous: Omit<CheckReport, 'previous'>[];
}
