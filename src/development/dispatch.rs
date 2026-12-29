//! Small, revision-scoped projections shared by the queue and Studio.
//! Measurements and live signals change between checkpoints and are never cached.
use super::*;
use std::sync::{Arc, Mutex};

#[derive(Default, Clone)]
pub(crate) struct Index(Arc<Mutex<HashMap<String, Entry>>>);

#[derive(Clone)]
pub(super) struct Entry {
    pub id: String,
    pub team: String,
    pub rev: u64,
    pub stage: Stage,
    pub after: i64,
    pub state: String,
    title: String,
    project: Option<String>,
    destination: String,
    check_since: i64,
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
        let check_since = j
            .timeline
            .iter()
            .rev()
            .take_while(|frame| frame.stage == Stage::Check)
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
            stage: j.stage,
            state: j.state,
            after: j.after,
            destination,
            check_since,
            manual_until,
            paused_since,
            pr: j.pr,
            project: j.project,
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

    pub fn waiting_for<'a>(&self, queue: &'a [Self], now: i64) -> Option<&'a Self> {
        if self.stage != Stage::Check || !self.running() || self.budget.expired() {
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
            .min_by_key(|e| (std::cmp::Reverse(e.stage), e.check_since))?;
        (owner.id != self.id).then_some(owner)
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
        if let Some(owner) = self.waiting_for(queue, now) {
            v["waiting_for"] = json!({"id":owner.id,"pr":owner.pr});
        }
        Ok(v)
    }

    pub fn claim_check(&self, f: &Factory, db: &Connection) -> Result<Option<fs::File>> {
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
            stage,
            state: "running".into(),
            after: 0,
            title: id.into(),
            project: None,
            budget: Default::default(),
            destination: projects::project_key("Owner/Repo.git", "main"),
            check_since: 0,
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
        queue[0].check_since = 100;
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
}
