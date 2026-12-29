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
        if let Some(owner) = self.waiting_for(queue, now) {
            v["waiting_for"] = json!({"id":owner.id,"pr":owner.pr});
        }
        if self.state == "merged" && let Some(last) = observation::latest(db, &self.id)? {
            v["observation"] = last;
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
            pr: None,
        }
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
