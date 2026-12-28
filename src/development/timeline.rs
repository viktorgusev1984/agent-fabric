//! Replay checkpoints share the job's revision, transaction and access policy.
//! Refer to existing messages by prefix length. Never copy prompts, patches or logs.
use super::*;

pub(super) const WINDOW: usize = 512;

// Only numeric usage and the outcome of the call cross the worker boundary.
// An answered model request can still fail acceptance later.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Operation {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) time: Option<String>,
    #[serde(default)]
    pub(super) stage: Option<Stage>,
    #[serde(default)]
    pub(super) rework: bool,
    #[serde(default)]
    pub(super) iteration: Option<usize>,
    #[serde(default)]
    cpu_us: Option<u64>,
    #[serde(flatten)]
    breakdown: overview::TokenBreakdown,
    role: String,
    name: String,
    elapsed_us: u64,
    tokens: Option<u64>,
    cost_micros: Option<u64>,
    pub(super) ok: bool,
}

// The calling thread only. Child processes and provider GPU are not observable.
#[cfg(target_os = "linux")]
fn thread_cpu() -> Option<u64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is writable and clock_gettime retains no pointer.
    (unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0)
        .then(|| ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000)
}
#[cfg(not(target_os = "linux"))]
fn thread_cpu() -> Option<u64> {
    None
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
    let cpu = thread_cpu();
    let started = std::time::Instant::now();
    let result = run();
    let elapsed_us = started.elapsed().as_micros() as u64;
    let cpu_us = thread_cpu()
        .zip(cpu)
        .and_then(|(end, start)| end.checked_sub(start));
    let breakdown = if name == "model" {
        overview::take_breakdown()
    } else {
        Default::default()
    };
    let mut stats = json!({"model_calls":1});
    if name == "model" {
        overview::measure(&mut stats, started, None);
    }
    let op = Operation {
        id: Some(uuid::Uuid::new_v4().simple().to_string()),
        time: Some(now()),
        stage: None,
        rework: false,
        iteration: None,
        cpu_us,
        breakdown,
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
    pub(super) seq: u64,
    pub(super) time: String,
    pub(super) from: Option<Stage>,
    pub(super) stage: Stage,
    state: String,
    pub(super) iteration: usize,
    pub(super) kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rework_to: Vec<String>,
    history_len: usize,
    pr: Option<u64>,
    parts: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<Vec<usize>>,
    completed: Vec<usize>,
    running: Vec<usize>,
    failed: Vec<usize>,
    workers: BTreeMap<String, V>,
    #[serde(default)]
    pub(super) operations: Vec<Operation>,
}

impl Job {
    // At checkpoint time the review has already retained unaffected parts.
    // Never block saving a job if its schedule cannot be reconstructed.
    fn rework_recipients(&self) -> Vec<String> {
        if self.needs_recovery() {
            return vec!["lead".into()];
        }
        match self.adaptation.schedule() {
            Ok(Some(schedule)) => schedule
                .ready()
                .iter()
                .map(|n| n.assignee.clone())
                .collect(),
            Ok(None) => vec![self.adaptation.role(0)],
            Err(_) => vec![],
        }
    }

    pub(super) fn checkpoint(&self) -> Option<Frame> {
        let last = self.timeline.back();
        let a = &self.adaptation;
        let new_logs = &self.history[last.map_or(0, |e| e.history_len).min(self.history.len())..];
        let from = last.map(|e| e.stage);
        let kind = if last.is_none() {
            if self.rev == 0 { "start" } else { "snapshot" }
        } else if new_logs.iter().any(|e| e["kind"] == "rework") {
            "rework"
        } else if new_logs.iter().any(|e| e["kind"] == "retry") {
            "retry"
        } else if new_logs.iter().any(|e| e["kind"] == "handoff") {
            "handoff"
        } else if new_logs.iter().any(|e| e["kind"] == "experience") {
            "experience"
        } else if last.is_some_and(|e| e.state != self.state) {
            "state"
        } else if from != Some(self.stage) {
            "stage"
        } else if last.is_some_and(|e| {
            e.workers != self.workers
                || e.parts != a.parts.len()
                || e.depends_on != a.depends_on
                || e.running != a.running
                || e.failed != a.failed
                || e.completed != a.completed
        }) {
            "workers"
        } else if self.pending_operations.iter().any(|op| op.name != "github")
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
            rework_to: if kind == "rework"
                && matches!(from, Some(Stage::Check | Stage::Test | Stage::Critic))
                && self.stage == Stage::Develop
                && self.state == "running"
            {
                self.rework_recipients()
            } else {
                vec![]
            },
            history_len: self.history.len(),
            pr: self.pr,
            parts: a.parts.len(),
            depends_on: a.depends_on.clone(),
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
    fn rework_uses_the_first_wave_after_retention_or_the_lead() -> Result<()> {
        let mut j: Job = serde_json::from_value(json!({
            "id":"a","team":"t","state":"running","stage":"test","tree":"","base":"",
            "head":"","merged":"","feedback":"","tests":"","rev":8,"iteration":2,"retries":0,
            "after":0,"messages":[],"requirements":[],"files":[],"history":[],"pr":null
        }))?;
        j.timeline.push_back(j.checkpoint().unwrap());
        j.adaptation.parts = vec![vec!["a".into()], vec!["b".into()], vec!["c".into()]];
        j.adaptation.depends_on = vec![vec![], vec![], vec![2]];
        j.rework("tester", "fix");
        let targets = |j: &Job| j.checkpoint().unwrap().rework_to;
        assert_eq!(targets(&j), ["developer#1", "developer#2"]);
        j.adaptation.setbacks = 3;
        assert_eq!(targets(&j), ["lead"]);
        j.adaptation.completed = vec![0];
        j.adaptation.current = 1;
        assert_eq!(targets(&j), ["developer#2"]);
        j.state = "paused".into();
        assert!(targets(&j).is_empty());
        Ok(())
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
        assert_eq!(j.timeline[1].rework_to, ["developer"]);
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
