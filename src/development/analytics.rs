//! Numeric operation records are independent of the bounded replay buffer.
//! No instructions, messages, file paths, output or credentials are stored here.
use super::*;
use timeline::Operation;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Profile {
    pub started: Option<String>,
    pub version: Option<String>,
    pub category: String,
    pub through: Option<Stage>,
    pub retries: usize,
    pub incomplete: bool,
}

impl Profile {
    pub fn new(t: &Team, p: &Policy) -> Result<Self> {
        Ok(Self {
            started: Some(now()),
            version: Some(
                hash(&json!([t.model, t.roles, t.setups, t.source, binding(p)?]))[..12].to_string(),
            ),
            category: "general".into(),
            ..Default::default()
        })
    }
}

// Capture the stage at dispatch. A rejection belongs to the original pass.
// Only subsequent work through the rejecting gate counts as rework.
#[derive(Clone, Copy)]
pub(super) struct Meter<'a> {
    factory: &'a Factory,
    job: &'a str,
    stage: Stage,
    guard: budget::Guard,
    generation: Option<u64>,
    rework: bool,
    iteration: usize,
}
impl<'a> Meter<'a> {
    pub fn new(
        factory: &'a Factory,
        job: &'a str,
        stage: Stage,
        through: Option<Stage>,
        iteration: usize,
    ) -> Self {
        Self {
            factory,
            guard: budget::Guard::default(),
            generation: emergency::generation(),
            job,
            stage,
            iteration: iteration + usize::from(stage == Stage::Develop),
            rework: through.is_some_and(|gate| stage <= gate),
        }
    }
    pub(super) fn with_budget(mut self, guard: budget::Guard) -> Self {
        self.guard = guard;
        self
    }
    pub(super) fn native(&self, model: &V) -> bool {
        self.guard.allows_session() && harness::developer::enabled(model)
    }
    pub(super) fn validate_draft(&self, team: &Team, policy: &Policy) -> Result<()> {
        let current = job(&self.factory.db()?, self.job)?;
        ensure!(current.state == "running" && current.stage == self.stage, "Назначение завершено");
        projects::revalidate(team, &current, policy)
    }

    pub(super) fn model<T>(
        &self,
        role: &str,
        call: impl FnOnce() -> Result<V>,
        validate: impl FnOnce(V) -> Result<T>,
    ) -> (Result<T>, Operation) {
        let mut memory = None;
        let (result, mut op) = self.measure(role, "model", || {
            let mut answer = call()?;
            memory = project_memory::extract(&mut answer);
            validate(answer)
        });
        op.memory = memory;
        (result, op)
    }
    pub fn measure<T>(
        &self,
        role: &str,
        name: &str,
        run: impl FnOnce() -> Result<T>,
    ) -> (Result<T>, Operation) {
        self.measure_result(role, name, run, |_| true)
    }

    pub(super) fn check(
        &self,
        role: &str,
        run: impl FnOnce() -> Result<workspace::CheckReport>,
    ) -> (Result<workspace::CheckReport>, Operation) {
        self.measure_result(role, "check", run, |report| report.ok)
    }

    fn check_generation(&self) -> Result<()> {
        if let Some(rev) = self.generation {
            emergency::check_generation(&self.factory.db()?, rev)?;
        }
        Ok(())
    }

    fn measure_result<T>(
        &self,
        role: &str,
        name: &str,
        run: impl FnOnce() -> Result<T>,
        passed: impl FnOnce(&T) -> bool,
    ) -> (Result<T>, Operation) {
        // Parallel assignments execute on different threads from the dispatcher.
        let _scope = self.generation.map(|rev| emergency::enter(self.factory, rev));
        let generation = self.check_generation();
        let rejection = if generation.is_err() { "emergency_stop" } else { "budget" };
        let admission = if let Err(e) = generation {
            Err(e)
        } else if name == "model" {
            self.guard.reserve(self.factory, self.job)
        } else if name != "github" && self.guard.expired() {
            Err(anyhow!("Истёк общий срок задачи"))
        } else {
            Ok(None)
        };
        // Keep the live counters visible until the final sample is committed.
        let draft = name == "check" && self.stage == Stage::Develop;
        let _activity = ((name == "model" || draft) && admission.is_ok())
            .then(|| activity::begin(
                self.job, role, self.stage, self.rework, Some(self.factory.root.join("fabric.db")),
            ));
        if draft && _activity.is_some() {
            activity::report(activity::Phase::Testing);
        }
        let (reservation, (result, mut op)) = match admission {
            Ok(id) => (id, timeline::measure(role, name, run)),
            Err(error) => (None, timeline::measure(role, rejection, || Err(error))),
        };
        if result.as_ref().is_ok_and(|value| !passed(value)) {
            op.failed_check(self.stage);
        }
        op.stage = Some(self.stage);
        op.iteration = Some(self.iteration);
        op.rework = self.rework;
        // A coordinator can lose the revision race or drop its channel while
        // another worker is still running. Record before sending the result.
        let saved = (|| -> Result<()> {
            let db = self.factory.db()?;
            let tx = engine::transaction(&db)?;
            if let Some(id) = reservation {
                ensure!(
                    tx.execute(
                        "DELETE FROM dev_reservations WHERE job=? AND id=?",
                        params![self.job, id]
                    )? == 1,
                    "Резерв утрачен"
                );
            }
            tx.execute(
                "INSERT INTO dev_usage(id,job,doc) VALUES(?,?,?)",
                params![op.id, self.job, serde_json::to_vec(&op.analytics_value())?],
            )?;
            tx.commit()?;
            Ok(())
        })();
        if saved.is_err() {
            // The checkpoint is still a usable fallback for this sample.
            op.id = None;
            eprintln!("Не удалось сохранить отдельное измерение операции");
        }
        (result, op)
    }
}

pub(super) fn report(db: &Connection, j: &Job) -> Result<V> {
    let mut ops = vec![];
    let mut saved = BTreeMap::new();
    let mut stmt =
        db.prepare_cached("SELECT id,seq,doc FROM dev_usage WHERE job=? ORDER BY rowid")?;
    let mut rows = stmt.query([&j.id])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let mut op: V = serde_json::from_slice(&row.get::<_, Vec<u8>>(2)?)?;
        op["seq"] = json!(row.get::<_, Option<u64>>(1)?);
        saved.insert(id, ops.len());
        ops.push(op);
    }
    let mut partial = j.profile.started.is_none() || j.profile.incomplete;
    for frame in &j.timeline {
        for op in &frame.operations {
            if let Some(&index) = op.id.as_ref().and_then(|id| saved.get(id)) {
                // Older meters recorded successful invocation before inspecting
                // the exit status. Only a linked checkpoint can correct it.
                let saved_op = &mut ops[index];
                if saved_op["name"] == "check" && saved_op["seq"] == frame.seq {
                    saved_op["ok"] = json!(op.ok);
                }
                continue;
            }
            partial = true;
            let mut item = op.analytics_value();
            item["iteration"] = json!(frame.iteration);
            item["time"] = json!(frame.time);
            item["seq"] = json!(frame.seq);
            item["stage"] = json!(frame.from.unwrap_or(frame.stage));
            ops.push(item);
        }
    }
    let started = j.profile.started.as_ref().or_else(|| {
        j.timeline
            .front()
            .filter(|e| e.kind == "start")
            .map(|e| &e.time)
    });
    let end = j.timeline.back().map(|e| &e.time);
    Ok(json!({
        "id":j.id,"state":j.state,"rev":j.rev,"started":started,"last":end,
        "category":if j.improvement.is_some(){"improvement"}else{&j.profile.category},
        "version":j.profile.version,"partial":partial,"ops":ops,
        "returns":j.history.iter().filter(|e|e["kind"]=="rework").count(),
        "retries":j.profile.retries,"iterations":j.iteration
    }))
}

pub(crate) fn read(f: &Factory, id: &str, single: bool) -> Result<V> {
    let mut db = f.db()?;
    let tx = db.transaction()?;
    if single {
        return report(&tx, &job(&tx, id)?);
    }
    team(&tx, id)?;
    let mut jobs = vec![];
    let mut stmt=tx.prepare("SELECT doc FROM dev_jobs WHERE team=?1 UNION ALL SELECT doc FROM dev_improvements WHERE team=?1")?;
    let mut rows = stmt.query([id])?;
    while let Some(row) = rows.next()? {
        let j: Job = serde_json::from_slice(&row.get::<_, Vec<u8>>(0)?)?;
        jobs.push(report(&tx, &j)?);
    }
    Ok(json!({"team":id,"jobs":jobs}))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample_job() -> Result<Job> {
        Ok(serde_json::from_value(json!({
            "id":"a","team":"t","state":"running","stage":"plan","tree":"","base":"",
            "head":"","merged":"","feedback":"","tests":"","rev":0,"iteration":0,"retries":0,
            "after":0,"messages":["private request"],"requirements":[],"files":[],"history":[],"pr":null,
            "profile":{"started":now()}
        }))?)
    }

    #[test]
    fn failed_check_is_failed_before_checkpoint_and_in_legacy_reports() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let db = f.db()?;
        db.execute("INSERT INTO dev_teams(id,doc) VALUES('t',?)", [b"{}".as_slice()])?;
        let mut j = sample_job()?;
        j.stage = Stage::Check;
        j.save(&db)?;
        let meter = Meter::new(&f, "a", Stage::Check, None, 1);
        for passed in [false, true] {
            let (result, op) = meter.check("check#project", || Ok(workspace::CheckReport {
                ok: passed, summary: "private".into(), complete: true,
            }));
            assert_eq!(result?.ok, passed);
            assert_eq!(op.ok, passed);
            let detached = report(&db, &j)?;
            let row = detached["ops"].as_array().unwrap().last().unwrap();
            assert_eq!(row["ok"], passed);
            assert_eq!(row["error"].is_string(), !passed);
            assert!(row["seq"].is_null());
            j.pending_operations.push(op);
            j.save(&db)?;
        }
        // Simulate an older process which wrote ok=true even for exit code 1.
        let mut legacy = j.timeline[1].operations[0].analytics_value();
        legacy["ok"] = json!(true);
        db.execute("UPDATE dev_usage SET doc=? WHERE seq=2", [serde_json::to_vec(&legacy)?])?;
        let report = read(&f, "a", true)?;
        assert_eq!(report["ops"][0]["ok"], false);
        assert_eq!(report["ops"][1]["ok"], true);
        assert_eq!(report["ops"].as_array().unwrap().len(), 2);
        assert!(!report.to_string().contains("private"));
        Ok(())
    }

    #[test]
    fn report_survives_replay_eviction_restart_and_revision_conflicts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let db = f.db()?;
        let mut j = sample_job()?;
        db.execute(
            "INSERT INTO dev_teams(id,doc) VALUES('t',?)",
            [b"{}".as_slice()],
        )?;
        j.save(&db)?;
        let meter = Meter::new(&f, "a", Stage::Plan, None, 0);
        let (_,op)=meter.measure("lead","model",||{
            overview::provider_usage(&json!({"usage":{"prompt_tokens":12,"completion_tokens":4,"prompt_tokens_details":{"cached_tokens":3}}}),1);
            Ok("private response")
        });
        j.pending_operations.push(op);
        // A failed CAS must leave no committed measurement in historical views.
        db.execute("UPDATE dev_jobs SET rev=2", [])?;
        assert!(j.save(&db).is_err());
        assert!(report(&db, &j)?["ops"][0]["seq"].is_null());
        db.execute("UPDATE dev_jobs SET rev=1", [])?;
        j.save(&db)?;
        assert_eq!(report(&db, &j)?["ops"].as_array().unwrap().len(), 1);
        let tx = engine::transaction(&db)?;
        for i in 1..=600 {
            j.iteration = i;
            j.save(&tx)?;
        }
        tx.commit()?;
        assert_eq!(j.timeline.len(), timeline::WINDOW);
        assert!(j.timeline.front().unwrap().seq > 2);
        drop(db);
        let resumed = Factory::open(dir.path().into())?;
        let result = read(&resumed, "a", true)?;
        assert_eq!(result["ops"][0]["seq"], 2);
        assert_eq!(result["ops"][0]["tokens"], 16);
        assert_eq!(result["ops"][0]["cached_tokens"], 3);
        assert_eq!(result["ops"].as_array().unwrap().len(), 1);
        assert!(!result.to_string().contains("private"));
        Ok(())
    }

    #[test]
    fn cli_cache_is_included_and_incomplete_batches_do_not_invent_zeroes() {
        for (result, expected) in [
            (
                json!({"type":"result","usage":{"input_tokens":5045,"cache_read_input_tokens":0,"output_tokens":41,"total_tokens":5086}}),
                (Some(5045), Some(0), Some(41)),
            ),
            (
                json!({"type":"result","usage":{"input_tokens":10,"cache_read_input_tokens":6,"output_tokens":3}}),
                (Some(10), Some(6), Some(3)),
            ),
            (
                json!({"type":"result","usage":{"input_tokens":10,"output_tokens":3}}),
                (Some(10), None, Some(3)),
            ),
            (
                json!({"type":"result","usage":{"input_tokens":10,"cache_read_input_tokens":11,"output_tokens":3}}),
                (Some(10), None, Some(3)),
            ),
            (
                json!({"usage":{"input_tokens":10,"cached_input_tokens":9,"output_tokens":5}}),
                (Some(10), Some(9), Some(5)),
            ),
            (
                json!({"stats":{"models":{"a":{"tokens":{"prompt":4,"cached":1,"candidates":2}},"b":{"tokens":{"prompt":8,"candidates":0}}}}}),
                (Some(12), None, Some(2)),
            ),
            (json!({"usage":{"total_tokens":43}}), (None, None, None)),
            (
                json!({"usage":{"input_tokens":1,"cached_input_tokens":7,"output_tokens":0}}),
                (Some(1), None, Some(0)),
            ),
        ] {
            let (_, op) = timeline::measure("lead", "model", || {
                harness::report_usage(&result, 1);
                Ok(())
            });
            let v = json!(op);
            assert_eq!(
                (
                    v["input_tokens"].as_u64(),
                    v["cached_tokens"].as_u64(),
                    v["output_tokens"].as_u64()
                ),
                expected
            );
        }
    }
}
