use super::learning_scope::{Observation, Outcome, Scope};
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Plan {
    Solo,
    Split,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Rule {
    pub(super) split_paths: BTreeSet<String>,
}

impl Rule {
    pub(super) fn plan(&self, files: &[String]) -> Plan {
        if files.len() > 1 && files.iter().any(|path| self.split_paths.contains(path)) {
            Plan::Split
        } else {
            Plan::Solo
        }
    }
}

// Метрика задана до формирования кандидата: успешное выполнение стоит 100
// единиц, каждая единица затрат вычитается независимо от исхода.
const SUCCESS_CREDIT: i64 = 100;

fn utility(outcome: Outcome) -> i64 {
    i64::from(outcome.success) * SUCCESS_CREDIT - i64::from(outcome.cost)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Measurement {
    pub(super) plan: Plan,
    pub(super) outcome: Outcome,
    pub(super) score: i64,
}

fn replay(rule: &Rule, observation: &Observation) -> Measurement {
    let plan = rule.plan(&observation.files);
    let outcome = match plan {
        Plan::Solo => observation.solo,
        Plan::Split => observation.split,
    };
    Measurement {
        plan,
        outcome,
        score: utility(outcome),
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Comparison {
    pub(super) job: u64,
    pub(super) files: Vec<String>,
    pub(super) incumbent: Measurement,
    pub(super) candidate: Measurement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Verdict {
    Accepted,
    Regression,
    NoGain,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Evidence {
    pub(super) success_credit: i64,
    pub(super) training: Vec<u64>,
    pub(super) contributors: Vec<u64>,
    pub(super) candidate: Rule,
    pub(super) comparisons: Vec<Comparison>,
    pub(super) verdict: Verdict,
}

// Чистая оценка: нет доступа к хранилищу правил или публикации изменений.
pub(super) fn evaluate(
    scope: &Scope,
    incumbent: &Rule,
    observations: &[Observation],
) -> Result<Evidence> {
    let samples = scope.partition(observations)?;
    ensure!(
        !samples.holdout.is_empty(),
        "Нет независимой контрольной выборки"
    );
    let mut candidate = Rule::default();
    let mut contributors = Vec::new();
    for row in &samples.training {
        if row.confirmed_adaptation
            && row.files.len() > 1
            && row.split.success
            && utility(row.split) > utility(row.solo)
        {
            candidate.split_paths.extend(row.files.iter().cloned());
            contributors.push(row.job);
        }
    }
    ensure!(
        !contributors.is_empty(),
        "Нет подтверждённых полезных адаптаций"
    );
    let mut comparisons = Vec::new();
    let mut regression = false;
    let mut gain = false;
    for row in samples.holdout {
        let before = replay(incumbent, row);
        let after = replay(&candidate, row);
        // Даже большой выигрыш на других задачах не компенсирует регрессию.
        regression |=
            (before.outcome.success && !after.outcome.success) || after.score < before.score;
        gain |= after.score > before.score;
        comparisons.push(Comparison {
            job: row.job,
            files: row.files.clone(),
            incumbent: before,
            candidate: after,
        });
    }
    let verdict = if regression {
        Verdict::Regression
    } else if gain {
        Verdict::Accepted
    } else {
        Verdict::NoGain
    };
    Ok(Evidence {
        success_credit: SUCCESS_CREDIT,
        training: samples.training.iter().map(|row| row.job).collect(),
        contributors,
        candidate,
        comparisons,
        verdict,
    })
}

#[cfg(test)]
mod tests {
    use super::super::learning_scope::{FactoryId, OwnerId, ProjectId};
    use super::*;

    fn scope(project: &str) -> Scope {
        Scope::new(
            OwnerId("owner".into()),
            FactoryId("factory".into()),
            ProjectId(project.into()),
        )
        .unwrap()
    }

    fn row(scope: &Scope, job: u64, path: &str) -> Observation {
        Observation {
            scope: Some(scope.clone()),
            job,
            files: vec![path.into(), format!("{path}.test")],
            confirmed_adaptation: true,
            solo: Outcome {
                success: true,
                cost: 20,
            },
            split: Outcome {
                success: true,
                cost: 10,
            },
        }
    }

    #[test]
    fn candidate_uses_only_confirmed_useful_training_in_its_project() -> Result<()> {
        let a = scope("a");
        let b = scope("b");
        let mut rows = vec![
            row(&a, 1, "x"),
            row(&a, 2, "unconfirmed"),
            row(&a, 3, "expensive"),
            row(&a, 4, "x"),
            row(&a, 8, "control_only"),
            row(&b, 1, "control_only"),
            row(&b, 4, "control_only"),
            row(&a, 5, "ambiguous"),
        ];
        rows[1].confirmed_adaptation = false;
        rows[2].split.cost = 30;
        rows[7].scope = None;
        let baseline = Rule::default();
        let first = evaluate(&a, &baseline, &rows)?;
        let second = evaluate(&b, &baseline, &rows)?;
        assert_eq!(first.training, [1, 2, 3]);
        assert_eq!(first.contributors, [1]);
        assert_eq!(first.comparisons.len(), 2);
        assert_eq!(first.comparisons[0].job, 4);
        assert_eq!(first.comparisons[1].job, 8);
        assert_eq!(first.verdict, Verdict::Accepted);
        assert_eq!(first.candidate.plan(&rows[0].files), Plan::Split);
        for index in [1, 2, 4, 7] {
            assert_eq!(first.candidate.plan(&rows[index].files), Plan::Solo);
        }
        assert_eq!(second.candidate.plan(&rows[4].files), Plan::Split);
        assert_eq!(second.candidate.plan(&rows[0].files), Plan::Solo);
        assert_eq!(first.candidate.plan(&["x".into()]), Plan::Solo);
        assert_eq!(baseline, Rule::default());
        assert!(evaluate(&a, &baseline, &rows[..3]).is_err());
        assert!(evaluate(&a, &baseline, &rows[3..5]).is_err());
        Ok(())
    }

    #[test]
    fn paired_cost_and_quality_regressions_veto_aggregate_gain() -> Result<()> {
        let s = scope("a");
        let mut rows = vec![row(&s, 1, "x"), row(&s, 4, "x"), row(&s, 8, "x")];
        let baseline = Rule::default();
        rows[1].split.cost = 1;
        rows[2].split.cost = 21;
        let report = evaluate(&s, &baseline, &rows)?;
        assert_eq!(report.comparisons[0].incumbent.score, 80);
        assert_eq!(report.comparisons[0].candidate.score, 99);
        assert_eq!(report.comparisons[1].candidate.score, 79);
        assert_eq!(report.verdict, Verdict::Regression);
        rows[2].solo.cost = 150;
        rows[2].split = Outcome {
            success: false,
            cost: 1,
        };
        assert_eq!(evaluate(&s, &baseline, &rows)?.verdict, Verdict::Regression);
        let unchanged = evaluate(&s, &report.candidate, &rows)?;
        assert_eq!(unchanged.verdict, Verdict::NoGain);
        Ok(())
    }
}
