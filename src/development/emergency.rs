//! Manual circuit breaker for all development teams sharing one Studio database.
use super::*;
use std::cell::RefCell;

pub(super) const INTERRUPTED: &str = "Выполнение прервано аварийной остановкой";
pub(super) const STOPPED: &str = "Фабрика остановлена владельцем. Разрешите запуски в Студии.";

#[derive(Serialize)]
pub(super) struct State {
    pub blocked: bool,
    pub rev: u64,
    paused: usize,
    pending: bool,
    changed: String,
}

pub(super) fn read(db: &Connection) -> Result<State> {
    Ok(db.query_row(
        "SELECT blocked,rev,paused,changed,CASE WHEN blocked THEN
          EXISTS(SELECT 1 FROM dev_jobs WHERE state IN ('running','queued')) OR
          EXISTS(SELECT 1 FROM dev_improvements WHERE state='running')
          ELSE 0 END FROM dev_emergency WHERE id=1",
        [],
        |row| {
            Ok(State {
                blocked: row.get(0)?,
                rev: row.get(1)?,
                paused: row.get(2)?,
                changed: row.get(3)?,
                pending: row.get(4)?,
            })
        },
    )?)
}

pub(super) fn allowed(db: &Connection) -> Result<u64> {
    let state = read(db)?;
    if state.blocked {
        return Err(conflict(STOPPED));
    }
    Ok(state.rev)
}

pub(super) fn check_generation(db: &Connection, rev: u64) -> Result<()> {
    ensure!(allowed(db)? == rev, INTERRUPTED);
    Ok(())
}

fn pause(db: &Connection, id: &str) -> Result<()> {
    let mut j = job(db, id)?;
    j.state = "paused".into();
    j.after = 0;
    j.log(
        "system",
        "Аварийная остановка владельцем. Задача на паузе до ручного продолжения.",
    );
    j.history.last_mut().unwrap()["kind"] = json!("emergency_stop");
    j.save(db)
}

// Only the local Studio owner route may change this state. Do not wait for
// publication locks, queued checks or a model response to shut off admissions.
pub(crate) fn change(f: &Factory, body: &V) -> Result<V> {
    let db = f.db()?;
    let mut tx = engine::transaction(&db)?;
    let previous = read(&tx)?;
    let blocked = body["blocked"]
        .as_bool()
        .context("Укажите режим остановки")?;
    if !blocked && body["rev"] != previous.rev {
        return Err(conflict("Обновите состояние аварийной остановки"));
    }
    if !blocked && !previous.blocked {
        return Ok(json!(previous));
    }
    let ids = tx
        .prepare(
            "SELECT id FROM dev_jobs WHERE state IN ('running','queued')
             UNION ALL SELECT id FROM dev_improvements WHERE state='running'",
        )?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if !blocked && !ids.is_empty() {
        return Err(conflict(
            "Не все задачи удалось поставить на паузу. Повторите остановку.",
        ));
    }
    if blocked && previous.blocked && ids.is_empty() {
        return Ok(json!(previous));
    }
    // A single unreadable checkpoint must not roll back the global lock.
    // Retry those rows on repeated stop and refuse release until all are safe.
    let mut paused = if blocked { previous.paused } else { 0 };
    for id in ids {
        let savepoint = tx.savepoint()?;
        if pause(&savepoint, &id).is_ok() {
            savepoint.commit()?;
            paused += 1;
        }
    }
    tx.execute(
        "UPDATE dev_emergency SET blocked=?,rev=rev+1,paused=?,changed=? WHERE id=1",
        params![blocked, paused, now()],
    )?;
    let result = read(&tx)?;
    tx.commit()?;
    CHANGES.send_replace(());
    Ok(json!(result))
}

// Capture the generation before dispatch, including for parallel model calls.
// An immediate unlock must never revive an old process or its next retry.
thread_local! {
    static ADAPTER: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static CURRENT: RefCell<Option<(PathBuf, u64)>> = const { RefCell::new(None) };
}

pub(super) struct Scope(Option<(PathBuf, u64)>);
impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.replace(self.0.take());
    }
}

pub(super) fn enter(f: &Factory, rev: u64) -> Scope {
    Scope(CURRENT.replace(Some((f.root.join("fabric.db"), rev))))
}

pub(super) fn generation() -> Option<u64> {
    CURRENT.with_borrow(|scope| scope.as_ref().map(|(_, rev)| *rev))
}

pub(super) fn with_adapter<T>(rev:u64, run:impl FnOnce()->Result<T>)->Result<T> {
    let old = ADAPTER.replace(Some(rev));
    let result = run();
    ADAPTER.set(old);
    result
}

pub(crate) fn check_process() -> Result<impl FnMut() -> Result<()>> {
    let source = CURRENT.with_borrow(Clone::clone);
    let adapter = ADAPTER.get();
    let reader = source
        .map(|(path, rev)| -> Result<_> {
            let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            db.busy_timeout(Duration::from_millis(500))?;
            Ok((db, rev))
        })
        .transpose()?;
    let mut next = std::time::Instant::now();
    Ok(move || {
        if let Some((db, rev)) = &reader
            && std::time::Instant::now() >= next
        {
            check_generation(db, *rev)?;
            if let Some(version) = adapter {
                ensure!(db.prepare("SELECT 1 FROM dev_adapter WHERE enabled=1 AND rev=?")?.exists([version])?, "Настройки адаптера изменились");
            }
            next = std::time::Instant::now() + Duration::from_millis(200);
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_queues_stay_paused_across_restart_and_unlock() -> Result<()> {
        let home = tempfile::tempdir()?;
        let f = Factory::open(home.path().into())?;
        let db = f.db()?;
        db.execute_batch("INSERT INTO dev_teams(id,doc) VALUES('a',x'7b7d'),('b',x'7b7d')")?;
        for (id, team, state) in [
            ("one", "a", "running"),
            ("two", "b", "running"),
            ("waiting", "b", "paused"),
            ("done", "b", "merged"),
            ("background", "a", "running"),
        ] {
            let mut j: Job = serde_json::from_value(json!({
                "id":id,"team":team,"state":state,"stage":"develop","tree":"checkpoint","base":"",
                "head":"","merged":"","feedback":"","tests":"","rev":0,"iteration":2,"retries":0,
                "after":900,"messages":["request"],"requirements":[],"files":[],"history":[],"pr":null
            }))?;
            if id == "background" {
                j.improvement = Some(serde_json::from_value(json!({
                    "source":"one","configuration":"","metrics":{},"limit":3,"auto_merge":false
                }))?);
            }
            j.save(&db)?;
        }
        let mut stale = job(&db, "one")?;
        let locked = change(&f, &json!({"blocked":true}))?;
        assert_eq!(locked["paused"], 3);
        assert_eq!(change(&f, &json!({"blocked":true}))?, locked);
        assert!(stale.save(&db).is_err());
        assert!(
            db.execute("UPDATE dev_improvements SET state='running'", [])
                .is_err()
        );
        let next = Factory::open(home.path().into())?;
        assert!(read(&next.db()?)?.blocked);
        assert!(!tick(&next, false)? && !tick(&next, true)?);
        assert!(change(&next, &json!({"blocked":false,"rev":0})).is_err());
        change(&next, &json!({"blocked":false,"rev":locked["rev"]}))?;
        assert_eq!(job(&db, "done")?.rev, 1);
        assert_eq!(job(&db, "waiting")?.rev, 1);
        for id in ["one", "two", "background"] {
            let j = job(&db, id)?;
            assert_eq!(j.rev, 2);
            assert_eq!(j.state, "paused");
            assert_eq!(j.tree, "checkpoint");
            assert_eq!(j.history[0]["kind"], "emergency_stop");
        }
        assert!(stale.save(&db).is_err());
        Ok(())
    }

    #[test]
    fn unreadable_checkpoint_cannot_prevent_shutdown_or_allow_unsafe_release() -> Result<()> {
        let home = tempfile::tempdir()?;
        let f = Factory::open(home.path().into())?;
        let db = f.db()?;
        db.execute_batch(
            "INSERT INTO dev_teams(id,doc) VALUES('a',x'7b7d');
            INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES('broken','a',1,'running',x'00')",
        )?;
        assert_eq!(change(&f, &json!({"blocked":true}))?["pending"], true);
        let state = read(&db)?;
        assert!(state.blocked);
        assert!(change(&f, &json!({"blocked":false,"rev":state.rev})).is_err());
        assert!(!tick(&f, false)?);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn fast_unlock_cannot_revive_old_checks_or_parallel_assignments() -> Result<()> {
        let home = tempfile::tempdir()?;
        let f = Factory::open(home.path().into())?;
        let rev = allowed(&f.db()?)?;
        let _scope = enter(&f, rev);
        let meter = analytics::Meter::new(&f, "job", Stage::Develop, None, 0);
        std::thread::scope(|s| -> Result<()> {
            let child = s.spawn(|| {
                meter.measure("tester", "check", || {
                    let mut cmd = std::process::Command::new("/bin/sh");
                    cmd.current_dir(home.path())
                        .args(["-c", "touch started; sleep 12"]);
                    workspace::run(cmd, "", 7)
                })
            });
            let start = std::time::Instant::now();
            while !home.path().join("started").exists() {
                ensure!(
                    start.elapsed() < Duration::from_secs(3),
                    "checker did not start"
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            let locked = change(&f, &json!({"blocked":true}))?;
            change(&f, &json!({"blocked":false,"rev":locked["rev"]}))?;
            let result = child.join().unwrap().0;
            assert!(result.is_err() && start.elapsed() < Duration::from_secs(5));
            assert!(
                meter
                    .measure("lead", "model", || -> Result<()> { panic!("stale retry") })
                    .0
                    .is_err()
            );
            Ok(())
        })
    }
}
