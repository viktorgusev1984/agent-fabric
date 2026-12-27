use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct OwnerId(pub(super) String);
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct FactoryId(pub(super) String);
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct ProjectId(pub(super) String);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Scope {
    owner: OwnerId,
    factory: FactoryId,
    project: ProjectId,
}

impl Scope {
    // Не восстанавливаем отсутствующие идентификаторы по путям или текущему проекту.
    pub(super) fn new(owner: OwnerId, factory: FactoryId, project: ProjectId) -> Option<Self> {
        if [&owner.0, &factory.0, &project.0]
            .iter()
            .any(|id| id.trim().is_empty() || id.trim() != id.as_str())
        {
            return None;
        }
        Some(Self {
            owner,
            factory,
            project,
        })
    }

    pub(super) fn owns(&self, actor: &OwnerId) -> bool {
        &self.owner == actor
    }

    pub(super) fn partition<'a>(&self, observations: &'a [Observation]) -> Result<Samples<'a>> {
        let mut samples = Samples::default();
        let mut seen = BTreeSet::new();
        for observation in observations {
            if observation.scope.as_ref() != Some(self) {
                continue;
            }
            ensure!(
                seen.insert(observation.job),
                "Повтор наблюдения одной задачи"
            );
            let files = &observation.files;
            ensure!(
                !files.is_empty()
                    && files.iter().all(|path| !path.trim().is_empty())
                    && files.iter().collect::<BTreeSet<_>>().len() == files.len(),
                "Некорректный набор файлов наблюдения"
            );
            // Постоянный идентификатор задачи определяет выборку до анализа исходов.
            // Повторная оценка и изменение порядка данных не меняют принадлежность.
            if observation.job.is_multiple_of(4) {
                samples.holdout.push(observation);
            } else {
                samples.training.push(observation);
            }
        }
        Ok(samples)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Outcome {
    pub(super) success: bool,
    pub(super) cost: u32,
}

#[derive(Clone, Debug)]
pub(super) struct Observation {
    // None означает старую историю без однозначной привязки всех трёх измерений.
    pub(super) scope: Option<Scope>,
    pub(super) job: u64,
    pub(super) files: Vec<String>,
    pub(super) confirmed_adaptation: bool,
    pub(super) solo: Outcome,
    pub(super) split: Outcome,
}

#[derive(Default)]
pub(super) struct Samples<'a> {
    pub(super) training: Vec<&'a Observation>,
    pub(super) holdout: Vec<&'a Observation>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(owner: &str, factory: &str, project: &str) -> Option<Scope> {
        Scope::new(
            OwnerId(owner.into()),
            FactoryId(factory.into()),
            ProjectId(project.into()),
        )
    }

    #[test]
    fn scope_and_stable_disjoint_samples() -> Result<()> {
        let target = scope("owner", "factory", "a").unwrap();
        let sample = |job, scope| Observation {
            scope,
            job,
            files: vec!["same.rs".into(), "test.rs".into()],
            confirmed_adaptation: true,
            solo: Outcome {
                success: true,
                cost: 20,
            },
            split: Outcome {
                success: true,
                cost: 10,
            },
        };
        let mut rows = vec![
            sample(1, Some(target.clone())),
            sample(4, Some(target.clone())),
            sample(8, Some(target.clone())),
            sample(1, scope("owner", "factory", "b")),
            sample(2, scope("other", "factory", "a")),
            sample(3, scope("owner", "other", "a")),
            sample(5, scope("owner", "factory", "")),
            sample(6, None),
        ];
        assert!(scope("", "factory", "a").is_none());
        assert!(scope("owner", " ", "a").is_none());
        assert!(scope("owner", "factory", "").is_none());
        for _ in 0..2 {
            let samples = target.partition(&rows)?;
            let train: BTreeSet<_> = samples.training.iter().map(|r| r.job).collect();
            let control: BTreeSet<_> = samples.holdout.iter().map(|r| r.job).collect();
            assert_eq!(train, BTreeSet::from([1]));
            assert_eq!(control, BTreeSet::from([4, 8]));
            assert!(train.is_disjoint(&control));
            rows.reverse();
        }
        rows.push(rows[0].clone());
        assert!(target.partition(&rows).is_err());
        Ok(())
    }
}
