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

-- Runs record successful executions in completion order. Trials must be
-- ordered by admission, including attempts interrupted before a result.
CREATE TABLE IF NOT EXISTS agent_trials (
  id INTEGER PRIMARY KEY, plan_id TEXT NOT NULL, started TEXT NOT NULL,
  status TEXT NOT NULL CHECK(status IN ('pending', 'failed', 'succeeded')),
  run_id INTEGER UNIQUE,
  CHECK((status = 'succeeded') = (run_id IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS agent_trial_plan ON agent_trials(plan_id, id);

-- Goal history stores decisions and digests, never source snapshots or prompts.
CREATE TABLE IF NOT EXISTS goal_runs (
  id TEXT PRIMARY KEY, status TEXT NOT NULL, doc BLOB NOT NULL
);

-- Event identity outlives the temporary, private data needed by the executor.
CREATE TABLE IF NOT EXISTS goal_events (
  event_hash TEXT PRIMARY KEY, run_id TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS goal_work (
  run_id TEXT NOT NULL, kind TEXT NOT NULL, payload BLOB NOT NULL,
  PRIMARY KEY(run_id, kind)
);
CREATE INDEX IF NOT EXISTS goal_status ON goal_runs(status);

-- Control requests are separate from the executor's in-memory run document.
CREATE TABLE IF NOT EXISTS goal_stops (
  run_id TEXT PRIMARY KEY, requested TEXT NOT NULL, actor TEXT NOT NULL
);
-- Append-only history. The largest revision for a context governs new runs.
CREATE TABLE IF NOT EXISTS goal_rules (
  context TEXT NOT NULL, revision INTEGER NOT NULL, doc BLOB NOT NULL,
  PRIMARY KEY(context, revision)
);

-- Trigger templates are private. History only contains references and outcomes.
CREATE TABLE IF NOT EXISTS goal_triggers (
  id TEXT PRIMARY KEY, stream TEXT, next_at INTEGER, doc BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS trigger_due ON goal_triggers(next_at);
CREATE INDEX IF NOT EXISTS trigger_stream ON goal_triggers(stream);
CREATE TABLE IF NOT EXISTS trigger_events (
  trigger_id TEXT NOT NULL, event TEXT NOT NULL, doc BLOB NOT NULL,
  UNIQUE(trigger_id,event)
);
CREATE TABLE IF NOT EXISTS artifact_versions (
  stream TEXT NOT NULL, version TEXT NOT NULL, fingerprint TEXT NOT NULL, receipt BLOB NOT NULL,
  PRIMARY KEY(stream,version)
);

-- Local identity and append-only package transfer audit. No cross-home queries.
CREATE TABLE IF NOT EXISTS factory_identity(
  slot INTEGER PRIMARY KEY CHECK(slot=1), factory TEXT NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS package_transfers(
  direction TEXT NOT NULL, peer TEXT NOT NULL, plan_id TEXT NOT NULL,
  package_hash TEXT NOT NULL, created TEXT NOT NULL,
  PRIMARY KEY(direction,peer,plan_id,package_hash)
);

CREATE TABLE IF NOT EXISTS experiments (
  id TEXT PRIMARY KEY, candidate TEXT NOT NULL, manifest BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS candidate_history ON experiments(candidate);

-- Measurements do not participate in release proofs. Failed checks have
-- an attempt but no successful run. Legacy rows have unknown measurements.
CREATE TABLE IF NOT EXISTS agent_usage (
  attempt INTEGER UNIQUE REFERENCES agent_trials(id),
  run_id INTEGER UNIQUE REFERENCES agent_runs(id),
  doc TEXT NOT NULL,
  CHECK(attempt IS NOT NULL OR run_id IS NOT NULL)
);

CREATE TABLE IF NOT EXISTS dev_teams(id TEXT PRIMARY KEY,doc BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS dev_jobs(
  id TEXT PRIMARY KEY,team TEXT NOT NULL REFERENCES dev_teams(id),
  rev INTEGER NOT NULL,state TEXT NOT NULL,doc BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS dev_active ON dev_jobs(team) WHERE state NOT IN ('merged','stopped');
CREATE TABLE IF NOT EXISTS dev_project_memory(
  id INTEGER PRIMARY KEY, scope TEXT NOT NULL, job TEXT NOT NULL REFERENCES dev_jobs(id) ON DELETE CASCADE,
  source TEXT NOT NULL, digest TEXT NOT NULL, doc BLOB NOT NULL, UNIQUE(job,source,digest)
);
CREATE INDEX IF NOT EXISTS dev_memory_scope ON dev_project_memory(scope,id);
CREATE TABLE IF NOT EXISTS dev_improvements(
  id TEXT PRIMARY KEY,team TEXT NOT NULL REFERENCES dev_teams(id),
  source TEXT NOT NULL UNIQUE REFERENCES dev_jobs(id), created INTEGER NOT NULL,
  rev INTEGER NOT NULL,state TEXT NOT NULL,doc BLOB NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS dev_improving ON dev_improvements(team) WHERE state IN ('running','paused');

-- One physical attempt survives owner cancellation and Replay eviction.
-- seq is assigned by the job transaction only once the result is visible.
CREATE TABLE IF NOT EXISTS dev_usage(
  id TEXT PRIMARY KEY, job TEXT NOT NULL, seq INTEGER, doc BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS dev_usage_job ON dev_usage(job,seq);

-- Until the provider returns a price, parallel calls share the same job budget.
CREATE TABLE IF NOT EXISTS dev_reservations(
  id TEXT PRIMARY KEY, job TEXT NOT NULL, micros INTEGER NOT NULL CHECK(micros>0)
);
CREATE INDEX IF NOT EXISTS dev_reservations_job ON dev_reservations(job);

CREATE TABLE IF NOT EXISTS dev_observations(
  event TEXT PRIMARY KEY NOT NULL, job TEXT NOT NULL REFERENCES dev_jobs(id) ON DELETE CASCADE,
  digest TEXT NOT NULL, followup TEXT REFERENCES dev_jobs(id) ON DELETE SET NULL, doc BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS dev_observations_job ON dev_observations(job);
CREATE INDEX IF NOT EXISTS dev_observations_followup ON dev_observations(followup);

CREATE TABLE IF NOT EXISTS dev_tune(
  job TEXT PRIMARY KEY NOT NULL REFERENCES dev_jobs(id) ON DELETE CASCADE,
  rev INTEGER NOT NULL, checked INTEGER NOT NULL, doc BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS dev_specs(
  id TEXT NOT NULL, rev INTEGER NOT NULL, doc BLOB NOT NULL,
  PRIMARY KEY(id,rev)
);

-- Shared by Studio and all MCP processes using this profile, including
-- clients started before the Studio upgrade.
CREATE TABLE IF NOT EXISTS dev_emergency(
  id INTEGER PRIMARY KEY CHECK(id=1), blocked INTEGER NOT NULL,
  rev INTEGER NOT NULL, paused INTEGER NOT NULL, changed TEXT NOT NULL
);
INSERT OR IGNORE INTO dev_emergency VALUES(1,0,0,0,'');
CREATE TRIGGER IF NOT EXISTS dev_block_start BEFORE INSERT ON dev_jobs
WHEN NEW.state='running' AND (SELECT blocked FROM dev_emergency WHERE id=1)
BEGIN SELECT RAISE(ABORT,'Фабрика остановлена владельцем'); END;
CREATE TRIGGER IF NOT EXISTS dev_block_resume BEFORE UPDATE OF state ON dev_jobs
WHEN NEW.state='running' AND (SELECT blocked FROM dev_emergency WHERE id=1)
BEGIN SELECT RAISE(ABORT,'Фабрика остановлена владельцем'); END;
CREATE TRIGGER IF NOT EXISTS dev_block_improvement BEFORE INSERT ON dev_improvements
WHEN NEW.state='running' AND (SELECT blocked FROM dev_emergency WHERE id=1)
BEGIN SELECT RAISE(ABORT,'Фабрика остановлена владельцем'); END;
CREATE TRIGGER IF NOT EXISTS dev_block_improvement_resume BEFORE UPDATE OF state ON dev_improvements
WHEN NEW.state='running' AND (SELECT blocked FROM dev_emergency WHERE id=1)
BEGIN SELECT RAISE(ABORT,'Фабрика остановлена владельцем'); END;

-- Admission tickets are ordered independently of the original job creation date.
CREATE TABLE IF NOT EXISTS dev_capacity(
  id INTEGER PRIMARY KEY CHECK(id=1), slots INTEGER NOT NULL CHECK(slots BETWEEN 1 AND 4),
  rev INTEGER NOT NULL
);
INSERT OR IGNORE INTO dev_capacity VALUES(1,4,0);
CREATE INDEX IF NOT EXISTS dev_job_state ON dev_jobs(state);
CREATE TABLE IF NOT EXISTS dev_queue(
  seq INTEGER PRIMARY KEY AUTOINCREMENT, job TEXT NOT NULL UNIQUE REFERENCES dev_jobs(id) ON DELETE CASCADE
);
CREATE TRIGGER IF NOT EXISTS dev_queue_new AFTER INSERT ON dev_jobs WHEN NEW.state='queued'
BEGIN INSERT INTO dev_queue(job) VALUES(NEW.id); END;
CREATE TRIGGER IF NOT EXISTS dev_queue_resume AFTER UPDATE ON dev_jobs
WHEN NEW.state='queued' AND OLD.state<>'queued'
BEGIN INSERT INTO dev_queue(job) VALUES(NEW.id); END;
CREATE TRIGGER IF NOT EXISTS dev_queue_exit AFTER UPDATE ON dev_jobs
WHEN OLD.state='queued' AND NEW.state<>'queued'
BEGIN DELETE FROM dev_queue WHERE job=NEW.id; END;

CREATE TABLE IF NOT EXISTS dev_origins(
  adapter TEXT NOT NULL, external TEXT NOT NULL, job TEXT UNIQUE NOT NULL REFERENCES dev_jobs(id) ON DELETE CASCADE,
  state TEXT NOT NULL, stage TEXT NOT NULL, pr INTEGER, started INTEGER NOT NULL,
  PRIMARY KEY(adapter,external)
);
CREATE TABLE IF NOT EXISTS dev_events(
  id INTEGER PRIMARY KEY AUTOINCREMENT, job TEXT NOT NULL REFERENCES dev_origins(job) ON DELETE CASCADE,
  rev INTEGER NOT NULL, kind TEXT NOT NULL, created TEXT NOT NULL, pr INTEGER,
  delivered INTEGER NOT NULL DEFAULT 0, attempts INTEGER NOT NULL DEFAULT 0,
  retry_at INTEGER NOT NULL DEFAULT 0, error TEXT,
  UNIQUE(job,rev,kind)
);
CREATE INDEX IF NOT EXISTS dev_outbox ON dev_events(job,id) WHERE delivered=0;
-- Only Studio runs the adapter. Configuration, cursors and retry budgets survive restarts.
CREATE TABLE IF NOT EXISTS dev_adapter(
  id INTEGER PRIMARY KEY CHECK(id=1), rev INTEGER NOT NULL DEFAULT 0,
  enabled INTEGER NOT NULL DEFAULT 0, config TEXT NOT NULL DEFAULT '{}',
  phase TEXT, checked TEXT, due INTEGER NOT NULL DEFAULT 0, error TEXT,
  failures INTEGER NOT NULL DEFAULT 0
);
INSERT OR IGNORE INTO dev_adapter(id) VALUES(1);
CREATE TABLE IF NOT EXISTS dev_routed(
  job TEXT PRIMARY KEY NOT NULL REFERENCES dev_origins(job) ON DELETE CASCADE,
  binding TEXT NOT NULL, status TEXT, verified TEXT
);
