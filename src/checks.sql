-- Version 1. No inferred approvals or fabricated history for old databases.
CREATE TABLE agent_checks (
  attempt INTEGER PRIMARY KEY, base INTEGER NOT NULL,
  suite_hash TEXT NOT NULL, report_hash TEXT NOT NULL,
  case_count INTEGER NOT NULL, failures INTEGER NOT NULL,
  review INTEGER NOT NULL
);
CREATE TABLE agent_activations (
  name TEXT NOT NULL, revision INTEGER NOT NULL, plan_id TEXT NOT NULL,
  attempt INTEGER, created TEXT, rollback INTEGER NOT NULL,
  PRIMARY KEY(name,revision)
);
-- Only the current revision is known when upgrading. It still needs a fresh
-- successful check on the new release's suite before it can be restored.
INSERT INTO agent_activations(name, revision, plan_id, rollback)
  SELECT name, revision, plan_id, 0 FROM agent_heads;
PRAGMA user_version=1;
