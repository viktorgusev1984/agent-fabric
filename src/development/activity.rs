//! Transient CLI signals for the live diagram. No model content is retained.
use super::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::thread::{ThreadId, current};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Waiting,
    Generating,
    Answering,
    Retrying,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Session {
    pub turns: u64,
    pub setup: specialists::Setup,
    pub tools: Vec<Tool>,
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

// Keep only a relative source path for failed reads. Never log the input block.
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
    pub name: String,
    pub ok: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Signal {
    phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<Session>,
}

struct Call {
    job: String,
    role: String,
    signal: Option<Signal>,
}

// A measured CLI call and its stream parser run on the same blocking thread.
static CALLS: LazyLock<Mutex<HashMap<ThreadId, Call>>> = LazyLock::new(Default::default);

pub(crate) fn track<T>(job: &str, role: &str, run: impl FnOnce() -> T) -> T {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            let removed = CALLS.lock().unwrap().remove(&current().id());
            if removed.and_then(|c| c.signal).is_some() {
                CHANGES.send_replace(());
            }
        }
    }
    CALLS.lock().unwrap().insert(
        current().id(),
        Call {
            job: job.into(),
            role: role.into(),
            signal: None,
        },
    );
    let _guard = Guard;
    run()
}

pub(crate) fn report(phase: Phase) {
    publish(phase, None)
}

pub(crate) fn publish(phase: Phase, session: Option<&Session>) {
    let signal = Signal {
        phase,
        session: session.cloned(),
    };
    let mut calls = CALLS.lock().unwrap();
    if let Some(call) = calls.get_mut(&current().id()) {
        if call.signal.as_ref() != Some(&signal) {
            call.signal = Some(signal);
            CHANGES.send_replace(());
        }
    }
}

pub(crate) fn session() -> Option<Session> {
    CALLS
        .lock()
        .unwrap()
        .get(&current().id())?
        .signal
        .as_ref()?
        .session
        .clone()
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
