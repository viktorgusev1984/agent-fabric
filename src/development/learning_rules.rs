#[cfg(test)]
use super::learning_eval::Plan;
use super::learning_eval::{self, Evidence, Rule, Verdict};
use super::learning_scope::{Observation, OwnerId, Scope};
use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Transition {
    Activate { evaluation: usize },
    Rollback { target: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Event {
    Evaluation {
        base: usize,
        evidence: Evidence,
    },
    Version {
        previous: usize,
        transition: Transition,
        rule: Rule,
    },
    Paused(bool),
}

// Номер версии — ревизия соответствующего перехода в журнале области.
// Нулевая версия означает исходное правило без накопленных предпочтений.
fn active(events: &[Event]) -> (usize, Rule) {
    events
        .iter()
        .enumerate()
        .rev()
        .find_map(|(index, event)| match event {
            Event::Version { rule, .. } => Some((index + 1, rule.clone())),
            _ => None,
        })
        .unwrap_or_default()
}

fn paused(events: &[Event]) -> bool {
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            Event::Paused(value) => Some(*value),
            _ => None,
        })
        .unwrap_or(false)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Snapshot {
    scope: Scope,
    version: usize,
    rule: Rule,
}

impl Snapshot {
    pub(super) fn version(&self) -> usize {
        self.version
    }

    pub(super) fn paths(&self) -> Vec<String> {
        self.rule.split_paths.iter().cloned().collect()
    }
    #[cfg(test)]
    pub(super) fn plan(&self, scope: &Scope, files: &[String]) -> Result<Plan> {
        ensure!(&self.scope == scope, "Снимок принадлежит другой области");
        Ok(self.rule.plan(files))
    }
}

// Отдельное хранилище: создаётся только при явном открытии этой подсистемы.
// Рабочий цикл, таблицы задач и действующий механизм адаптации не затрагиваются.
pub(super) struct Rules<'a> {
    db: &'a Connection,
    scope: Scope,
    key: Vec<u8>,
}

impl<'a> Rules<'a> {
    pub(super) fn open(db: &'a Connection, scope: Scope) -> Result<Self> {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS learning_events(
                scope BLOB NOT NULL,
                rev INTEGER NOT NULL CHECK(rev > 0),
                doc BLOB NOT NULL,
                PRIMARY KEY(scope, rev)
            );",
        )?;
        let key = serde_json::to_vec(&scope)?;
        Ok(Self { db, scope, key })
    }

    pub(super) fn history(&self) -> Result<Vec<Event>> {
        let mut statement = self
            .db
            .prepare("SELECT rev,doc FROM learning_events WHERE scope=? ORDER BY rev")?;
        let rows = statement.query_map([&self.key], |row| {
            Ok((row.get::<_, usize>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?;
        let mut events = Vec::new();
        for row in rows {
            let (revision, doc) = row?;
            ensure!(
                revision == events.len() + 1,
                "Нарушен порядок ревизий обучения"
            );
            events.push(serde_json::from_slice(&doc)?);
        }
        Ok(events)
    }

    pub(super) fn provenance(&self, mut version: usize) -> Result<(usize, Vec<u64>)> {
        let events = self.history()?;
        while version != 0 {
            let Some(Event::Version { transition, .. }) = events.get(version - 1) else {
                bail!("Нет версии правила");
            };
            match *transition {
                Transition::Rollback { target } if target < version => version = target,
                Transition::Activate { evaluation } if evaluation > 0 && evaluation < version => {
                    let Some(Event::Evaluation { evidence, .. }) = events.get(evaluation - 1) else {
                        bail!("Нет оценки правила");
                    };
                    return Ok((evaluation, evidence.contributors.clone()));
                }
                _ => bail!("Нарушена история правила"),
            }
        }
        Ok((0, Vec::new()))
    }

    pub(super) fn snapshot(&self) -> Result<Snapshot> {
        let (version, rule) = active(&self.history()?);
        Ok(Snapshot {
            scope: self.scope.clone(),
            version,
            rule,
        })
    }

    pub(super) fn is_paused(&self) -> Result<bool> {
        Ok(paused(&self.history()?))
    }

    // actor — идентификатор уже аутентифицированного владельца, не поле наблюдения.
    // Уникальный ключ следующей ревизии также исключает гонку двух писателей
    // между чтением журнала и единственной атомарной операцией записи.
    fn append(
        &self,
        actor: &OwnerId,
        expected: usize,
        build: impl FnOnce(&[Event]) -> Result<Event>,
    ) -> Result<usize> {
        ensure!(self.scope.owns(actor), "Нет полномочий на изменение правил");
        let events = self.history()?;
        if events.len() != expected {
            return Err(conflict("Ревизия обучения изменилась"));
        }
        let event = build(&events)?;
        let revision = expected + 1;
        let inserted = self.db.execute(
            "INSERT INTO learning_events(scope,rev,doc) VALUES(?,?,?)
             ON CONFLICT(scope,rev) DO NOTHING",
            params![self.key, revision, serde_json::to_vec(&event)?],
        )?;
        if inserted != 1 {
            return Err(conflict("Ревизия обучения изменилась"));
        }
        Ok(revision)
    }

    pub(super) fn evaluate(
        &self,
        actor: &OwnerId,
        expected: usize,
        observations: &[Observation],
    ) -> Result<usize> {
        self.append(actor, expected, |events| {
            ensure!(!paused(events), "Обучение приостановлено");
            let (base, incumbent) = active(events);
            let evidence = learning_eval::evaluate(&self.scope, &incumbent, observations)?;
            Ok(Event::Evaluation { base, evidence })
        })
    }

    pub(super) fn activate(
        &self,
        actor: &OwnerId,
        expected: usize,
        evaluation: usize,
    ) -> Result<usize> {
        self.append(actor, expected, |events| {
            let (previous, _) = active(events);
            ensure!(!paused(events), "Обучение приостановлено");
            let Some(Event::Evaluation { base, evidence }) = evaluation
                .checked_sub(1)
                .and_then(|index| events.get(index))
            else {
                bail!("Нет такой оценки в текущей области");
            };
            ensure!(*base == previous, "Оценка относится к устаревшему правилу");
            ensure!(
                evidence.verdict == Verdict::Accepted,
                "Кандидат не прошёл оценку"
            );
            Ok(Event::Version {
                previous,
                transition: Transition::Activate { evaluation },
                rule: evidence.candidate.clone(),
            })
        })
    }

    pub(super) fn rollback(
        &self,
        actor: &OwnerId,
        expected: usize,
        target: usize,
    ) -> Result<usize> {
        self.append(actor, expected, |events| {
            let (previous, _) = active(events);
            ensure!(target < previous, "Нужна более ранняя версия правила");
            let rule = if target == 0 {
                Rule::default()
            } else if let Some(Event::Version { rule, .. }) = events.get(target - 1) {
                rule.clone()
            } else {
                bail!("Нет такой версии правила");
            };
            Ok(Event::Version {
                previous,
                transition: Transition::Rollback { target },
                rule,
            })
        })
    }

    pub(super) fn set_paused(
        &self,
        actor: &OwnerId,
        expected: usize,
        value: bool,
    ) -> Result<usize> {
        self.append(actor, expected, |events| {
            ensure!(paused(events) != value, "Состояние обучения не изменилось");
            Ok(Event::Paused(value))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::learning_scope::{FactoryId, Outcome, ProjectId};
    use super::*;

    fn scope(project: &str) -> Scope {
        Scope::new(
            OwnerId("owner".into()),
            FactoryId("factory".into()),
            ProjectId(project.into()),
        )
        .unwrap()
    }

    fn observations(scope: &Scope) -> Vec<Observation> {
        [1, 4]
            .into_iter()
            .map(|job| Observation {
                scope: Some(scope.clone()),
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
            })
            .collect()
    }

    #[test]
    fn evidence_versions_permissions_pause_and_immutable_snapshots() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("learning.sqlite");
        let a = scope("a");
        let b = scope("b");
        let owner = OwnerId("owner".into());
        let other = OwnerId("other".into());
        let rows = observations(&a);
        let files = &rows[0].files;
        let original;
        {
            let db = Connection::open(&path)?;
            let rules = Rules::open(&db, a.clone())?;
            original = rules.snapshot()?;
            assert_eq!(original.version(), 0);
            assert!(rules.evaluate(&other, 0, &rows).is_err());
            assert!(rules.history()?.is_empty());
            assert_eq!(rules.evaluate(&owner, 0, &rows)?, 1);
            assert_eq!(rules.snapshot()?, original);
        }
        let db = Connection::open(&path)?;
        let rules = Rules::open(&db, a.clone())?;
        let isolated = Rules::open(&db, b.clone())?;
        let saved = rules.history()?;
        assert_eq!(saved.len(), 1);
        let Event::Evaluation { base, evidence } = &saved[0] else {
            panic!("Ожидались сохранённые свидетельства");
        };
        assert_eq!(*base, 0);
        assert_eq!(evidence.verdict, Verdict::Accepted);
        assert_eq!(evidence.contributors, [1]);
        assert_eq!(evidence.comparisons[0].job, 4);
        assert_eq!(evidence.comparisons[0].candidate.score, 90);
        assert!(isolated.history()?.is_empty());
        assert!(isolated.activate(&owner, 0, 1).is_err());
        assert!(rules.activate(&other, 1, 1).is_err());
        assert!(rules.activate(&owner, 0, 1).is_err());
        assert_eq!(rules.history()?, saved);
        assert_eq!(rules.activate(&owner, 1, 1)?, 2);
        let current = rules.snapshot()?;
        assert_eq!(current.version(), 2);
        assert_eq!(current.plan(&a, files)?, Plan::Split);
        assert_eq!(original.plan(&a, files)?, Plan::Solo);
        assert_eq!(isolated.snapshot()?.plan(&b, files)?, Plan::Solo);
        assert!(current.plan(&b, files).is_err());
        assert!(rules.activate(&owner, 2, 1).is_err());
        assert!(rules.set_paused(&other, 2, true).is_err());
        assert_eq!(rules.set_paused(&owner, 2, true)?, 3);
        assert!(rules.is_paused()?);
        assert!(!isolated.is_paused()?);
        assert!(rules.evaluate(&owner, 3, &rows).is_err());
        assert_eq!(rules.snapshot()?, current);
        assert_eq!(rules.set_paused(&owner, 3, false)?, 4);
        assert!(!rules.is_paused()?);
        let before_rollback = rules.history()?;
        assert!(rules.rollback(&other, 4, 0).is_err());
        assert!(rules.rollback(&owner, 3, 0).is_err());
        assert!(rules.rollback(&owner, 4, 1).is_err());
        assert_eq!(rules.history()?, before_rollback);
        assert_eq!(rules.rollback(&owner, 4, 0)?, 5);
        let reverted = rules.snapshot()?;
        assert_eq!(reverted.version(), 5);
        assert_eq!(reverted.plan(&a, files)?, Plan::Solo);
        assert_eq!(current.plan(&a, files)?, Plan::Split);
        assert_eq!(original.plan(&a, files)?, Plan::Solo);
        assert!(rules.activate(&owner, 5, 1).is_err());
        assert_eq!(rules.rollback(&owner, 5, 2)?, 6);
        assert_eq!(rules.provenance(5)?, (0, vec![]));
        assert_eq!(rules.provenance(6)?, rules.provenance(2)?);
        assert_eq!(rules.provenance(6)?.0, 1);
        assert!(!rules.provenance(6)?.1.is_empty());
        assert_eq!(rules.snapshot()?.plan(&a, files)?, Plan::Split);
        assert_eq!(reverted.plan(&a, files)?, Plan::Solo);
        let history = rules.history()?;
        assert_eq!(history[0], saved[0]);
        assert!(matches!(
            &history[1],
            Event::Version {
                previous: 0,
                transition: Transition::Activate { evaluation: 1 },
                ..
            }
        ));
        assert!(matches!(
            &history[4],
            Event::Version {
                previous: 2,
                transition: Transition::Rollback { target: 0 },
                ..
            }
        ));
        assert_eq!(rules.evaluate(&owner, 6, &rows)?, 7);
        assert!(rules.activate(&owner, 7, 7).is_err());
        assert_eq!(rules.snapshot()?.version(), 6);
        Ok(())
    }

    #[test]
    fn rejected_evaluation_is_retained_but_never_activated() -> Result<()> {
        let db = Connection::open_in_memory()?;
        let target = scope("a");
        let rules = Rules::open(&db, target.clone())?;
        let owner = OwnerId("owner".into());
        let mut rows = observations(&target);
        rows[1].split.cost = 30;
        assert_eq!(rules.evaluate(&owner, 0, &rows)?, 1);
        let saved = rules.history()?;
        assert!(matches!(
            &saved[0],
            Event::Evaluation { evidence, .. } if evidence.verdict == Verdict::Regression
        ));
        assert!(rules.activate(&owner, 1, 1).is_err());
        assert_eq!(rules.history()?, saved);
        assert_eq!(rules.snapshot()?.version(), 0);
        assert_eq!(rules.snapshot()?.plan(&target, &rows[0].files)?, Plan::Solo);
        Ok(())
    }
}
