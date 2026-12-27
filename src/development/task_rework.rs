//! Адресная доработка без сброса независимых принятых результатов.
#[cfg(test)]
use super::task_graph::{Graph, Node, distinct_paths, path_key};
use super::task_scheduler::{Scheduler, State};
use super::*;
use std::collections::BTreeSet;

// На регистронезависимом томе каждый общий каталог закреплённых входов
// должен иметь единственное написание. Иначе Src/a.txt и src/b.txt окажутся
// в одном каталоге, а исполнитель без изменений получит ложный конфликт.
#[cfg(test)]
fn consistent_input_case<'a>(paths: impl Iterator<Item = &'a str> + Clone) -> bool {
    if !distinct_paths(paths.clone()) {
        return false;
    }
    let mut directories = BTreeMap::new();
    for path in paths {
        for (end, _) in path.match_indices('/') {
            let prefix = &path[..end];
            if *directories.entry(path_key(prefix)).or_insert(prefix) != prefix {
                return false;
            }
        }
    }
    true
}

impl Scheduler {
    fn ensure_idle(&self) -> Result<()> {
        ensure!(
            self.attempts
                .values()
                .all(|a| !matches!(a.state, State::Running)),
            "Сначала восстановите прерванные попытки"
        );
        Ok(())
    }

    fn invalidate(&mut self, affected: &BTreeSet<String>) {
        for id in affected {
            let attempt = self.attempts.get_mut(id).unwrap();
            // Ожидающее замечание ещё не передано исполнителю.
            if matches!(attempt.state, State::Pending) {
                continue;
            }
            attempt.state = State::Pending;
            attempt.feedback.clear();
        }
    }

    pub(super) fn return_for_rework(&mut self, id: &str, feedback: &str) -> Result<()> {
        self.ensure_idle()?;
        ensure!(!feedback.trim().is_empty(), "Нужно описание доработки");
        let affected = self.graph.affected(id)?;
        ensure!(
            matches!(
                self.attempts[id].state,
                State::Accepted(_) | State::Blocked(_)
            ),
            "Узел ещё не завершил попытку"
        );
        self.invalidate(&affected);
        self.attempts.get_mut(id).unwrap().feedback = feedback.trim().into();
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn change_inputs(
        &mut self,
        id: &str,
        inputs: BTreeMap<String, String>,
    ) -> Result<()> {
        self.ensure_idle()?;
        let affected = self.graph.affected(id)?;
        let mut nodes = self.graph.nodes().to_vec();
        let node = nodes.iter_mut().find(|n| n.id == id).unwrap();
        if node.inputs == inputs {
            return Ok(());
        }
        ensure!(
            consistent_input_case(inputs.keys().map(String::as_str)),
            "Конфликт закреплённых входов узла {id}"
        );
        node.inputs = inputs;
        // Проверка нового плана предшествует любому изменению состояния.
        let graph = Graph::new(nodes)?;
        self.invalidate(&affected);
        self.graph = graph;
        Ok(())
    }

    // Замена описывает всю заблокированную ветвь, включая её потомков.
    // Разрешены новые идентификаторы и зависимости от сохраняемых узлов.
    #[cfg(test)]
    pub(super) fn replan(&mut self, blocked: &str, replacement: Vec<Node>) -> Result<()> {
        let affected = self.graph.affected(blocked)?;
        ensure!(
            matches!(self.attempts[blocked].state, State::Blocked(_)),
            "Узел не заблокирован"
        );
        ensure!(
            affected
                .iter()
                .all(|id| !matches!(self.attempts[id].state, State::Running)),
            "В заменяемой подветви есть выполняющиеся попытки"
        );
        ensure!(!replacement.is_empty(), "Нужен новый план подветви");
        for node in &replacement {
            ensure!(
                consistent_input_case(node.inputs.keys().map(String::as_str)),
                "Конфликт закреплённых входов узла {}",
                node.id
            );
        }
        let mut nodes: Vec<_> = self
            .graph
            .nodes()
            .iter()
            .filter(|n| !affected.contains(&n.id))
            .cloned()
            .collect();
        nodes.extend(replacement);
        let graph = Graph::new(nodes)?;
        let mut attempts = BTreeMap::new();
        for node in graph.nodes() {
            let mut attempt = self.attempts.get(&node.id).cloned().unwrap_or_default();
            if affected.contains(&node.id) {
                attempt.state = State::Pending;
                attempt.feedback.clear();
            }
            attempts.insert(node.id.clone(), attempt);
        }
        self.graph = graph;
        self.attempts = attempts;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::task_graph::sample;
    use super::*;

    fn execute(node: &Node, dir: &Path, feedback: &str) -> Result<()> {
        let base = fs::read_to_string(dir.join("base.txt"))?;
        let mut result = format!("{}:{base}:{feedback}", node.id);
        for dep in &node.depends_on {
            result.push_str(&fs::read_to_string(dir.join(format!("{dep}.txt")))?);
        }
        fs::write(dir.join(&node.writes[0]), result)?;
        Ok(())
    }

    fn scheduler() -> Scheduler {
        Scheduler::new(
            Graph::new(vec![
                sample("a", &[]),
                sample("b", &["a"]),
                sample("c", &["b"]),
                sample("x", &[]),
            ])
            .unwrap(),
        )
    }

    #[test]
    fn targeted_feedback_repeats_only_affected_work() {
        let mut s = scheduler();
        s.run(2, execute, |_| Ok(())).unwrap();
        let original = s.attempts.clone();
        s.return_for_rework("b", "Уточнить проверку").unwrap();
        assert_eq!(s.attempts["a"], original["a"]);
        assert_eq!(s.attempts["x"], original["x"]);
        assert!(matches!(s.attempts["b"].state, State::Pending));
        assert!(matches!(s.attempts["c"].state, State::Pending));
        assert_eq!(s.ready().len(), 1);
        assert_eq!(s.ready()[0].id, "b");
        let mut s = Scheduler::restore(&s.checkpoint().unwrap()).unwrap();
        s.run(2, execute, |_| Ok(())).unwrap();
        assert_eq!(s.attempts["a"], original["a"]);
        assert_eq!(s.attempts["x"], original["x"]);
        assert_eq!(s.attempts["b"].number, 2);
        assert_eq!(s.attempts["c"].number, 2);
        let State::Accepted(patch) = &s.attempts["c"].state else {
            panic!("Нет результата c")
        };
        assert!(
            patch["c.txt"]
                .as_ref()
                .unwrap()
                .contains("Уточнить проверку")
        );
    }

    #[test]
    fn pending_feedback_survives_successive_returns_restore_and_input_changes() {
        let mut s = scheduler();
        s.run(2, execute, |_| Ok(())).unwrap();
        let independent = s.attempts["x"].clone();
        s.return_for_rework("b", "Исправить проверку").unwrap();
        s.return_for_rework("a", "Уточнить данные").unwrap();
        let mut s = Scheduler::restore(&s.checkpoint().unwrap()).unwrap();
        assert_eq!(s.attempts["a"].feedback, "Уточнить данные");
        assert_eq!(s.attempts["b"].feedback, "Исправить проверку");
        assert!(s.attempts["c"].feedback.is_empty());
        s.change_inputs("a", BTreeMap::from([("base.txt".into(), "new".into())]))
            .unwrap();
        s.run(
            2,
            |node, dir, feedback| {
                match node.id.as_str() {
                    "a" => assert_eq!(feedback, "Уточнить данные"),
                    "b" => assert_eq!(feedback, "Исправить проверку"),
                    "c" => assert!(feedback.is_empty()),
                    _ => panic!("Повтор независимого узла"),
                }
                execute(node, dir, feedback)
            },
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(s.attempts["x"], independent);
        for id in ["a", "b", "c"] {
            assert_eq!(s.attempts[id].number, 2);
            assert!(matches!(s.attempts[id].state, State::Accepted(_)));
        }
        // Обработанные замечания не должны повторяться при следующем возврате.
        s.return_for_rework("a", "Новое замечание").unwrap();
        assert_eq!(s.attempts["a"].feedback, "Новое замечание");
        assert!(s.attempts["b"].feedback.is_empty());
        assert!(s.attempts["c"].feedback.is_empty());
    }

    #[test]
    fn changed_inputs_invalidate_transitive_dependents_only() {
        let mut s = scheduler();
        s.run(2, execute, |_| Ok(())).unwrap();
        let independent = s.attempts["x"].clone();
        let before = s.checkpoint().unwrap();
        s.change_inputs("a", sample("a", &[]).inputs).unwrap();
        assert_eq!(s.checkpoint().unwrap(), before);
        assert!(
            s.change_inputs("a", BTreeMap::from([("../bad".into(), "bad".into())]))
                .is_err()
        );
        assert_eq!(s.checkpoint().unwrap(), before);
        s.change_inputs("a", BTreeMap::from([("base.txt".into(), "new".into())]))
            .unwrap();
        for id in ["a", "b", "c"] {
            assert!(matches!(s.attempts[id].state, State::Pending));
        }
        assert_eq!(s.integration().len(), 1);
        assert_eq!(s.integration()[0].0, "x");
        s.run(2, execute, |_| Ok(())).unwrap();
        assert_eq!(s.attempts["x"], independent);
        for id in ["a", "b", "c"] {
            assert_eq!(s.attempts[id].number, 2);
        }
        let State::Accepted(patch) = &s.attempts["c"].state else {
            panic!("Нет результата c")
        };
        assert!(patch["c.txt"].as_ref().unwrap().contains("a:new:"));
    }

    #[test]
    fn replans_while_independent_worker_is_still_running() {
        use std::sync::{Barrier, Mutex, mpsc};
        use std::time::Duration;

        let mut s = scheduler();
        let started = Barrier::new(2);
        let (release, wait) = mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        let mut replacement_saved = None;
        let mut replacement_finished_first = false;
        s.run_with_replan(
            2,
            |node, dir, feedback| {
                match node.id.as_str() {
                    "b" => {
                        started.wait();
                        bail!("Нужна замена");
                    }
                    "x" => {
                        started.wait();
                        // Таймаут превращает ожидание всех исполнителей в ошибку теста.
                        wait.lock().unwrap().recv_timeout(Duration::from_secs(10))?;
                    }
                    _ => {}
                }
                execute(node, dir, feedback)
            },
            |state| {
                if let Some(attempt) = state.attempts.get("replacement") {
                    if matches!(attempt.state, State::Pending) {
                        assert!(matches!(state.attempts["x"].state, State::Running));
                        replacement_saved = Some(state.checkpoint()?);
                    }
                    if matches!(attempt.state, State::Accepted(_))
                        && matches!(state.attempts["x"].state, State::Running)
                    {
                        replacement_finished_first = true;
                        release.send(())?;
                    }
                }
                Ok(())
            },
            |state, id| {
                assert_eq!(id, "b");
                assert!(matches!(state.attempts["b"].state, State::Blocked(_)));
                assert!(matches!(state.attempts["x"].state, State::Running));
                Some(vec![sample("replacement", &["a"])])
            },
        )
        .unwrap();
        assert!(replacement_finished_first);
        assert!(!s.attempts.contains_key("b"));
        assert!(!s.attempts.contains_key("c"));
        for id in ["a", "replacement", "x"] {
            assert_eq!(s.attempts[id].number, 1);
            assert!(matches!(s.attempts[id].state, State::Accepted(_)));
        }
        let restored = Scheduler::restore(&replacement_saved.unwrap()).unwrap();
        assert_eq!(restored.attempts["a"], s.attempts["a"]);
        assert!(matches!(restored.attempts["x"].state, State::Pending));
        assert!(matches!(
            restored.attempts["replacement"].state,
            State::Pending
        ));
        assert!(!restored.attempts.contains_key("b"));
    }

    #[test]
    fn invalid_live_replacement_does_not_stop_independent_work() {
        let mut s = scheduler();
        s.run_with_replan(
            1,
            |node, dir, feedback| {
                if node.id == "b" {
                    bail!("Нужна замена");
                }
                execute(node, dir, feedback)
            },
            |_| Ok(()),
            |_, _| Some(vec![sample("invalid", &["missing"])]),
        )
        .unwrap();
        assert!(matches!(s.attempts["b"].state, State::Blocked(_)));
        assert!(matches!(s.attempts["c"].state, State::Pending));
        assert!(matches!(s.attempts["x"].state, State::Accepted(_)));
        assert!(!s.attempts.contains_key("invalid"));
    }

    #[test]
    fn replans_blocked_branch_atomically_and_keeps_other_work() {
        let mut s = scheduler();
        s.run(
            1,
            |node, dir, feedback| {
                if node.id == "b" {
                    bail!("Нужен другой способ реализации");
                }
                execute(node, dir, feedback)
            },
            |_| Ok(()),
        )
        .unwrap();
        assert!(matches!(s.attempts["b"].state, State::Blocked(_)));
        assert_eq!(s.attempts["c"].number, 0);
        assert!(matches!(s.attempts["x"].state, State::Accepted(_)));
        let saved = s.checkpoint().unwrap();
        let mut s = Scheduler::restore(&saved).unwrap();
        let a = s.attempts["a"].clone();
        let x = s.attempts["x"].clone();
        assert!(s.replan("b", vec![sample("bad", &["missing"])]).is_err());
        assert!(s.replan("b", vec![sample("x", &[])]).is_err());
        assert_eq!(s.checkpoint().unwrap(), saved);
        s.replan(
            "b",
            vec![sample("replacement", &["a"]), sample("c", &["replacement"])],
        )
        .unwrap();
        assert!(!s.attempts.contains_key("b"));
        assert_eq!(s.ready()[0].id, "replacement");
        s.run(2, execute, |_| Ok(())).unwrap();
        assert_eq!(s.attempts["a"], a);
        assert_eq!(s.attempts["x"], x);
        assert_eq!(s.integration().len(), 4);
        assert!(matches!(s.attempts["c"].state, State::Accepted(_)));
        assert_eq!(s.attempts["c"].number, 1);
    }

    #[test]
    fn change_inputs_rejects_case_inconsistent_common_directories() {
        let mut s = scheduler();
        s.run(2, execute, |_| Ok(())).unwrap();
        let independent = s.attempts["x"].clone();
        let before = s.checkpoint().unwrap();
        for extra in [
            BTreeMap::from([
                ("Src/a.txt".into(), "first".into()),
                ("src/b.txt".into(), "second".into()),
            ]),
            BTreeMap::from([
                ("src/Lib/a.txt".into(), "first".into()),
                ("src/lib/b.txt".into(), "second".into()),
            ]),
            BTreeMap::from([
                ("Src/first/a.txt".into(), "first".into()),
                ("src/second/b.txt".into(), "second".into()),
            ]),
        ] {
            let mut inputs = sample("a", &[]).inputs.clone();
            inputs.extend(extra);
            assert!(s.change_inputs("a", inputs).is_err());
            assert_eq!(s.checkpoint().unwrap(), before);
        }
        s.change_inputs(
            "a",
            BTreeMap::from([
                ("base.txt".into(), "base".into()),
                ("Src/a.txt".into(), "first".into()),
                ("Src/b.txt".into(), "second".into()),
            ]),
        )
        .unwrap();
        s.run(2, execute, |_| Ok(())).unwrap();
        assert_eq!(s.attempts["x"], independent);
        for id in ["a", "b", "c"] {
            assert_eq!(s.attempts[id].number, 2);
            assert!(matches!(s.attempts[id].state, State::Accepted(_)));
        }
    }

    #[test]
    fn replan_rejects_case_inconsistent_common_directories() {
        let mut s = scheduler();
        s.run(
            1,
            |node, dir, feedback| {
                if node.id == "b" {
                    bail!("Нужна замена");
                }
                execute(node, dir, feedback)
            },
            |_| Ok(()),
        )
        .unwrap();
        assert!(matches!(s.attempts["b"].state, State::Blocked(_)));
        let saved = s.checkpoint().unwrap();
        let mut bad = sample("replacement", &["a"]);
        bad.inputs = BTreeMap::from([
            ("Src/a.txt".into(), "first".into()),
            ("src/b.txt".into(), "second".into()),
        ]);
        assert!(s.replan("b", vec![bad]).is_err());
        assert_eq!(s.checkpoint().unwrap(), saved);
    }
}
