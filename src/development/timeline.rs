//! Replay checkpoints share the job's revision, transaction and access policy.
//! Refer to existing messages by prefix length. Never copy prompts, patches or logs.
use super::*;

pub(super) const WINDOW: usize = 512;

// Only numeric usage and the outcome of the call cross the worker boundary.
// An answered model request can still fail acceptance later.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Operation {
    role: String,
    name: String,
    elapsed_us: u64,
    tokens: Option<u64>,
    cost_micros: Option<u64>,
    pub(super) ok: bool,
}

pub(super) fn measure<T>(
    role: &str,
    name: &str,
    run: impl FnOnce() -> Result<T>,
) -> (Result<T>, Operation) {
    // Provider counters are thread-local. Read them on the calling thread.
    if name == "model" {
        overview::usage();
    }
    let started = std::time::Instant::now();
    let result = run();
    let elapsed_us = started.elapsed().as_micros() as u64;
    let mut stats = json!({"model_calls":1});
    if name == "model" {
        overview::measure(&mut stats, started, None);
    }
    let op = Operation {
        role: role.to_owned(),
        name: name.to_owned(),
        elapsed_us,
        tokens: stats["usage"]["tokens"].as_u64(),
        cost_micros: stats["usage"]["cost_micros"].as_u64(),
        ok: result.is_ok(),
    };
    (result, op)
}

#[derive(Serialize, Deserialize)]
pub(super) struct Frame {
    seq: u64,
    time: String,
    from: Option<Stage>,
    stage: Stage,
    state: String,
    iteration: usize,
    kind: String,
    history_len: usize,
    pr: Option<u64>,
    parts: usize,
    completed: Vec<usize>,
    running: Vec<usize>,
    failed: Vec<usize>,
    workers: BTreeMap<String, V>,
    #[serde(default)]
    operations: Vec<Operation>,
}

impl Job {
    pub(super) fn checkpoint(&self) -> Option<Frame> {
        let last = self.timeline.back();
        let a = &self.adaptation;
        let new_logs = &self.history[last.map_or(0, |e| e.history_len).min(self.history.len())..];
        let from = last.map(|e| e.stage);
        let kind = if last.is_none() {
            if self.rev == 0 { "start" } else { "snapshot" }
        } else if new_logs.iter().any(|e| e["kind"] == "rework") {
            "rework"
        } else if new_logs.iter().any(|e| e["kind"] == "experience") {
            "experience"
        } else if last.is_some_and(|e| e.state != self.state) {
            "state"
        } else if from != Some(self.stage) {
            "stage"
        } else if last.is_some_and(|e| {
            e.workers != self.workers
                || e.parts != a.parts.len()
                || e.running != a.running
                || e.failed != a.failed
                || e.completed != a.completed
        }) {
            "workers"
        } else if !self.pending_operations.is_empty()
            || !new_logs.is_empty()
            || last.is_some_and(|e| e.iteration != self.iteration || e.pr != self.pr)
        {
            "activity"
        } else {
            // A poll of an unchanged PR is not another step.
            return None;
        };
        Some(Frame {
            seq: self.rev + 1,
            time: now(),
            from,
            stage: self.stage,
            state: self.state.clone(),
            iteration: self.iteration,
            kind: kind.into(),
            history_len: self.history.len(),
            pr: self.pr,
            parts: a.parts.len(),
            completed: a.completed.clone(),
            running: a.running.clone(),
            failed: a.failed.clone(),
            workers: self.workers.clone(),
            operations: self.pending_operations.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operation_usage_is_local_and_missing_cost_is_unknown() {
        let (_, op) = measure("tester", "model", || {
            overview::reported(Some(23), Some(7));
            Ok("private output")
        });
        assert_eq!((op.tokens, op.cost_micros), (Some(23), Some(7)));
        assert!(!serde_json::to_string(&op).unwrap().contains("private"));
        let (_, next) = measure("critic", "model", || Ok(()));
        assert_eq!((next.tokens, next.cost_micros), (None, None));
    }

    #[test]
    fn legacy_snapshot_unchanged_poll_conflict_and_window() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE dev_jobs(id TEXT PRIMARY KEY,team TEXT,rev INTEGER,state TEXT,doc BLOB);",
        )?;
        let mut j: Job = serde_json::from_value(json!({
            "id":"a","team":"t","state":"running","stage":"check","tree":"","base":"",
            "head":"","merged":"","feedback":"","tests":"","rev":8,"iteration":2,"retries":0,
            "after":0,"messages":["private"],"requirements":[],"files":[],"history":[],"pr":null
        }))?;
        assert!(j.timeline.is_empty());
        assert!(j.save(&db).is_err());
        assert!(j.timeline.is_empty());
        assert_eq!(j.rev, 8);
        db.execute("INSERT INTO dev_jobs(id,rev) VALUES('a',8)", [])?;
        j.save(&db)?;
        j.save(&db)?;
        assert_eq!(j.timeline.len(), 1);
        assert_eq!(j.timeline[0].kind, "snapshot");
        assert_eq!(j.timeline[0].seq, 9);
        j.rework("tester", "private feedback");
        j.save(&db)?;
        assert_eq!(j.timeline[1].kind, "rework");
        assert_eq!(j.timeline[1].from, Some(Stage::Check));
        assert!(!serde_json::to_string(&j.timeline)?.contains("private"));
        while j.timeline.len() < WINDOW {
            j.iteration += 1;
            j.rev += 1;
            j.timeline.push_back(j.checkpoint().unwrap());
        }
        let first = j.timeline[0].seq;
        j.iteration += 1;
        assert!(j.save(&db).is_err());
        assert_eq!(j.timeline[0].seq, first);
        db.execute("UPDATE dev_jobs SET rev=?", [j.rev])?;
        j.save(&db)?;
        assert_eq!(j.timeline.len(), WINDOW);
        assert!(j.timeline[0].seq > first);
        Ok(())
    }
}
