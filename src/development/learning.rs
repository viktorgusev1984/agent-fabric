//! Local owner commands. A job identifies a pinned scope, never an arbitrary
//! list of paths, model text or externally supplied training labels.
use super::learning_rules::Rules;
use super::learning_scope::{FactoryId, Observation, Outcome, OwnerId, ProjectId, Scope};
use super::*;
use std::collections::BTreeSet;

pub(super) fn identity(f: &Factory, j: &Job) -> Result<(OwnerId, Scope)> {
    ensure!(
        j.improvement.is_none() && !j.policy.is_empty(),
        "Нужна рабочая задача с закреплённой политикой"
    );
    let owner = OwnerId(hash(&json!(f.root.canonicalize()?)));
    let project = ProjectId(hash(&json!([j.project, j.policy])));
    let scope = Scope::new(owner.clone(), FactoryId(j.team.clone()), project)
        .context("Не указана область обучения")?;
    Ok((owner, scope))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Origin {
    scope: String,
    revision: String,
    evaluation: usize,
    sources: BTreeSet<String>,
}

fn number(id: &str) -> Result<u64> {
    Ok(u64::from_str_radix(&hash(&json!(id))[..13], 16)?)
}

pub(super) fn pin(f: &Factory, db: &Connection, j: &mut Job) -> Result<()> {
    let (_, scope) = identity(f, j)?;
    let scope_id = hash(&json!(scope));
    let rules = Rules::open(db, scope)?;
    let snapshot = rules.snapshot()?;
    if snapshot.version() != 0 || rules.is_paused()? {
        j.adaptation.learning_version = Some(snapshot.version());
        j.adaptation.experience.learned = snapshot.paths();
        j.adaptation.experience.sources.clear();
    }
    let experience = &j.adaptation.experience;
    if !experience.learned.is_empty() {
        let mut sources: BTreeSet<_> = experience.sources.values().cloned().collect();
        let mut evaluation = 0;
        if snapshot.version() != 0 {
            let (index, contributors) = rules.provenance(snapshot.version())?;
            evaluation = index;
            let ids: BTreeSet<_> = contributors.into_iter().collect();
            let mut query =
                db.prepare("SELECT id FROM dev_jobs WHERE team=? AND state='merged'")?;
            let mut rows = query.query([&j.team])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                if ids.contains(&number(&id)?) {
                    let old = job(db, &id)?;
                    if old.project == j.project
                        && old.policy == j.policy
                        && old.improvement.is_none()
                    {
                        sources.insert(id);
                    }
                }
            }
        }
        j.adaptation.rule_origin = Some(Origin {
            scope: scope_id[..12].into(),
            revision: hash(&json!([experience.learned, sources]))[..12].into(),
            evaluation,
            sources,
        });
    }
    Ok(())
}

fn observations(db: &Connection, j: &Job, scope: &Scope) -> Result<Vec<Observation>> {
    let mut statement =
        db.prepare("SELECT doc FROM dev_jobs WHERE team=? AND state='merged' ORDER BY rowid")?;
    let mut rows = vec![];
    for raw in statement.query_map([&j.team], |r| r.get::<_, Vec<u8>>(0))? {
        let old: Job = serde_json::from_slice(&raw?)?;
        let a = old.adaptation;
        // Only use a recorded solo stall followed by a completed split on the
        // same assignment. Never impute the cost or success of an untried plan.
        if old.policy != j.policy
            || old.project != j.project
            || old.improvement.is_some()
            || old.merged.is_empty()
            || !a.delegated_after_stall
            || a.setbacks < 2
            || a.switches > 0
            || a.parts.len() < 2
            || a.current != a.parts.len()
            || adaptation::Adaptation::default()
                .assign(&old.files, a.parts.clone())
                .is_err()
        {
            continue;
        }
        let number = number(&old.id)?;
        rows.push(Observation {
            scope: Some(scope.clone()),
            job: number,
            confirmed_adaptation: true,
            solo: Outcome {
                success: false,
                cost: old.files.len() as u32,
            },
            split: Outcome {
                success: true,
                cost: a.parts.iter().map(Vec::len).max().unwrap_or_default() as u32,
            },
            files: old.files,
        });
    }
    Ok(rows)
}

pub(crate) fn control(
    f: &Factory,
    id: &str,
    action: &str,
    target: Option<usize>,
    revision: Option<usize>,
) -> Result<V> {
    let db = f.db()?;
    let j = job(&db, id)?;
    let (owner, scope) = identity(f, &j)?;
    let rules = Rules::open(&db, scope.clone())?;
    if action != "status" {
        let expected = revision.context("Укажите --rev из текущего статуса")?;
        match action {
            "evaluate" => rules.evaluate(&owner, expected, &observations(&db, &j, &scope)?)?,
            "activate" => {
                rules.activate(&owner, expected, target.context("Нужен номер оценки")?)?
            }
            "rollback" => rules.rollback(&owner, expected, target.context("Нужна версия")?)?,
            "pause" | "resume" => rules.set_paused(&owner, expected, action == "pause")?,
            _ => bail!("Неизвестная команда обучения"),
        };
    }
    let tx = db.unchecked_transaction()?;
    let events = rules.history()?;
    let status = json!({"rev":events.len(),"version":rules.snapshot()?.version(),"paused":rules.is_paused()?,"events":events});
    tx.commit()?;
    Ok(status)
}
