PRAGMA journal_mode=WAL;
CREATE TABLE IF NOT EXISTS releases(
  version INTEGER PRIMARY KEY, signature TEXT UNIQUE, manifest BLOB, created TEXT, reason TEXT
);
CREATE TABLE IF NOT EXISTS current(id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER);
CREATE TABLE IF NOT EXISTS runs(
  id TEXT PRIMARY KEY, status TEXT, doc BLOB, raw BLOB, output BLOB,
  checkpoint BLOB, event_key TEXT UNIQUE, request_hash TEXT
);
CREATE INDEX IF NOT EXISTS run_status ON runs(status);

CREATE TABLE IF NOT EXISTS agent_plans (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, doc BLOB NOT NULL, created TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_heads (
  name TEXT PRIMARY KEY, revision INTEGER NOT NULL, plan_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS agent_runs (
  id INTEGER PRIMARY KEY, plan_id TEXT NOT NULL, trial INTEGER NOT NULL,
  input_hash TEXT NOT NULL, result_hash TEXT NOT NULL, created TEXT NOT NULL,
  elapsed_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_run_plan ON agent_runs(plan_id, trial, id);
