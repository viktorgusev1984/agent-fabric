//! Opt-in maintenance of the factory itself. Never copy a source job's text.
use super::*;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    team: String,
    files: Vec<String>,
    #[serde(default)]
    auto_merge: bool,
    #[serde(default)]
    check: Option<Vec<String>>,
}
#[derive(Deserialize, Serialize)]
pub(super) struct Signal {
    pub source: String,
    pub limit: usize,
    pub auto_merge: bool,
    configuration: String,
    metrics: V,
}
fn settings(t: &Team, p: &Policy) -> Result<Settings> {
    let file =
        std::env::var_os("FABRIC_MAINTENANCE_FILE").context("Фоновые улучшения отключены")?;
    let s: Settings = serde_json::from_str(&read_limited(fs::File::open(file)?, 65536)?)?;
    ensure!(
        s.team == t.id && t.repository == p.repository && t.base == p.base,
        "Другая фабрика"
    );
    ensure!(
        (1..=8).contains(&s.files.len())
            && s.files.iter().all(|file| {
                workspace::valid(file)
                    && p.check_writable(file).is_ok()
                    && (file.ends_with(".rs") || file.ends_with(".ts"))
                    && p.paths
                        .iter()
                        .any(|a| file == a || a.ends_with('/') && file.starts_with(a))
            }),
        "Проверьте границы фоновых правок"
    );
    if let Some(check) = &s.check {
        ensure!(
            check.first().is_some_and(|s| Path::new(s).is_absolute()),
            "Нужна абсолютная команда проверки"
        );
    }
    Ok(s)
}
impl Signal {
    pub fn restrict(&self, t: &Team, p: &mut Policy) -> Result<()> {
        let s = settings(t, p)?;
        ensure!(
            hash(&json!([s, t])) == self.configuration,
            "Изменились настройки фоновой задачи"
        );
        p.paths = s.files;
        if let Some(check) = s.check {
            p.check = check;
        }
        Ok(())
    }
}
pub(super) fn schedule(f: &Factory, db: &Connection, t: &Team, j: &Job) -> Result<()> {
    let setbacks = j.setbacks_total.max(j.adaptation.setbacks);
    if j.improvement.is_some()
        || std::env::var_os("FABRIC_MAINTENANCE_FILE").is_none()
        || (setbacks < 2 && j.adaptation.switches < 3)
    {
        return Ok(());
    }
    let duplicate = db
        .prepare(
            "SELECT 1 FROM dev_improvements WHERE source=?
         OR (team=? AND (state IN ('running','paused') OR created>?))",
        )?
        .exists(params![j.id, t.id, Utc::now().timestamp() - 3600])?;
    if duplicate {
        return Ok(());
    }
    projects::resolve(t, j)?;
    let p = policy()?;
    let s = settings(t, &p)?;
    let metrics = maintenance_boundary::Counters::collect(j).model_input()?;
    let mut next = Job::new(f, t, &p, "Анализ повторных затруднений".into())?;
    next.adaptation = Default::default();
    next.improvement = Some(Signal {
        source: j.id.clone(),
        configuration: hash(&json!([s, t])),
        metrics,
        limit: 3,
        auto_merge: s.auto_merge,
    });
    next.stage = Stage::Assess;
    next.log(
        "system",
        &format!(
            "Фоновая оценка. Затруднений — {}, переключений — {}.",
            setbacks, j.adaptation.switches
        ),
    );
    next.save(db)
}

pub(super) fn assess(t: &Team, j: &mut Job, w: &Workspace, meter: analytics::Meter) -> Result<()> {
    let signal = j.improvement.as_ref().context("Нет сигнала")?;
    let files = w.read(&w.policy.paths)?;
    ensure!(
        files.values().all(|v| !v.is_empty()),
        "Нужны существующие исходники фабрики"
    );
    let (answer, op) = meter.measure("lead", "model", || {
        cycle::ask(
            j.lead_model(t),
            r#"As lead, assess the development factory's own implementation after repeated setbacks. The metrics alone do not prove a bug. Inspect the supplied source for one concrete, small reliability improvement related to those symptoms (for instance actionable diagnostics for rework, missing retry context or incorrect state tracking). Do not solve the original user's task. Preserve all safeguards, limits, approvals, and required tests. Never change permissions, commands, delivery, or credentials. If there is no supported improvement return {"improve":false,"reason":"..."}. Otherwise return {"improve":true,"reason":"evidence in code","objective":"one specific, independently testable change to existing code, include paths and constraints"}."#,
            &json!({"specialist":"lead","metrics":signal.metrics,"factory_source":files}),
        )
    });
    j.pending_operations.push(op);
    let decision = answer?;
    let reason = text(&decision["reason"])?;
    ensure!(!reason.trim().is_empty(), "Нужно основание решения");
    if decision["improve"] == false {
        j.stage = Stage::Done;
        j.state = "skipped".into();
    } else {
        ensure!(decision["improve"] == true, "Нужно решение руководителя");
        let objective = message(&json!({"message":decision["objective"]}))?;
        j.messages=vec![objective.clone(),"Сохрани все ограничения, права, проверки, лимиты и правила публикации. Меняй только существующий код фабрики.".into()];
        j.stage = Stage::Plan;
        j.log("lead", &objective);
    }
    j.log("lead", reason);
    Ok(())
}

pub(crate) fn control(f: &Factory, action: &str, amount: Option<u32>) -> Result<V> {
    let db = f.db()?;
    let idle = maintenance_idle::Idle::open(&db, 0)?;
    match action {
        "status" => (),
        "pause" | "resume" => idle.pause(action == "pause")?,
        "quota" => idle.set_quota(amount.context("Нужно число проверок")?)?,
        _ => bail!("Неизвестная команда диагностики"),
    }
    let (paused, remaining, cases, pending) = db.query_row(
        "SELECT paused,remaining,(SELECT count(*) FROM maintenance_idle_cases),
          (SELECT count(*) FROM maintenance_idle_cases WHERE outcome IS NULL)
          FROM maintenance_idle_control WHERE id=1",
        [],
        |r| {
            Ok((
                r.get::<_, bool>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, u64>(2)?,
                r.get::<_, u64>(3)?,
            ))
        },
    )?;
    let last=db.query_row("SELECT outcome FROM maintenance_idle_cases WHERE outcome IS NOT NULL ORDER BY rowid DESC LIMIT 1",[],|r|r.get::<_,Vec<u8>>(0)).optional()?;
    Ok(
        json!({"paused":paused,"remaining":remaining,"cases":cases,"pending":pending,
        "last":last.map(|raw|serde_json::from_slice::<V>(&raw)).transpose()?}),
    )
}

pub(super) fn diagnose_idle(f: &Factory) -> Result<bool> {
    use maintenance_boundary::{Target, Trusted};
    let Some(file) = std::env::var_os("FABRIC_MAINTENANCE_FILE") else {
        return Ok(false);
    };
    let db = f.db()?;
    // The local owner explicitly grants diagnostic quota. Normal polling must
    // never acquire a write lock simply to find out diagnostics are disabled.
    if emergency::read(&db)?.blocked || !db
        .prepare("SELECT 1 FROM sqlite_master WHERE name='maintenance_idle_control'")?
        .exists([])?
        || !maintenance_idle::Idle::available(&db)?
    {
        return Ok(false);
    }
    let s: Settings = serde_json::from_str(&read_limited(fs::File::open(file)?, 65536)?)?;
    let t = team(&db, &s.team)?;
    let p = policy()?;
    let config = settings(&t, &p)?;
    let principal = hash(&json!([t, config]));
    let trusted = Trusted {
        policy: &p,
        principal: &principal,
        auto_merge: config.auto_merge,
    };
    let idle = maintenance_idle::Idle::open(&db, 0)?;
    if !db
        .prepare("SELECT 1 FROM maintenance_idle_cases WHERE outcome IS NULL")?
        .exists([])?
    {
        let mut stmt=db.prepare("SELECT id FROM dev_jobs WHERE team=? AND state IN ('merged','stopped','paused') ORDER BY rowid DESC LIMIT 100")?;
        for id in stmt.query_map([&s.team], |r| r.get::<_, String>(0))? {
            let id = id?;
            if !idle.recorded(&id)? && idle.schedule(&job(&db, &id)?, &trusted)? {
                break;
            }
        }
    }
    Ok(idle.diagnose(&Target::Maintenance(trusted))?.is_some())
}
