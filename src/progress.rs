//! Numeric progress and operation names only. The HTTP handler owns a
//! blocking thread for the entire synchronous operation, including retries.
use super::*;
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

#[derive(Default)]
struct Log {
    events: std::collections::VecDeque<V>,
    done: Option<Instant>,
}
static LOGS: LazyLock<Mutex<HashMap<String, Log>>> = LazyLock::new(Default::default);
thread_local! {static CURRENT: std::cell::RefCell<Option<String>>=const{std::cell::RefCell::new(None)};}

fn logs() -> std::sync::MutexGuard<'static, HashMap<String, Log>> {
    let mut logs = LOGS.lock().unwrap();
    logs.retain(|_, log| {
        log.done
            .is_none_or(|at| at.elapsed() < Duration::from_secs(60))
    });
    logs
}
pub fn read(id: &str) -> V {
    logs().get(id).map(|l| json!(l.events)).unwrap_or(json!([]))
}

pub fn emit(kind: &str, detail: &str) {
    CURRENT.with_borrow(|slot|{
        let Some(id)=slot else{return};
        if let Some(log)=LOGS.lock().unwrap().get_mut(id){
            if log.events.len()>=256{log.events.pop_front();}
            log.events.push_back(json!({"at":now(),"kind":kind,"detail":detail.chars().take(64).collect::<String>()}));
        }
    })
}

pub fn observe(id: Option<String>, work: impl FnOnce() -> Result<V>) -> Result<V> {
    let Some(id) = id else { return work() };
    ensure!(uuid::Uuid::try_parse(&id).is_ok(), "Неверный ID наблюдения");
    {
        let mut entries = logs();
        ensure!(!entries.contains_key(&id), "ID наблюдения занят");
        if entries.len() >= 128 {
            let oldest = entries
                .iter()
                .filter_map(|(id, l)| l.done.map(|at| (at, id.clone())))
                .min();
            if let Some((_, key)) = oldest {
                entries.remove(&key);
            } else {
                bail!("Слишком много запусков")
            }
        }
        entries.insert(id.clone(), Log::default());
    }
    struct Guard(String);
    impl Drop for Guard {
        fn drop(&mut self) {
            CURRENT.take();
            if let Some(log) = LOGS.lock().unwrap().get_mut(&self.0) {
                log.done = Some(Instant::now());
            }
        }
    }
    CURRENT.replace(Some(id.clone()));
    let _guard = Guard(id);
    emit("start", "");
    let result = work();
    emit(if result.is_ok() { "done" } else { "error" }, "");
    result
}
