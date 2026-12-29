//! Граница доверия и разрешённый вход фоновой диагностики.
use super::*;

// Назначение обслуживания задаётся доверенной конфигурацией, а не рабочей задачей.
pub(super) struct Trusted<'a> {
    pub(super) policy: &'a Policy,
    pub(super) principal: &'a str,
    pub(super) auto_merge: bool,
}

pub(super) enum Target<'a> {
    #[cfg(test)]
    Work(&'a Policy),
    Maintenance(Trusted<'a>),
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Pin {
    identity: String,
    authority: String,
}

impl Trusted<'_> {
    pub(super) fn pin(&self) -> Result<Pin> {
        let p = self.policy;
        ensure!(
            !self.principal.trim().is_empty()
                && !p.repository.trim().is_empty()
                && !p.base.trim().is_empty(),
            "Не определена доверенная цель обслуживания"
        );
        Ok(Pin {
            identity: hash(&json!(["maintenance", p.repository, p.base])),
            // Полная политика включает пути, исключения, проверку и доступ к Git.
            authority: hash(&json!([self.principal, binding(p)?, self.auto_merge])),
        })
    }
}

impl Pin {
    pub(super) fn verify(&self, current: &Target<'_>) -> Result<()> {
        let trusted = match current {
            Target::Maintenance(trusted) => trusted,
            #[cfg(test)]
            Target::Work(policy) => bail!(
                "Рабочая цель {} не является целью обслуживания",
                policy.repository
            ),
        };
        let actual = trusted.pin()?;
        ensure!(
            self.identity == actual.identity,
            "Изменилась цель обслуживания"
        );
        ensure!(
            self.authority == actual.authority,
            "Изменились полномочия обслуживания"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Counters {
    setbacks: u64,
    file_switches: u64,
    parts: u64,
    failed_parts: u64,
}

impl Counters {
    pub(super) fn collect(j: &Job) -> Self {
        Self {
            setbacks: j.setbacks_total.max(j.adaptation.setbacks) as u64,
            file_switches: j.adaptation.switches as u64,
            parts: j.adaptation.parts.len() as u64,
            failed_parts: j.adaptation.failed.len() as u64,
        }
    }

    pub(super) fn model_input(&self) -> Result<V> {
        let input = serde_json::to_value(self)?;
        self.validate(&input)?;
        Ok(input)
    }

    fn validate(&self, input: &V) -> Result<()> {
        // Проверяем не только типы, но и точный набор и значения агрегатов.
        let expected = json!({
            "setbacks": self.setbacks,
            "file_switches": self.file_switches,
            "parts": self.parts,
            "failed_parts": self.failed_parts,
        });
        ensure!(input == &expected, "Недопустимый вход фоновой модели");
        Ok(())
    }
}

#[cfg(test)]
pub(super) fn sample_policy() -> Policy {
    Policy {
        repository: "example/factory".into(),
        base: "main".into(),
        paths: vec!["src/".into()],
        check: vec!["/bin/true".into()],
        git_auth: false,
        merge: None,
        protected: vec![],
        max_iterations: None,
        check_inputs: vec![],
        fix_checks: BTreeMap::new(),
        budget: None,
        exclude: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trusted(p: &Policy) -> Trusted<'_> {
        Trusted {
            policy: p,
            principal: "maintenance",
            auto_merge: false,
        }
    }

    #[test]
    fn same_destination_does_not_transfer_authority() {
        let p = sample_policy();
        let pin = trusted(&p).pin().unwrap();
        let mut work = sample_policy();
        work.git_auth = true;
        work.paths = vec!["src/worker.rs".into()];
        assert_eq!(p.repository, work.repository);
        assert_eq!(p.base, work.base);
        assert!(pin.verify(&Target::Work(&work)).is_err());
        assert!(pin.verify(&Target::Work(&p)).is_err());
        assert!(pin.verify(&Target::Maintenance(trusted(&p))).is_ok());
        assert!(pin.verify(&Target::Maintenance(trusted(&work))).is_err());
    }

    #[test]
    fn persisted_pin_rejects_target_and_permission_changes() {
        let original = sample_policy();
        let bytes = serde_json::to_vec(&trusted(&original).pin().unwrap()).unwrap();
        let pin: Pin = serde_json::from_slice(&bytes).unwrap();
        for change in 0..6 {
            let mut p = sample_policy();
            match change {
                0 => p.repository = "example/other".into(),
                1 => p.base = "other".into(),
                2 => p.paths.push("tests/".into()),
                3 => p.exclude.push("src/private.rs".into()),
                4 => p.check.push("changed".into()),
                _ => p.git_auth = true,
            }
            assert!(pin.verify(&Target::Maintenance(trusted(&p))).is_err());
        }
        let mut changed = trusted(&original);
        changed.auto_merge = true;
        assert!(pin.verify(&Target::Maintenance(changed)).is_err());
        let mut changed = trusted(&original);
        changed.principal = "other";
        assert!(pin.verify(&Target::Maintenance(changed)).is_err());
    }

    #[test]
    fn input_rejects_extra_fields_identifiers_and_substituted_values() {
        let counters = Counters {
            setbacks: 2,
            file_switches: 3,
            parts: 4,
            failed_parts: 1,
        };
        let input = counters.model_input().unwrap();
        assert_eq!(input.as_object().unwrap().len(), 4);
        assert!(input.as_object().unwrap().values().all(V::is_u64));
        for key in [
            "source",
            "job",
            "team",
            "files",
            "messages",
            "history",
            "repository",
        ] {
            let mut bad = input.clone();
            bad[key] = json!("synthetic-marker");
            assert!(counters.validate(&bad).is_err());
            assert!(serde_json::from_value::<Counters>(bad).is_err());
        }
        for value in [
            json!("raw-id"),
            json!(-1),
            json!(5),
            json!({"text":"source"}),
        ] {
            let mut bad = input.clone();
            bad["parts"] = value;
            assert!(counters.validate(&bad).is_err());
        }
    }
}
