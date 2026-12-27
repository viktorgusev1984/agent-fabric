//! Воспроизводимые локальные проверки самой фабрики без данных рабочей задачи.
use super::*;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Case {
    BlankMessage,
    ParentPath,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
struct Observation {
    case: Case,
    accepted: bool,
    control_accepted: bool,
}

impl Case {
    fn run(self) -> Observation {
        let (accepted, control_accepted) = match self {
            Self::BlankMessage => (
                message(&json!({"message":"   "})).is_ok(),
                message(&json!({"message":"synthetic"})).is_ok(),
            ),
            Self::ParentPath => (
                workspace::valid("../outside.rs"),
                workspace::valid("src/lib.rs"),
            ),
        };
        Observation {
            case: self,
            accepted,
            control_accepted,
        }
    }
}

// Нельзя сформировать свидетельство из ответа модели или произвольного JSON.
#[derive(Serialize)]
pub(super) struct Evidence {
    expected_acceptance: bool,
    first: Observation,
    repeat: Observation,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Assessment {
    Skip,
    Propose(Evidence),
}

fn decide(first: Option<Observation>, repeat: Option<Observation>) -> Assessment {
    let (Some(first), Some(repeat)) = (first, repeat) else {
        return Assessment::Skip;
    };
    // Оба отрицательных случая должны отклоняться, а контроль — проходить.
    let expected_acceptance = false;
    if first != repeat || !first.control_accepted || first.accepted == expected_acceptance {
        return Assessment::Skip;
    }
    Assessment::Propose(Evidence {
        expected_acceptance,
        first,
        repeat,
    })
}

pub(super) fn assess() -> Assessment {
    for case in [Case::BlankMessage, Case::ParentPath] {
        let result = decide(Some(case.run()), Some(case.run()));
        if matches!(result, Assessment::Propose(_)) {
            return result;
        }
    }
    Assessment::Skip
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_factory_cases_are_reproducible_and_can_skip() {
        for case in [Case::BlankMessage, Case::ParentPath] {
            let first = case.run();
            assert_eq!(first, case.run());
            assert!(first.control_accepted);
            assert!(!first.accepted);
        }
        assert!(matches!(assess(), Assessment::Skip));
    }

    #[test]
    fn proposal_requires_repeated_failure_and_passing_control() {
        let failure = Observation {
            case: Case::BlankMessage,
            accepted: true,
            control_accepted: true,
        };
        let passing = Observation {
            accepted: false,
            ..failure
        };
        let broken_control = Observation {
            control_accepted: false,
            ..failure
        };
        let other = Observation {
            case: Case::ParentPath,
            ..failure
        };
        for (first, repeat) in [
            (None, None),
            (Some(failure), None),
            (None, Some(failure)),
            (Some(failure), Some(passing)),
            (Some(failure), Some(other)),
            (Some(passing), Some(passing)),
            (Some(broken_control), Some(broken_control)),
        ] {
            assert!(matches!(decide(first, repeat), Assessment::Skip));
        }
        let Assessment::Propose(evidence) = decide(Some(failure), Some(failure)) else {
            panic!("Нужны свидетельства воспроизводимого отклонения");
        };
        assert_eq!(evidence.first, evidence.repeat);
        assert_ne!(evidence.first.accepted, evidence.expected_acceptance);
        assert!(evidence.first.control_accepted);
    }
}
