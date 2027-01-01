//! Small, revision-scoped projections shared by the queue and Studio.
//! Measurements and live signals change between checkpoints and are never cached.
use super::*;
use std::sync::{Arc, Mutex};

pub(super) const WORKERS: usize = 4;
const CI_LIMIT: usize = 2;
const REVIEW_LIMIT: usize = 2;

#[derive(Default, Clone)]
pub(crate) struct Index(Arc<Mutex<HashMap<String, Entry>>>);

#[derive(Clone)]
pub(super) struct Entry {
    pub id: String,
    pub team: String,
    pub rev: u64,
    admitted_rev: u64,
    pub stage: Stage,
    pub after: i64,
    pub state: String,
    title: String,
    origin: Option<V>,
    project: Option<String>,
    destination: String,
    files: Vec<String>,
    stage_since: i64,
    manual_until: Option<i64>,
    paused_since: Option<String>,
    pr: Option<u64>,
    budget: budget::Guard,
}

impl Entry {
    fn new(db: &Connection, j: Job) -> Result<Self> {
        let destination = if let Some(p) = &j.resources {
            projects::project_key(&p.repository, &p.base)
        } else {
            let t = team(db, &j.team)?;
            projects::project_key(&t.repository, &t.base)
        };
        let stage_since = j
            .timeline
            .iter()
            .rev()
            .take_while(|frame| frame.stage == j.stage)
            .last()
            .and_then(|frame| DateTime::parse_from_rfc3339(&frame.time).ok())
            .map_or(0, |time| time.timestamp_millis());
        // Give the owner time to merge a manual PR and reconcile it. A paused
        // job must not monopolize the branch indefinitely.
        let manual_until = if j.stage == Stage::Merge
            && j.state == "paused"
            && j.retries == 0
            && j.pr.is_some()
            && j.resources
                .as_ref()
                .is_some_and(|p| p.merge_policy().timeout().is_none())
        {
            j.timeline
                .back()
                .and_then(|frame| DateTime::parse_from_rfc3339(&frame.time).ok())
                .map(|time| time.timestamp() + 90)
        } else {
            None
        };
        let paused_since = if j.state == "paused" {
            j.timeline.back().and_then(|frame| {
                use chrono::{Datelike, Timelike};
                let time = &frame.time;
                // Match Studio's mandatory timezone and T separator. Chrono
                // also accepts spaces and a leap second in any minute.
                if !matches!(time.as_bytes().get(10), Some(b'T' | b't')) {
                    return None;
                }
                let utc = DateTime::parse_from_rfc3339(time).ok()?.with_timezone(&Utc);
                if utc.nanosecond() >= 1_000_000_000
                    && (utc.hour() != 23 || utc.minute() != 59
                        || utc.date_naive().succ_opt()?.day() != 1)
                {
                    return None;
                }
                Some(time.clone())
            })
        } else {
            None
        };
        Ok(Self {
            budget: budget::Guard::for_job(&j)?,
            id: j.id,
            team: j.team,
            rev: j.rev,
            admitted_rev: j.admitted_rev.max(1),
            stage: j.stage,
            state: j.state,
            after: j.after,
            destination,
            files: j.files,
            stage_since,
            manual_until,
            paused_since,
            pr: j.pr,
            project: j.project,
            origin: j.origin.as_ref().map(intake::Origin::public),
            title: j
                .messages
                .first()
                .context("Нет задания")?
                .chars()
                .take(100)
                .collect(),
        })
    }

    pub fn running(&self) -> bool {
        self.state == "running"
    }

    fn fresh(&self) -> bool {
        self.stage == Stage::Plan && self.rev == self.admitted_rev
    }

    fn admission<'a>(&self, queue: &'a [Self]) -> Option<(&'a Self, &'static str)> {
        let active = queue.iter().filter(|e| e.running() && !e.fresh());
        let mut ci = active
            .clone()
            .filter(|e| matches!(e.stage, Stage::Check | Stage::Merge));
        if let Some(owner) = ci.nth(CI_LIMIT - 1) {
            return Some((owner, "ci"));
        }
        let mut review = active
            .clone()
            .filter(|e| matches!(e.stage, Stage::Test | Stage::Critic | Stage::Publish));
        if let Some(owner) = review.nth(REVIEW_LIMIT - 1) {
            return Some((owner, "review"));
        }
        // Reserve slots for earlier submissions even before a worker checkpoints
        // their first plan. Resumes and retries never compete for admission.
        let earlier = queue
            .iter()
            .take_while(|e| e.id != self.id)
            .filter(|e| e.running() && e.fresh());
        active
            .chain(earlier)
            .nth(WORKERS - 1)
            .map(|e| (e, "capacity"))
    }

    fn conflict<'a>(&self, queue: &'a [Self], now: i64) -> Option<(&'a Self, &str)> {
        let delivery = queue.iter().filter(|e| {
            (e.running() && (Stage::Check..=Stage::Merge).contains(&e.stage))
                || e.manual_until.is_some_and(|until| now < until)
        });
        let earlier = queue
            .iter()
            .take_while(|e| e.id != self.id)
            .filter(|e| e.running() && e.stage == Stage::Develop);
        for owner in delivery
            .chain(earlier)
            .filter(|e| e.destination == self.destination)
        {
            for path in &self.files {
                let key = task_graph::path_key(path);
                if owner.files.iter().any(|other| {
                    let other = task_graph::path_key(other);
                    key.starts_with(&other) || other.starts_with(&key)
                }) {
                    return Some((owner, path));
                }
            }
        }
        None
    }

    // Queue snapshots alone cannot exclude a worker that is already writing,
    // a resumed earlier job or a background improvement in another process.
    pub fn claim_writes(&self, f: &Factory) -> Result<Option<Vec<Claim>>> {
        let mut locks = Vec::new();
        if self.stage == Stage::Develop && !self.budget.expired() {
            let mut paths = BTreeMap::new();
            for path in &self.files {
                let key = task_graph::path_key(path);
                for ancestor in key
                    .ancestors()
                    .skip(1)
                    .filter(|p| !p.as_os_str().is_empty())
                {
                    paths.entry(ancestor.to_owned()).or_insert(true);
                }
                paths.insert(key, false);
            }
            for (path, shared) in paths {
                let name = format!("write/{}/{}", self.destination, path.display());
                let Some(lock) = claim_resource(f, &name, shared)? else {
                    return Ok(None);
                };
                locks.push(lock);
            }
        }
        Ok(Some(locks))
    }

    fn blocked<'a>(
        &self,
        queue: &'a [Self],
        now: i64,
    ) -> Option<(&'a Self, &'static str, Option<&str>)> {
        if !self.running() || self.budget.expired() {
            return None;
        }
        if self.fresh() {
            return self
                .admission(queue)
                .map(|(owner, reason)| (owner, reason, None));
        }
        if self.stage == Stage::Develop {
            return self
                .conflict(queue, now)
                .map(|(owner, path)| (owner, "resource", Some(path)));
        }
        if self.stage != Stage::Check {
            return None;
        }
        // Later stages own the branch until delivery or rework. At Check use
        // arrival order, with persistent row order as the tie-breaker.
        let owner = queue
            .iter()
            .filter(|e| e.destination == self.destination)
            .filter(|e| {
                (e.running() && (Stage::Check..=Stage::Merge).contains(&e.stage))
                    || e.manual_until.is_some_and(|until| now < until)
            })
            .min_by_key(|e| (std::cmp::Reverse(e.stage), e.stage_since))?;
        (owner.id != self.id).then_some((owner, "acceptance", None))
    }

    pub fn waiting_for<'a>(&self, queue: &'a [Self], now: i64) -> Option<&'a Self> {
        self.blocked(queue, now).map(|wait| wait.0)
    }

    pub fn view(&self, db: &Connection, queue: &[Self], now: i64) -> Result<V> {
        let measurements: i64 = db
            .prepare_cached("SELECT count(*) FROM dev_usage WHERE job=?")?
            .query_row([&self.id], |r| r.get(0))?;
        let mut v = json!({"id":self.id,"project":self.project,"measurements":measurements,
            "activity":activity::snapshot(&self.id),"state":self.state,"stage":self.stage,
            "rev":self.rev,"title":self.title});
        // The pause start is kept only for a paused job with a parseable
        // RFC3339 frame time; otherwise the field is absent from the API.
        if let Some(since) = &self.paused_since {
            v["paused_since"] = json!(since);
        }
        if let Some(source) = &self.origin { v["origin"] = source.clone(); }
        if self.state == "queued" {
            if let Some(owner) = queue.iter().find(|e| e.running()) {
                v["waiting_for"] = json!({"id":owner.id,"pr":owner.pr,"reason":"capacity"});
            }
        }
        if let Some((owner, reason, path)) = self.blocked(queue, now) {
            v["waiting_for"] = json!({"id":owner.id,"pr":owner.pr,"reason":reason,"path":path});
            // Only initial intake has an unambiguous start of waiting. Once
            // admitted, time on a stage can include active model work.
            if self.fresh() && self.stage_since > 0 {
                v["waiting_for"]["seconds"] = json!((now - self.stage_since / 1000).max(0));
            }
        }
        if self.state == "merged" && let Some(last) = observation::latest(db, &self.id)? {
            v["observation"] = last;
        }
        Ok(v)
    }

    pub fn claim_check(&self, f: &Factory, db: &Connection) -> Result<Option<Claim>> {
        let Some(lock) = claim_job(f, &format!("acceptance/{}", self.destination))? else {
            return Ok(None);
        };
        // A competing Check may have advanced to Test after our first read.
        let queue = f.jobs.read(db, true)?;
        Ok(self
            .waiting_for(&queue, Utc::now().timestamp())
            .is_none()
            .then_some(lock))
    }
}

impl Index {
    // Caller holds a read snapshot, so the document and its revision match.
    pub(super) fn entry(&self, db: &Connection, id: String, rev: u64) -> Result<Entry> {
        if let Some(entry) = self.0.lock().unwrap().get(&id).filter(|e| e.rev == rev) {
            return Ok(entry.clone());
        }
        let entry = Entry::new(db, job(db, &id)?)?;
        self.0.lock().unwrap().insert(id, entry.clone());
        Ok(entry)
    }

    pub(super) fn read(&self, db: &Connection, active: bool) -> Result<Vec<Entry>> {
        let mut stmt = db.prepare(if active {
            "SELECT id,rev FROM dev_jobs WHERE state IN ('running','paused') ORDER BY rowid"
        } else {
            "SELECT id,rev FROM dev_jobs ORDER BY rowid"
        })?;
        let mut rows = stmt.query([])?;
        let mut queue = vec![];
        while let Some(row) = rows.next()? {
            queue.push(self.entry(db, row.get(0)?, row.get(1)?)?);
        }
        Ok(queue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, stage: Stage) -> Entry {
        Entry {
            id: id.into(),
            team: "team".into(),
            rev: 1,
            admitted_rev: 1,
            stage,
            state: "running".into(),
            after: 0,
            title: id.into(),
            origin: None,
            project: None,
            budget: Default::default(),
            destination: projects::project_key("Owner/Repo.git", "main"),
            files: vec![],
            stage_since: 0,
            manual_until: None,
            paused_since: None,
            pr: None,
        }
    }

    #[test]
    fn view_reports_pause_start_only_for_paused_with_valid_time() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE dev_usage(job TEXT);")?;
        for (state, time, expect) in [
            ("paused", Some("2026-12-30T10:00:00+03:00"), true),
            ("paused", Some("2016-12-31t22:59:60-01:00"), true),
            ("paused", Some("2026-01-01T12:34:60Z"), false),
            ("paused", Some("2026-01-01T23:59:60Z"), false),
            ("paused", Some("2026-02-30T00:00:00Z"), false),
            ("paused", None, false),
            ("running", Some("2026-12-30T10:00:00+03:00"), false),
        ] {
            let mut j: Job = serde_json::from_value(json!({
                "id":"a","team":"t","state":state,"stage":"check","rev":2,
                "resources":{"repository":"org/name","base":"main","paths":["src/"],"check":["/bin/true"]},
                "tree":"","base":"","head":"","merged":"","feedback":"","tests":"","iteration":1,
                "retries":0,"after":0,"messages":["request"],"requirements":[],"files":[],"history":[]
            }))?;
            if let Some(time) = time {
                let mut frame = j.checkpoint().unwrap();
                frame.time = time.into();
                j.timeline.push_back(frame);
            }
            let view = Entry::new(&db, j)?.view(&db, &[], 1)?;
            assert_eq!(view.get("paused_since").and_then(V::as_str), time.filter(|_| expect));
            assert_eq!(view.get("paused_since").is_some(), expect);
        }
        Ok(())
    }

    #[test]
    fn only_acceptance_waits_and_manual_pause_is_bounded() {
        let first = entry("first", Stage::Check);
        let mut second = entry("second", Stage::Check);
        second.destination = projects::project_key("owner/repo", "main");
        let mut other = entry("other", Stage::Check);
        other.destination = projects::project_key("owner/repo", "dev");
        let mut queue = [first.clone(), second.clone(), other.clone()];
        assert!(first.waiting_for(&queue, 1).is_none());
        assert_eq!(second.waiting_for(&queue, 1).unwrap().id, "first");
        assert!(other.waiting_for(&queue, 1).is_none());
        queue[0].stage_since = 100;
        assert!(second.waiting_for(&queue, 1).is_none());
        assert_eq!(first.waiting_for(&queue, 1).unwrap().id, "second");
        for stage in [Stage::Test, Stage::Critic, Stage::Publish, Stage::Merge] {
            queue[1].stage = stage;
            assert_eq!(first.waiting_for(&queue, 1).unwrap().id, "second");
            assert!(
                entry("new", Stage::Develop)
                    .waiting_for(&queue, 1)
                    .is_none()
            );
        }
        queue[1].state = "paused".into();
        assert!(first.waiting_for(&queue, 1).is_none());
        queue[1].manual_until = Some(90);
        assert!(first.waiting_for(&queue, 89).is_some());
        assert!(first.waiting_for(&queue, 90).is_none());
        queue[1] = entry("second", Stage::Develop);
        assert!(first.waiting_for(&queue, 1).is_none());
    }

    #[test]
    fn only_initial_plans_queue_for_capacity() {
        let mut jobs: Vec<_> = (0..6)
            .map(|id| entry(&id.to_string(), Stage::Plan))
            .collect();
        for (i, job) in jobs.iter().enumerate() {
            assert_eq!(job.blocked(&jobs, 0).is_none(), i < WORKERS);
        }
        jobs[0].state = "paused".into();
        assert!(jobs[4].blocked(&jobs, 0).is_none());
        assert_eq!(jobs[5].blocked(&jobs, 0).unwrap().1, "capacity");
        for (stage, reason) in [(Stage::Check, "ci"), (Stage::Critic, "review")] {
            jobs[1].stage = stage;
            jobs[2].stage = stage;
            assert_eq!(jobs[3].blocked(&jobs, 0).unwrap().1, reason);
            let mut answer = jobs[3].clone();
            answer.rev = 2;
            assert!(answer.blocked(&jobs, 0).is_none());
            assert!(jobs[1].blocked(&jobs, 0).is_none());
        }
    }

    #[test]
    fn writers_in_different_teams_respect_path_boundaries() -> Result<()> {
        let home = tempfile::tempdir()?;
        let f = Factory::open(home.path().into())?;
        let mut first = entry("first", Stage::Develop);
        first.files = vec!["src/Module".into()];
        let mut second = entry("second", Stage::Develop);
        second.team = "another".into();
        second.files = vec!["src/module/a".into()];
        let mut queue = [first.clone(), second.clone()];
        let (owner, reason, path) = second.blocked(&queue, 0).unwrap();
        assert_eq!(
            (owner.id.as_str(), reason, path),
            ("first", "resource", Some("src/module/a"))
        );
        let locks = first.claim_writes(&f)?.unwrap();
        assert!(second.claim_writes(&f)?.is_none());
        let mut other = second.clone();
        other.files = vec!["src/modules".into()];
        assert!(other.claim_writes(&f)?.is_some());
        assert!(other.waiting_for(&queue, 0).is_none());
        other.files = first.files.clone();
        other.destination = projects::project_key("owner/repo", "dev");
        assert!(other.claim_writes(&f)?.is_some());
        assert!(other.waiting_for(&queue, 0).is_none());
        // Retain a duplicate as a child would between fork and exec.
        let _copies = locks.iter().map(|lock| lock.0.try_clone()).collect::<std::io::Result<Vec<_>>>()?;
        drop(locks);
        let _nested = second.claim_writes(&f)?.unwrap();
        assert!(first.claim_writes(&f)?.is_none());
        queue[0].stage = Stage::Test;
        assert!(second.waiting_for(&queue, 0).is_some());
        queue[0].state = "paused".into();
        assert!(second.waiting_for(&queue, 0).is_none());
        Ok(())
    }
}
