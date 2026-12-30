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

/// Подтверждённые даты введения секунды координации: 23:59:60 UTC (IERS).
const LEAP_SECOND_DATES: [(i64, i64, i64); 27] = [
    (1972, 6, 30), (1972, 12, 31), (1973, 12, 31), (1974, 12, 31),
    (1975, 12, 31), (1976, 12, 31), (1977, 12, 31), (1978, 12, 31),
    (1979, 12, 31), (1981, 6, 30), (1982, 6, 30), (1983, 6, 30),
    (1985, 6, 30), (1987, 12, 31), (1989, 12, 31), (1990, 12, 31),
    (1992, 6, 30), (1993, 6, 30), (1994, 6, 30), (1995, 12, 31),
    (1997, 6, 30), (1998, 12, 31), (2005, 12, 31), (2008, 12, 31),
    (2012, 6, 30), (2015, 6, 30), (2016, 12, 31),
];

fn leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Дни от 1970-01-01 (days_from_civil), как в потребителе timeline.ts.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - (month <= 2) as i64;
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let shifted = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * shifted + 2) / 5 + day - 1;
    let doe = yoe * 365 + (yoe / 4 - yoe / 100) + doy;
    era * 146097 + doe - 719468
}

/// Строгая проверка RFC3339: формат, календарная дата, диапазоны времени и
/// смещения. Chrono принимает секунду 60 в произвольной минуте, поэтому
/// секунда координации проверяется отдельно: после учёта смещения она
/// допустима только в последнюю минуту UTC дня подтверждённого введения.
fn valid_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_digit());
    let num = |i: usize, n: usize| -> Option<i64> {
        (0..n).all(|k| digit(i + k)).then(|| {
            std::str::from_utf8(&b[i..i + n]).unwrap().parse().unwrap()
        })
    };
    if b.len() < 20
        || b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || !matches!(b.get(10), Some(&b'T') | Some(&b't'))
        || b.get(13) != Some(&b':')
        || b.get(16) != Some(&b':')
    {
        return false;
    }
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        num(0, 4),
        num(5, 2),
        num(8, 2),
        num(11, 2),
        num(14, 2),
        num(17, 2),
    ) else {
        return false;
    };
    if month < 1 || month > 12 || hour > 23 || minute > 59 || second > 60 {
        return false;
    }
    let month_days: [i64; 12] = [
        31,
        if leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day < 1 || day > month_days[(month - 1) as usize] {
        return false;
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while b.get(i).is_some_and(|c| c.is_ascii_digit()) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    let offset = match b.get(i) {
        Some(&b'Z') | Some(&b'z') => 0,
        Some(&b'+') | Some(&b'-') => {
            let (Some(oh), Some(om)) = (num(i + 1, 2), num(i + 4, 2)) else {
                return false;
            };
            if b.get(i + 3) != Some(&b':') || oh > 23 || om > 59 {
                return false;
            }
            (oh * 3600 + om * 60) * if b[i] == b'-' { -1 } else { 1 }
        }
        _ => return false,
    };
    let tail = if matches!(b.get(i), Some(&b'Z') | Some(&b'z')) {
        1
    } else {
        6
    };
    if i + tail != b.len() {
        return false;
    }
    if second == 60 {
        // Секунда координации: минута UTC учитывает смещение и должна быть
        // последней минутой дня подтверждённого введения.
        let minute_start =
            days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 - offset;
        let utc_minute = minute_start.div_euclid(60);
        if utc_minute.rem_euclid(1440) != 23 * 60 + 59 {
            return false;
        }
        if !LEAP_SECOND_DATES
            .iter()
            .any(|&(y, m, d)| days_from_civil(y, m, d) == utc_minute.div_euclid(1440))
        {
            return false;
        }
    }
    true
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
        // The pause starts at the last timeline frame; only a paused job
        // carries its time, and only when the frame time is valid.
        let paused_since = if j.state == "paused" {
            j.timeline
                .back()
                .filter(|frame| valid_timestamp(&frame.time))
                .map(|frame| frame.time.clone())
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
        if self.state == "paused" {
            if let Some(since) = &self.paused_since {
                v["paused_since"] = json!(since);
            }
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

    #[test]
    fn valid_timestamp_rejects_second_60_outside_utc_leap_minute() {
        // Секунда координации возможна только в последнюю минуту UTC дня
        // подтверждённого введения; минута считается после учёта смещения.
        for invalid in [
            "2016-12-31T12:34:60Z",
            "2016-12-31T23:58:60Z",
            "2016-12-31T23:59:60+02:00",
            "2017-01-01T00:59:60-01:00",
            "2017-06-30T23:59:60Z",
        ] {
            assert!(!valid_timestamp(invalid), "{invalid} должен быть невалиден");
        }
        for valid in [
            "2016-12-31T23:59:60Z",
            "2017-01-01T00:59:60+01:00",
            "2016-12-31T22:59:60-01:00",
        ] {
            assert!(valid_timestamp(valid), "{valid} должен быть валиден");
        }
        // Календарная дата и границы секунд сохраняются.
        assert!(!valid_timestamp("2026-02-29T00:00:00Z"));
        assert!(!valid_timestamp("1900-02-29T00:00:00Z"));
        assert!(!valid_timestamp("2026-04-31T00:00:00Z"));
        assert!(!valid_timestamp("2016-12-31T23:59:61Z"));
        assert!(valid_timestamp("2000-02-29T00:00:00Z"));
        assert!(valid_timestamp("2026-01-01t00:00:00z"));
        assert!(valid_timestamp("2026-01-01T00:00:00.1234567890Z"));
    }
}
