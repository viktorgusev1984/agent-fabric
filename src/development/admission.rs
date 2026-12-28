//! Project-owned requirements. A clean PR by itself says nothing about expected CI.
use super::*;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum MergePolicy {
    Manual {},
    Local {},
    Github {
        timeout_seconds: u32,
        required: Vec<Check>,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    name: String,
    app_id: u64,
    #[serde(default)]
    paths: Vec<String>,
}

impl MergePolicy {
    pub(super) fn validate(&self) -> Result<()> {
        if let Self::Github {
            timeout_seconds,
            required,
        } = self
        {
            ensure!(
                (1..=86400).contains(timeout_seconds),
                "Срок CI должен быть от 1 до 86400 секунд"
            );
            ensure!(
                (1..=100).contains(&required.len()),
                "Укажите от 1 до 100 обязательных проверок GitHub"
            );
            let mut seen = HashSet::new();
            for c in required {
                ensure!(
                    c.app_id > 0
                        && !c.name.is_empty()
                        && c.name.len() <= 255
                        && c.name.trim() == c.name
                        && !c.name.chars().any(char::is_control)
                        && seen.insert((&c.name, c.app_id))
                        && c.paths.iter().all(|s| projects::valid_rule(s)),
                    "Проверьте имя, приложение, пути и дубликаты обязательной проверки"
                );
            }
        }
        Ok(())
    }

    pub(super) fn timeout(&self) -> Option<i64> {
        match self {
            Self::Manual {} => None,
            Self::Local {} => Some(1800),
            Self::Github {
                timeout_seconds, ..
            } => Some(i64::from(*timeout_seconds)),
        }
    }

    pub(super) fn checks(&self) -> &[Check] {
        match self {
            Self::Github { required, .. } => required,
            _ => &[],
        }
    }
}

// Don't let a case-only variant bypass a restriction on a case-insensitive volume.
// Grants still require the exact spelling from the project policy.
fn covers(rule: &str, path: &str) -> bool {
    path.eq_ignore_ascii_case(rule)
        || (rule.ends_with('/')
            && path
                .get(..rule.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(rule)))
}

impl Policy {
    pub(super) fn merge_policy(&self) -> &MergePolicy {
        self.merge.as_ref().unwrap_or(&MergePolicy::Manual {})
    }

    pub(super) fn check_writable(&self, path: &str) -> Result<()> {
        ensure!(
            !self.protected.iter().any(|rule| covers(rule, path)),
            "Защищённый файл доступен только для чтения. Предложите изменение владельцу отдельно"
        );
        Ok(())
    }
}

impl Check {
    pub(super) fn applies(&self, paths: &[&str]) -> bool {
        self.paths.is_empty()
            || self
                .paths
                .iter()
                .any(|rule| paths.iter().any(|path| covers(rule, path)))
    }

    pub(super) fn label(&self) -> String {
        format!("{} (GitHub App {})", self.name, self.app_id)
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Decision {
    Ready,
    Wait(String),
    Block(String),
}

pub(super) fn evaluate(head: &str, required: &[&Check], checks: &V, status: &V) -> Decision {
    use Decision::*;
    let Some(runs) = checks["check_runs"].as_array() else {
        return Wait("нет списка проверок GitHub".into());
    };
    if checks["total_count"] != runs.len()
        || status["sha"] != head
        || status["total_count"].as_u64().is_none()
    {
        return Wait("неполный ответ GitHub или статус другой версии".into());
    }
    for check in required {
        let mut matches = runs.iter().filter(|r| {
            r["name"] == check.name && r["app"]["id"] == check.app_id && r["head_sha"] == head
        });
        let Some(run) = matches.next() else {
            return Wait(format!(
                "нет результата {} для текущего коммита",
                check.label()
            ));
        };
        if matches.next().is_some() {
            return Block(format!("несколько результатов {}", check.label()));
        }
        if run["status"] != "completed" {
            return Wait(format!("выполняется {}", check.label()));
        }
        if run["conclusion"] != "success" {
            return Block(format!("{} не подтвердила успех", check.label()));
        }
    }
    // Preserve the veto of other reported failures even for a local-only project.
    if runs.iter().any(|r| {
        r["status"] == "completed"
            && !matches!(
                r["conclusion"].as_str(),
                Some("success" | "skipped" | "neutral")
            )
    }) || matches!(status["state"].as_str(), Some("failure" | "error"))
    {
        return Block("GitHub сообщил об ошибке проверки или статуса".into());
    }
    if runs
        .iter()
        .any(|r| r["status"] != "completed" || r["head_sha"] != head)
        || status["total_count"] != 0 && status["state"] != "success"
        || !matches!(status["state"].as_str(), Some("success" | "pending"))
    {
        return Wait("не все результаты GitHub подтверждены".into());
    }
    Ready
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_clean_pr_before_registration_and_with_untrusted_results() {
        let check = Check {
            name: "build".into(),
            app_id: 12,
            paths: vec!["web/".into()],
        };
        assert!(!check.applies(&["website/file"]));
        assert!(check.applies(&["web/file"]));
        assert!(check.applies(&["WEB/file"]));
        let status = json!({"total_count":0,"state":"pending","sha":"abc"});
        let decide = |runs: Vec<V>| {
            evaluate(
                "abc",
                &[&check],
                &json!({"total_count":runs.len(),"check_runs":runs}),
                &status,
            )
        };
        let success = json!({"head_sha":"abc","name":"build","app":{"id":12},"status":"completed","conclusion":"success"});
        // The old gate accepted all of these completed or empty snapshots.
        for runs in [
            vec![],
            vec![json!({"status":"completed","conclusion":"success"})],
            {
                let mut run = success.clone();
                run["app"]["id"] = json!(13);
                vec![run]
            },
        ] {
            assert_ne!(decide(runs), Decision::Ready);
        }
        for (field, value) in [
            ("head_sha", "old"),
            ("name", "lint"),
            ("status", "queued"),
            ("conclusion", "skipped"),
            ("conclusion", "neutral"),
            ("conclusion", "failure"),
        ] {
            let mut run = success.clone();
            run[field] = json!(value);
            assert_ne!(decide(vec![run]), Decision::Ready);
        }
        assert_ne!(
            decide(vec![success.clone(), success.clone()]),
            Decision::Ready
        );
        assert_eq!(decide(vec![success]), Decision::Ready);
    }
}
