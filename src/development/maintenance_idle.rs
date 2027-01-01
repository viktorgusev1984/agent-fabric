//! Независимый сохраняемый автомат диагностики. Не запускает рабочий цикл.
use super::maintenance_boundary::{Counters, Pin, Target, Trusted};
use super::maintenance_evidence::{self, Assessment};
use super::*;

pub(super) struct Idle<'a> {
    db: &'a Connection,
}

impl<'a> Idle<'a> {
    pub(super) fn open(db: &'a Connection, initial_quota: u32) -> Result<Self> {
        let tx = engine::transaction(db)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS maintenance_idle_control(
                id INTEGER PRIMARY KEY CHECK(id=1),
                paused INTEGER NOT NULL CHECK(paused IN (0,1)),
                remaining INTEGER NOT NULL CHECK(remaining>=0)
             );
             CREATE TABLE IF NOT EXISTS maintenance_idle_cases(
                source TEXT PRIMARY KEY,
                pin BLOB NOT NULL,
                counters BLOB NOT NULL,
                outcome BLOB
             );",
        )?;
        // Повторное открытие не восполняет квоту и не снимает паузу.
        tx.execute(
            "INSERT OR IGNORE INTO maintenance_idle_control VALUES(1,0,?)",
            [initial_quota],
        )?;
        tx.commit()?;
        Ok(Self { db })
    }

    pub(super) fn pause(&self, paused: bool) -> Result<()> {
        self.db.execute(
            "UPDATE maintenance_idle_control SET paused=? WHERE id=1",
            [paused],
        )?;
        Ok(())
    }

    pub(super) fn set_quota(&self, remaining: u32) -> Result<()> {
        self.db.execute(
            "UPDATE maintenance_idle_control SET remaining=? WHERE id=1",
            [remaining],
        )?;
        Ok(())
    }

    pub(super) fn recorded(&self, id: &str) -> Result<bool> {
        let source = hash(&json!(["work", id]));
        Ok(self
            .db
            .prepare("SELECT 1 FROM maintenance_idle_cases WHERE source=?")?
            .exists([source])?)
    }

    pub(super) fn available(db: &Connection) -> Result<bool> {
        Ok(db
            .prepare(
                "SELECT 1 FROM maintenance_idle_control
             WHERE id=1 AND paused=0 AND remaining>0
             AND NOT EXISTS(SELECT 1 FROM dev_jobs WHERE state IN ('running','queued'))",
            )?
            .exists([])?)
    }

    pub(super) fn schedule(&self, j: &Job, trusted: &Trusted<'_>) -> Result<bool> {
        if j.improvement.is_some() || j.state == "running" || j.id.is_empty() {
            return Ok(false);
        }
        let tx = engine::transaction(self.db)?;
        if !Self::available(&tx)? {
            return Ok(false);
        }
        // Источник нужен только для дедупликации и не входит в модельный вход.
        let source = hash(&json!(["work", j.id]));
        let pin = serde_json::to_vec(&trusted.pin()?)?;
        let counters = serde_json::to_vec(&Counters::collect(j))?;
        let inserted = tx.execute(
            "INSERT INTO maintenance_idle_cases(source,pin,counters)
             SELECT ?,?,? WHERE NOT EXISTS(
                SELECT 1 FROM maintenance_idle_cases WHERE outcome IS NULL
             ) ON CONFLICT(source) DO NOTHING",
            params![source, pin, counters],
        )?;
        tx.commit()?;
        Ok(inserted == 1)
    }

    pub(super) fn diagnose(&self, current: &Target<'_>) -> Result<Option<(V, Assessment)>> {
        let tx = engine::transaction(self.db)?;
        if !Self::available(&tx)? {
            return Ok(None);
        }
        let pending = tx
            .query_row(
                "SELECT source,pin,counters FROM maintenance_idle_cases
             WHERE outcome IS NULL ORDER BY rowid LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Vec<u8>>(1)?,
                        r.get::<_, Vec<u8>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((source, pin, counters)) = pending else {
            return Ok(None);
        };
        serde_json::from_slice::<Pin>(&pin)?.verify(current)?;
        let input = serde_json::from_slice::<Counters>(&counters)?.model_input()?;
        // Только локальные синтетические проверки: сетевых вызовов под блокировкой нет.
        let assessment = maintenance_evidence::assess();
        let outcome = serde_json::to_vec(&assessment)?;
        ensure!(
            tx.execute(
                "UPDATE maintenance_idle_control SET remaining=remaining-1
                 WHERE id=1 AND paused=0 AND remaining>0",
                [],
            )? == 1,
            "Нет доступной квоты диагностики"
        );
        ensure!(
            tx.execute(
                "UPDATE maintenance_idle_cases SET outcome=? WHERE source=? AND outcome IS NULL",
                params![outcome, source],
            )? == 1,
            "Диагностика уже выполнена"
        );
        // Результат и расход квоты фиксируются вместе; сбой оставляет случай ожидающим.
        tx.commit()?;
        Ok(Some((input, assessment)))
    }
}

// Основная очередь имеет приоритет. Ошибка диагностики не завершает её обработку.
pub(super) fn poll(
    primary: impl FnOnce() -> Result<bool>,
    diagnostic: impl FnOnce() -> Result<bool>,
) -> Result<bool> {
    if primary()? {
        return Ok(true);
    }
    match diagnostic() {
        Ok(progress) => Ok(progress),
        Err(_) => {
            eprintln!("Не удалось выполнить фоновую диагностику");
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::maintenance_boundary::sample_policy;
    use super::*;

    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE dev_jobs(state TEXT NOT NULL)")
            .unwrap();
        db
    }

    fn source(id: &str) -> Job {
        serde_json::from_value(json!({
            "id":id,"team":"synthetic-team","rev":1,"state":"merged","stage":"done",
            "iteration":2,"messages":["synthetic-owner-text"],"requirements":["synthetic-requirement"],
            "files":["synthetic-file.rs"],"history":[{"text":"synthetic-history"}],
            "tree":"synthetic-tree","base":"synthetic-base","head":"synthetic-head",
            "pr":null,"merged":"synthetic-commit","feedback":"synthetic-feedback",
            "tests":"synthetic-output","retries":0,"after":0,"setbacks_total":2
        })).unwrap()
    }

    fn trusted(p: &Policy) -> Trusted<'_> {
        Trusted {
            policy: p,
            principal: "maintenance",
            auto_merge: false,
        }
    }

    #[test]
    fn idle_only_deduplicated_non_recursive_and_private() {
        let db = database();
        let idle = Idle::open(&db, 3).unwrap();
        let p = sample_policy();
        let j = source("synthetic-job-id");
        let mut nested = source("synthetic-improvement");
        nested.improvement = Some(
            serde_json::from_value(json!({
                "source":"synthetic-job-id","limit":3,"auto_merge":false,
                "configuration":"synthetic-config","metrics":{}
            }))
            .unwrap(),
        );
        assert!(!idle.schedule(&nested, &trusted(&p)).unwrap());
        db.execute("INSERT INTO dev_jobs VALUES('running')", [])
            .unwrap();
        assert!(!idle.schedule(&j, &trusted(&p)).unwrap());
        db.execute("DELETE FROM dev_jobs", []).unwrap();
        assert!(idle.schedule(&j, &trusted(&p)).unwrap());
        assert!(!idle.schedule(&j, &trusted(&p)).unwrap());
        assert!(!idle.schedule(&source("other"), &trusted(&p)).unwrap());
        let route = Target::Maintenance(trusted(&p));
        db.execute("INSERT INTO dev_jobs VALUES('running')", [])
            .unwrap();
        assert!(idle.diagnose(&route).unwrap().is_none());
        db.execute("DELETE FROM dev_jobs", []).unwrap();
        let (input, result) = idle.diagnose(&route).unwrap().unwrap();
        assert!(matches!(result, Assessment::Skip));
        assert_eq!(
            input,
            json!({"setbacks":2,"file_switches":0,"parts":0,"failed_parts":0})
        );
        assert!(!input.to_string().contains("synthetic"));
        assert!(!idle.schedule(&j, &trusted(&p)).unwrap());
        assert!(idle.diagnose(&route).unwrap().is_none());
        assert!(idle.schedule(&source("other"), &trusted(&p)).unwrap());
    }

    #[test]
    fn pause_quota_and_reverification_preserve_pending_case() {
        let db = database();
        let idle = Idle::open(&db, 0).unwrap();
        let p = sample_policy();
        let route = Target::Maintenance(trusted(&p));
        let j = source("first");
        assert!(!idle.schedule(&j, &trusted(&p)).unwrap());
        idle.set_quota(1).unwrap();
        idle.pause(true).unwrap();
        assert!(!idle.schedule(&j, &trusted(&p)).unwrap());
        idle.pause(false).unwrap();
        assert!(idle.schedule(&j, &trusted(&p)).unwrap());
        idle.pause(true).unwrap();
        assert!(idle.diagnose(&route).unwrap().is_none());
        idle.pause(false).unwrap();
        idle.set_quota(0).unwrap();
        assert!(idle.diagnose(&route).unwrap().is_none());
        idle.set_quota(1).unwrap();
        assert!(idle.diagnose(&Target::Work(&p)).is_err());
        let mut changed = sample_policy();
        changed.base = "other".into();
        assert!(
            idle.diagnose(&Target::Maintenance(trusted(&changed)))
                .is_err()
        );
        changed = sample_policy();
        changed.git_auth = true;
        assert!(
            idle.diagnose(&Target::Maintenance(trusted(&changed)))
                .is_err()
        );
        assert!(idle.diagnose(&route).unwrap().is_some());
        assert!(!idle.schedule(&source("second"), &trusted(&p)).unwrap());
    }

    #[test]
    fn restart_restores_pending_pause_consumption_and_deduplication() {
        let path =
            std::env::temp_dir().join(format!("maintenance-{}.sqlite", uuid::Uuid::new_v4()));
        let p = sample_policy();
        let j = source("restart");
        let route = Target::Maintenance(trusted(&p));
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch("CREATE TABLE dev_jobs(state TEXT NOT NULL)")
                .unwrap();
            let idle = Idle::open(&db, 1).unwrap();
            assert!(idle.schedule(&j, &trusted(&p)).unwrap());
            idle.pause(true).unwrap();
        }
        {
            let db = Connection::open(&path).unwrap();
            let idle = Idle::open(&db, 99).unwrap();
            assert!(idle.diagnose(&route).unwrap().is_none());
            idle.pause(false).unwrap();
            assert!(idle.diagnose(&route).unwrap().is_some());
        }
        {
            let db = Connection::open(&path).unwrap();
            let idle = Idle::open(&db, 99).unwrap();
            assert!(!idle.schedule(&source("next"), &trusted(&p)).unwrap());
            idle.set_quota(1).unwrap();
            assert!(!idle.schedule(&j, &trusted(&p)).unwrap());
            assert!(idle.diagnose(&route).unwrap().is_none());
            assert!(idle.schedule(&source("next"), &trusted(&p)).unwrap());
        }
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn maintenance_failure_does_not_stop_primary_queue() {
        let db = database();
        let idle = Idle::open(&db, 1).unwrap();
        let p = sample_policy();
        assert!(idle.schedule(&source("failure"), &trusted(&p)).unwrap());
        let mut primary_calls = 0;
        for expected in [false, true] {
            let progress = poll(
                || {
                    primary_calls += 1;
                    Ok(primary_calls > 1)
                },
                || {
                    assert!(
                        !expected,
                        "При наличии основной работы диагностика не запускается"
                    );
                    Ok(idle.diagnose(&Target::Work(&p))?.is_some())
                },
            )
            .unwrap();
            assert_eq!(progress, expected);
        }
        assert_eq!(primary_calls, 2);
        assert!(
            idle.diagnose(&Target::Maintenance(trusted(&p)))
                .unwrap()
                .is_some()
        );
        assert!(poll(|| bail!("Ошибка основной очереди"), || Ok(false)).is_err());
    }
}
