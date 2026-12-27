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
    let p = policy()?;
    ensure!(binding(&p)? == j.policy, "Изменились настройки проекта");
    let s = settings(t, &p)?;
    let review_returns = j
        .history
        .iter()
        .filter(|e| {
            e["role"] != "system"
                && e["role"] != "owner"
                && e["text"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("На доработку."))
        })
        .count();
    let metrics = json!({
        "setbacks":setbacks,
        "file_switches":j.adaptation.switches,
        "parts":j.adaptation.parts.len(),
        "failed_parts":j.adaptation.failed.len(),
        "review_returns":review_returns
    });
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
