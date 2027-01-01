//! Transient CLI signals for the live diagram. No model content is retained.
use super::*;
use crate::harness::developer::TurnUsage;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::{ThreadId, current};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Waiting,
    Generating,
    Answering,
    Retrying,
    Testing,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Session {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resumed: bool,
    pub turns: u64,
    // Per-turn deltas for replay. Only the aggregate is billed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub usage_by_turn: Vec<TurnUsage>,
    pub setup: specialists::Setup,
    pub tools: Vec<Tool>,
    // Transient navigation hints for the next invocation of this worker only.
    #[serde(skip)]
    pub visited: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub incidents: Vec<Incident>,
    #[serde(default)]
    pub retries: u64,
}

impl Session {
    pub fn record(&mut self, incident: Incident) {
        // Bound stored diagnostics independently of the client's retry policy.
        if self.incidents.len() >= 256 {
            self.incidents.remove(0);
        }
        self.incidents.push(incident);
    }
}

// Keep only protocol metadata. Client messages may contain file contents and secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Incident {
    Retry {
        time: String,
        turn: u64,
        number: u64,
        delay_ms: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    ToolError {
        time: String,
        turn: u64,
        tool: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file: Option<String>,
    },
}

// Only a filtered relative path may appear in Live or a failed read.
pub(crate) fn source_path(root: &Path, path: &str) -> Option<String> {
    let path = Path::new(path);
    let relative = if path.is_absolute() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let name = relative.to_str()?;
    if !workspace::valid(name) || outbound::check(&json!(name)).is_err()
        || re!(r"(?i)secret|credential|token|keychain").is_match(name)
    {
        return None;
    }
    Some(name.into())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Tool {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    pub name: String,
    pub ok: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Signal {
    phase: Phase,
    updated: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<Session>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<LiveUsage>,
}

// Only the volatile activity feed carries these counters. The final operation
// uses the same ID so concurrent reads of activity and usage cannot double bill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct LiveUsage {
    id: String,
    stage: Stage,
    rework: bool,
    #[serde(flatten)]
    counters: TurnUsage,
}

struct Call {
    database: Option<PathBuf>,
    job: String,
    role: String,
    id: String,
    stage: Stage,
    rework: bool,
    signal: Option<Signal>,
}

// A measured CLI call and its stream parser run on the same blocking thread.
static CALLS: LazyLock<Mutex<HashMap<ThreadId, Call>>> = LazyLock::new(Default::default);

// Watch notifications may coalesce and the final signal disappears when the
// call finishes. Keep a bounded, process-local replay window for SSE clients.
#[derive(Default)]
struct Turns(VecDeque<(String, Arc<str>)>);

impl Turns {
    fn push(&mut self, data: String) {
        if self.0.len() == 128 {
            self.0.pop_front();
        }
        self.0.push_back((uuid::Uuid::new_v4().simple().to_string(), data.into()));
    }

    fn after(&self, cursor: &str) -> Option<Vec<(String, Arc<str>)>> {
        let start = if cursor == "start" {
            0
        } else {
            self.0.iter().position(|(id, _)| id == cursor)? + 1
        };
        Some(self.0.iter().skip(start).cloned().collect())
    }
}

static TURNS: LazyLock<Mutex<Turns>> = LazyLock::new(Default::default);

pub(crate) fn turn_cursor() -> String {
    TURNS.lock().unwrap().0.back().map_or_else(|| "start".into(), |(id, _)| id.clone())
}

pub(crate) fn turns_after(cursor: &str) -> Option<Vec<(String, Arc<str>)>> {
    TURNS.lock().unwrap().after(cursor)
}

#[cfg(test)]
pub(crate) fn track<T>(job: &str, role: &str, run: impl FnOnce() -> T) -> T {
    let _guard = begin(job, role, Stage::Develop, false, None);
    run()
}

#[cfg(test)]
pub(crate) fn track_lead<T>(path: PathBuf, job: &str, run: impl FnOnce() -> T) -> T {
    let _guard = begin(job, "lead", Stage::Develop, false, Some(path));
    run()
}

pub(super) struct Guard(ThreadId);
impl Drop for Guard {
    fn drop(&mut self) {
        let removed = CALLS.lock().unwrap().remove(&self.0);
        if removed.and_then(|c| c.signal).is_some() {
            CHANGES.send_replace(());
        }
    }
}

pub(super) fn begin(job: &str, role: &str, stage: Stage, rework: bool, database: Option<PathBuf>) -> Guard {
    let thread = current().id();
    CALLS.lock().unwrap().insert(
        thread,
        Call {
            database,
            job: job.into(),
            role: role.into(),
            id: uuid::Uuid::new_v4().simple().to_string(),
            stage,
            rework,
            signal: None,
        },
    );
    Guard(thread)
}

// A stop can be committed by another Studio/MCP process. Read only the
// indexed state, outside the activity lock and without holding a transaction.
pub(crate) fn stop_check() -> Result<impl FnMut() -> Result<()>> {
    let mut global = emergency::check_process()?;
    let source = CALLS.lock().unwrap().get(&current().id())
        .and_then(|c| Some((c.database.clone()?, c.job.clone())));
    let reader = source.map(|(path, job)| -> Result<_> {
        let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(std::time::Duration::from_millis(100))?;
        Ok((db, job))
    }).transpose()?;
    let mut next = std::time::Instant::now();
    Ok(move || {
        global()?;
        let Some((db, job)) = &reader else { return Ok(()) };
        let now = std::time::Instant::now();
        if now >= next {
            next = now + std::time::Duration::from_millis(300);
            let stopped = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM dev_jobs WHERE id=? AND state='stopped')",
                [job], |row| row.get::<_, bool>(0));
            match stopped {
                Ok(true) => bail!("Остановлено владельцем"),
                Ok(false) => (),
                Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy) => (),
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    })
}

pub(crate) fn report(phase: Phase) {
    publish(phase, None, None, None)
}

pub(crate) const RETRY_LIMIT: u64 = 3;

pub(crate) fn can_consult() -> bool {
    CALLS.lock().unwrap().get(&current().id()).is_some_and(|c| c.role != "lead")
}

pub(crate) fn publish(phase: Phase, session: Option<&Session>, usage: Option<&TurnUsage>, last_file: Option<&str>) {
    let mut calls = CALLS.lock().unwrap();
    if let Some(call) = calls.get_mut(&current().id()) {
        let signal = Signal {
            phase,
            updated: crate::now(),
            last_file: last_file.map(str::to_owned),
            retry_limit: (session.is_some() && call.role != "lead").then_some(RETRY_LIMIT),
            session: session.cloned(),
            usage: usage.map(|counters| LiveUsage {
                id: call.id.clone(),
                stage: call.stage,
                rework: call.rework,
                counters: counters.clone(),
            }),
        };
        if call.signal.as_ref() != Some(&signal) {
            let previous = call.signal.as_ref().and_then(|s| s.usage.as_ref());
            if signal.usage.is_some() && signal.usage.as_ref() != previous {
                let event = json!({"job":call.job,"role":call.role,"signal":signal});
                TURNS.lock().unwrap().push(event.to_string());
            }
            call.signal = Some(signal);
            CHANGES.send_replace(());
        }
    }
}

pub(super) fn measurement() -> Option<(String, Option<Session>, Option<TurnUsage>)> {
    let calls = CALLS.lock().unwrap();
    let call = calls.get(&current().id())?;
    let session = call.signal.as_ref().and_then(|s| s.session.clone());
    let usage = call.signal.as_ref().and_then(|s| s.usage.as_ref()).map(|u| u.counters.clone());
    Some((call.id.clone(), session, usage))
}

#[cfg(test)]
pub(crate) fn session() -> Option<Session> {
    measurement()?.1
}

pub(super) fn snapshot(job: &str) -> BTreeMap<String, Signal> {
    CALLS
        .lock()
        .unwrap()
        .values()
        .filter(|c| c.job == job)
        .filter_map(|c| Some((c.role.clone(), c.signal.clone()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_preserves_order_and_detects_expired_cursors() {
        let mut turns = Turns::default();
        turns.push("old".into());
        let cursor = turns.0[0].0.clone();
        turns.push("first".into());
        turns.push("last".into());
        let events = turns.after(&cursor).unwrap();
        assert_eq!((&*events[0].1, &*events[1].1), ("first", "last"));
        assert!(turns.after(&events[1].0).unwrap().is_empty());
        for _ in 0..126 {
            turns.push("new".into());
        }
        assert_eq!(turns.0.len(), 128);
        assert!(turns.after(&cursor).is_none());
    }

    #[test]
    fn concurrent_calls_are_scoped_and_cleaned_up_on_error() {
        track("activity-test", "developer", || {
            report(Phase::Waiting);
            std::thread::spawn(|| {
                track("activity-test", "developer#2", || {
                    report(Phase::Answering);
                    assert_eq!(snapshot("activity-test").len(), 2);
                    assert!(snapshot("activity-other").is_empty());
                });
            })
            .join()
            .unwrap();
            assert_eq!(snapshot("activity-test").len(), 1);
            assert_eq!(snapshot("activity-test")["developer"].phase, Phase::Waiting);
            Err::<(), _>("failed")
        })
        .unwrap_err();
        assert!(snapshot("activity-test").is_empty());
    }
}
