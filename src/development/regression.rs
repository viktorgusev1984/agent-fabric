//! An owner-selected, immutable oracle for explicitly classified fixes.
//! Only values matched against the trusted configuration can enter history.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Method {
    Paired,
    Independent,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Suite {
    method: Method,
    runner: String,
    sha256: String,
    inputs: String,
    cases: Vec<Case>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    criterion: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<String>,
    after: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    inputs: String,
    observations: BTreeMap<String, String>,
}

impl Suite {
    pub(super) fn validate(&self, id: &str) -> Result<()> {
        let name = re!(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$");
        let sha = re!(r"^[0-9a-f]{64}$");
        ensure!(
            name.is_match(id)
                && Path::new(&self.runner).is_absolute()
                && sha.is_match(&self.sha256)
                && sha.is_match(&self.inputs)
                && (1..=24).contains(&self.cases.len()),
            "Проверьте имя, команду, контрольные суммы и состав проверки исправления"
        );
        let mut ids = HashSet::new();
        let mut criteria = HashSet::new();
        for c in &self.cases {
            ensure!(
                name.is_match(&c.id)
                    && ids.insert(&c.id)
                    && !c.criterion.trim().is_empty()
                    && c.criterion.len() <= 1024
                    && criteria.insert(c.criterion.trim())
                    && name.is_match(&c.after)
                    && match (&c.before, self.method) {
                        (Some(b), Method::Paired) => name.is_match(b) && b != &c.after,
                        (None, Method::Independent) => true,
                        _ => false,
                    },
                "Для каждого критерия задайте отдельный случай и ожидаемый результат"
            );
        }
        outbound::check(&json!(self.cases))
    }

    pub(super) fn verify_runner(&self) -> Result<()> {
        const LIMIT: u64 = 16 * 1024 * 1024;
        let file = fs::File::open(&self.runner).context("Проверяющая программа недоступна")?;
        ensure!(file.metadata()?.is_file(), "Нужен обычный файл проверки");
        let mut bytes = vec![];
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= LIMIT && digest(bytes) == self.sha256,
            "Версия проверяющей программы не совпадает с настройками проекта"
        );
        Ok(())
    }

    pub(super) fn criteria(&self) -> Vec<&str> {
        self.cases.iter().map(|c| c.criterion.as_str()).collect()
    }

    pub(super) fn check_outbound(&self, w: &Workspace) -> Result<()> {
        w.safe(&json!(self.cases).to_string())
    }

    pub(super) fn public(&self) -> V {
        json!({"method":self.method, "criteria":self.criteria()})
    }

    fn evaluate(&self, code: Option<i32>, output: &str, baseline: bool) -> Result<Vec<String>> {
        if baseline {
            ensure!(
                code != Some(0),
                "Тест прошёл на исходной версии. Дефект не воспроизведён"
            );
        }
        ensure!(
            matches!(code, Some(0 | 1)) && output.len() <= 16384,
            "Проверка прервана или завершилась ошибкой запуска"
        );
        let report: Report = parse(output)
            .and_then(|v| Ok(serde_json::from_value(v)?))
            .map_err(|_| anyhow!("Нет корректного отчёта о наблюдаемом поведении"))?;
        ensure!(
            report.inputs == self.inputs,
            "Изменились данные или зависимости проверки"
        );
        ensure!(
            report.observations.len() == self.cases.len(),
            "Неполный набор наблюдений"
        );
        let mut failures = Vec::new();
        for case in &self.cases {
            let actual = report
                .observations
                .get(&case.id)
                .context("Нет результата по критерию")?;
            let old = case.before.as_ref() == Some(actual);
            ensure!(
                if baseline {
                    old
                } else {
                    old || actual == &case.after
                },
                "Другая причина отказа · {}",
                case.id
            );
            if old {
                failures.push(case.id.clone());
            }
        }
        ensure!(
            code == Some(if failures.is_empty() { 0 } else { 1 }),
            "Статус теста расходится с наблюдениями"
        );
        Ok(failures)
    }

    fn evidence(&self, j: &Job) -> V {
        json!({"check":j.fix_check, "method":self.method, "base":j.base, "tree":j.tree,
            "iteration":j.iteration, "runner_sha256":self.sha256, "inputs":self.inputs,
            "cases":self.cases, "repetitions":2})
    }
}

pub(super) fn selected<'a>(j: &Job, p: &'a Policy) -> Result<Option<&'a Suite>> {
    j.fix_check
        .as_ref()
        .map(|id| {
            p.fix_checks
                .get(id)
                .context("Выбранная проверка недоступна")
        })
        .transpose()
}

pub(super) fn verify(j: &Job, suite: &Suite) -> Result<()> {
    suite.verify_runner()?;
    ensure!(
        j.requirements == suite.criteria()
            && j.history.iter().rev().find_map(|e| e.get("evidence")) == Some(&suite.evidence(j)),
        "Для текущей версии нет подтверждения исправления"
    );
    Ok(())
}

pub(super) fn check(
    t: &Team,
    j: &mut Job,
    w: &Workspace,
    suite: &Suite,
    db: &Connection,
    meter: analytics::Meter,
) -> Result<()> {
    ensure!(
        j.requirements == suite.criteria(),
        "Изменились критерии проверки"
    );
    j.workers
        .get_mut("check")
        .and_then(V::as_array_mut)
        .context("Нет этапа проверки")?
        .push(V::Null);
    let mut previous = None;
    for round in 1..=2 {
        for baseline in [true, false] {
            if baseline && suite.method == Method::Independent {
                continue;
            }
            let phase = if baseline {
                "Исходная версия"
            } else {
                "Версия с правкой"
            };
            let title = format!("{phase} · прогон {round}");
            j.workers.get_mut("check").context("Нет этапа проверки")?[2] =
                json!({"key":"check#regression","title":title,"status":"running"});
            j.save(db)?;
            projects::revalidate(t, j, w.policy)?;
            let revision = if baseline { &j.base } else { &j.tree };
            let (result, op) = meter.measure("check#regression", "check", || {
                suite.verify_runner()?;
                let (code, raw) = w.probe(revision, &suite.runner)?;
                suite.verify_runner()?;
                let failures = suite.evaluate(code, &raw, baseline)?;
                if !baseline {
                    ensure!(
                        previous.as_ref().is_none_or(|value| value == &failures),
                        "Нестабильный результат"
                    );
                    previous = Some(failures);
                }
                Ok(())
            });
            j.pending_operations.push(op);
            let worker = &mut j.workers.get_mut("check").unwrap()[2];
            if let Err(error) = result {
                worker["status"] = json!("failed");
                j.state = "paused".into();
                j.log("tester", &format!("{title}. {error}. Проверьте условия или согласуйте отдельную независимую проверку для новой задачи."));
                return Ok(());
            }
            worker["status"] = json!("passed");
        }
    }
    projects::revalidate(t, j, w.policy)?;
    let failures = previous.context("Нет проверки исправленной версии")?;
    if !failures.is_empty() {
        j.rework(
            "tester",
            &format!(
                "Проверка дважды подтвердила исходную ошибку после правки · {}",
                failures.join(", ")
            ),
        );
        return Ok(());
    }
    let summary = suite
        .cases
        .iter()
        .map(|c| {
            let before = c
                .before
                .as_ref()
                .map(|v| format!("{v} → "))
                .unwrap_or_default();
            format!("• {} · {} · {before}{}", c.id, c.criterion, c.after)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let label = match suite.method {
        Method::Paired => "Ошибка воспроизведена и исправлена",
        Method::Independent => "Независимая проверка пройдена",
    };
    j.log(
        "tester",
        &format!(
            "{label} · два прогона · {} → {}\n{summary}",
            &j.base[..8],
            &j.tree[..8]
        ),
    );
    j.history.last_mut().unwrap()["evidence"] = suite.evidence(j);
    j.stage = Stage::Test;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suite() -> Suite {
        serde_json::from_value(json!({
            "method":"paired","runner":"/bin/false","sha256":"a".repeat(64),"inputs":"b".repeat(64),
            "cases":[
                {"id":"count","criterion":"Show zero","before":"missing","after":"0"},
                {"id":"unit","criterion":"Show unit","before":"absent","after":"items"}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn exact_reports_only() -> Result<()> {
        let s = suite();
        let before = json!({"inputs":s.inputs,"observations":{"count":"missing","unit":"absent"}});
        let after = json!({"inputs":s.inputs,"observations":{"count":"0","unit":"items"}});
        assert_eq!(
            s.evaluate(Some(1), &before.to_string(), true)?,
            ["count", "unit"]
        );
        assert!(s.evaluate(Some(0), &after.to_string(), false)?.is_empty());
        assert_eq!(
            s.evaluate(Some(1), &before.to_string(), false)?,
            ["count", "unit"]
        );
        for code in [None, Some(0), Some(2), Some(127)] {
            assert!(s.evaluate(code, &before.to_string(), true).is_err());
        }
        assert!(s.evaluate(Some(1), &after.to_string(), true).is_err());
        assert!(s.evaluate(Some(0), &before.to_string(), false).is_err());
        for changes in [
            json!({"inputs":"c".repeat(64)}),
            json!({"observations":{"count":"missing"}}),
            json!({"observations":{"count":"missing","unit":"other"}}),
            json!({"observations":{"count":"missing","unit":"absent","extra":"error"}}),
            json!({"error":"build failed"}),
        ] {
            let mut bad = before.clone();
            bad.as_object_mut()
                .unwrap()
                .extend(changes.as_object().unwrap().clone());
            assert!(s.evaluate(Some(1), &bad.to_string(), true).is_err());
        }
        let duplicate = before
            .to_string()
            .replace("\"missing\"", "\"wrong\",\"count\":\"missing\"");
        assert!(s.evaluate(Some(1), &duplicate, true).is_err());
        Ok(())
    }

    #[test]
    fn rejects_ambiguous_or_unpinned_contracts() -> Result<()> {
        let s = suite();
        s.validate("catalog")?;
        for change in ["command", "digest", "id", "criterion", "equal", "method"] {
            let mut bad = s.clone();
            match change {
                "command" => bad.runner = "relative".into(),
                "digest" => bad.inputs.clear(),
                "id" => bad.cases[0].id = "unit".into(),
                "criterion" => bad.cases[1].criterion = "Show zero".into(),
                "equal" => bad.cases[0].after = "missing".into(),
                _ => bad.method = Method::Independent,
            }
            assert!(bad.validate("catalog").is_err(), "{change}");
        }
        Ok(())
    }

    #[test]
    fn evidence_is_bound_to_the_reviewed_version_and_criteria() -> Result<()> {
        let mut s = suite();
        let runner = tempfile::NamedTempFile::new()?;
        s.runner = runner.path().to_str().unwrap().into();
        s.sha256 = digest(b"");
        let mut job: Job = serde_json::from_value(json!({
            "id":"test","team":"team","state":"running","stage":"test","tree":"tree","base":"base",
            "head":"","merged":"","feedback":"","tests":"","rev":0,"iteration":1,"retries":0,"after":0,
            "messages":[],"requirements":s.criteria(),"files":[],"history":[],"pr":null,"fix_check":"catalog"
        }))?;
        assert!(verify(&job, &s).is_err());
        job.history.push(json!({"evidence":s.evidence(&job)}));
        verify(&job, &s)?;
        for (field, value) in [
            ("base", json!("new")),
            ("tree", json!("other")),
            ("requirements", json!(["other"])),
            ("iteration", json!(2)),
            ("fix_check", json!("other")),
        ] {
            let mut updated = json!(job);
            updated[field] = value;
            assert!(verify(&serde_json::from_value(updated)?, &s).is_err());
        }
        fs::write(runner.path(), "changed")?;
        assert!(verify(&job, &s).is_err());
        Ok(())
    }
}
