use super::adaptation::Adaptation;
use super::task_graph::{Graph, Node};
use super::task_scheduler::{Scheduler, State};
use super::*;

// Profiles come from the owner's trusted registry. The lead may select part
// numbers only. Existing jobs never acquire a new destination on restart.
pub(super) fn strong_profile() -> Result<Option<V>> {
    role_profile("FABRIC_STRONG_CLIENT")
}

pub(super) fn developer_profile() -> Result<Option<V>> {
    role_profile("FABRIC_DEVELOPER_CLIENT")
}

fn role_profile(key: &str) -> Result<Option<V>> {
    std::env::var_os(key)
        .map(|id| {
            let id = id.to_str().context("Проверьте имя профиля роли")?;
            ensure!(
                !id.is_empty() && id != "http",
                "Нужен именованный профиль CLI"
            );
            harness::select(Some(id))
        })
        .transpose()
}

impl Job {
    pub(super) fn lead_model<'a>(&'a self, t: &'a Team) -> &'a V {
        self.strong.as_ref().unwrap_or(&t.model)
    }
    pub(super) fn developer_model<'a>(&'a self, t: &'a Team, i: usize) -> &'a V {
        if let Some(client) = &self.developer_client {
            client
        } else if self.adaptation.strong_parts.contains(&(i + 1)) {
            self.lead_model(t)
        } else {
            &t.model
        }
    }
}

fn numbers(value: &V, count: usize) -> Result<Vec<usize>> {
    let ids: Vec<usize> = serde_json::from_value(value.clone())?;
    ensure!(
        ids.iter().all(|i| (1..=count).contains(i))
            && ids.iter().collect::<HashSet<_>>().len() == ids.len(),
        "Проверьте номера частей"
    );
    Ok(ids)
}

impl Adaptation {
    pub(super) fn configure(&mut self, plan: &V, strong: bool) -> Result<()> {
        let count = self.parts.len().max(1);
        let selected = if plan["strong_parts"].is_null() {
            vec![]
        } else {
            numbers(&plan["strong_parts"], count)?
        };
        ensure!(
            strong || selected.is_empty(),
            "Усиленный профиль не настроен"
        );
        let dependencies = if plan["depends_on"].is_null() {
            vec![]
        } else {
            let rows = list(&plan["depends_on"])?;
            ensure!(
                !self.parts.is_empty() && rows.len() == count,
                "Укажите зависимости каждой части"
            );
            rows.iter()
                .map(|row| numbers(row, count))
                .collect::<Result<Vec<_>>>()?
        };
        self.depends_on = dependencies;
        self.schedule()?;
        self.strong_parts = selected;
        self.parallel_tests = count > 1 && plan["parallel_tests"] == true;
        Ok(())
    }

    // The pinned Git index owns the file content. Track completion by ID
    // without duplicating source text in SQLite or exposing it to the UI.
    pub(super) fn schedule(&self) -> Result<Option<Scheduler>> {
        if self.parts.is_empty() {
            return Ok(None);
        }
        ensure!(
            self.depends_on.is_empty() || self.parts.len() == self.depends_on.len(),
            "Проверьте зависимости"
        );
        ensure!(
            task_graph::distinct_paths(self.parts.iter().flatten().map(String::as_str)),
            "Области частей пересекаются"
        );
        let nodes = self
            .parts
            .iter()
            .enumerate()
            .map(|(i, files)| Node {
                id: (i + 1).to_string(),
                goal: format!("Часть {}", i + 1),
                assignee: self.role(i),
                depends_on: self
                    .depends_on
                    .get(i)
                    .into_iter()
                    .flatten()
                    .map(ToString::to_string)
                    .collect(),
                inputs: files
                    .iter()
                    .cloned()
                    .map(|file| (file, String::new()))
                    .collect(),
                writes: files.clone(),
            })
            .collect();
        let mut scheduler = Scheduler::new(Graph::new(nodes)?);
        for i in &self.completed {
            let attempt = scheduler
                .attempts
                .get_mut(&(i + 1).to_string())
                .context("Неверная завершённая часть")?;
            attempt.state = State::Accepted(Default::default());
            attempt.number = 1;
        }
        for node in scheduler.graph.nodes() {
            if matches!(scheduler.attempts[&node.id].state, State::Accepted(_)) {
                ensure!(
                    node.depends_on.iter().all(|parent| matches!(
                        scheduler.attempts[parent].state,
                        State::Accepted(_)
                    )),
                    "Не принята зависимость"
                );
            }
        }
        Ok(Some(scheduler))
    }

    // Use primary compiler locations only on complete diagnostics. An unknown
    // path or an unlocated error cannot justify narrowing the next wave.
    pub(super) fn retained_after_check(&self, report: &str) -> Option<Vec<usize>> {
        if self.parts.len() < 2 {
            return None;
        }
        let mut hints = vec![];
        let mut lines = report.lines().map(str::trim);
        while let Some(line) = lines.next() {
            let path = if line.starts_with("error[") {
                re!(r"^--> (.+):[0-9]+:[0-9]+$")
                    .captures(lines.next()?)?
                    .get(1)?
                    .as_str()
            } else if let Some(c) = re!(r"^(.+)\([0-9]+,[0-9]+\): error TS[0-9]+:").captures(line) {
                c.get(1)?.as_str()
            } else if line.starts_with("error: could not compile ") {
                continue;
            } else if line.contains("error:")
                || line.contains("error TS")
                || line.starts_with("failures:")
                || line.contains("FAILED")
            {
                return None;
            } else {
                continue;
            };
            let path = path.strip_prefix("./").unwrap_or(path);
            let index = self
                .parts
                .iter()
                .position(|files| files.iter().any(|f| f == path))?;
            hints.push(json!([index + 1]));
        }
        self.retained(&hints)
    }

    pub(super) fn retained(&self, hints: &[V]) -> Option<Vec<usize>> {
        let mut scheduler = self.schedule().ok()??;
        if hints.is_empty() {
            return None;
        }
        for hint in hints {
            let ids = numbers(hint, self.parts.len()).ok()?;
            if ids.is_empty() {
                return None;
            }
            for id in ids {
                let key = id.to_string();
                if matches!(scheduler.attempts[&key].state, State::Accepted(_)) {
                    scheduler
                        .return_for_rework(&key, "Замечание проверки")
                        .ok()?;
                }
            }
        }
        Some(
            self.completed
                .iter()
                .copied()
                .filter(|i| {
                    matches!(
                        scheduler.attempts[&(i + 1).to_string()].state,
                        State::Accepted(_)
                    )
                })
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dependency_waves_survive_restart_and_targeted_return() -> Result<()> {
        let mut a = Adaptation {
            parts: vec![
                vec!["a".into()],
                vec!["b".into()],
                vec!["c".into()],
                vec!["d".into()],
            ],
            ..Default::default()
        };
        a.configure(
            &json!({"depends_on":[[],[],[1],[3]],"strong_parts":[2]}),
            true,
        )?;
        assert_eq!(a.strong_parts, [2]);
        let ready = |a: &Adaptation| -> Result<Vec<String>> {
            Ok(a.schedule()?
                .unwrap()
                .ready()
                .into_iter()
                .map(|n| n.id.clone())
                .collect())
        };
        assert_eq!(ready(&a)?, ["1", "2"]);
        a.completed = vec![0];
        let mut restored: Adaptation = serde_json::from_value(json!(a))?;
        assert_eq!(ready(&restored)?, ["2", "3"]);
        restored.completed = vec![0, 1, 2, 3];
        assert_eq!(restored.retained(&[json!([1])]), Some(vec![1]));
        assert_eq!(restored.retained(&[json!([3]), json!([2])]), Some(vec![0]));
        assert_eq!(restored.retained(&[json!([3]), V::Null]), None);
        assert_eq!(
            restored.retained_after_check("error[E0001]: example\n  --> ./a:5:4"),
            Some(vec![1])
        );
        assert_eq!(
            restored.retained_after_check("c(5,4): error TS1000: example"),
            Some(vec![0, 1])
        );
        for ambiguous in [
            "failure",
            "error[E0001]: missing location",
            "c(5,4): error TS123: bad\nerror: other",
            "other(1,2): error TS123: bad",
        ] {
            assert_eq!(restored.retained_after_check(ambiguous), None);
        }
        restored.reset();
        assert!(restored.strong_parts.is_empty() && restored.depends_on.is_empty());
        Ok(())
    }
    #[test]
    fn lead_cannot_substitute_profile_or_create_cycles() {
        let mut a = Adaptation {
            parts: vec![vec!["a".into()], vec!["b".into()]],
            ..Default::default()
        };
        for bad in [
            json!({"strong_parts":[3]}),
            json!({"strong_parts":[1,1]}),
            json!({"strong_parts":["other"]}),
            json!({"depends_on":[[2],[1]]}),
            json!({"depends_on":[[0],[]]}),
        ] {
            assert!(a.configure(&bad, true).is_err());
        }
        assert!(a.configure(&json!({"strong_parts":[1]}), false).is_err());
    }
}
