//! Локальный исполнитель. Не открывает рабочий репозиторий и не публикует изменения.
use super::task_graph::{Graph, Node};
#[cfg(test)]
use super::task_graph::{distinct_paths, path_key, valid_path};
use super::*;
#[cfg(test)]
use std::collections::BTreeSet;
#[cfg(test)]
use std::io::Write;
#[cfg(test)]
use std::path::PathBuf;

// None означает удаление файла. Порядок ключей не зависит от файловой системы.
pub(super) type Patch = BTreeMap<String, Option<String>>;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    #[default]
    Pending,
    Running,
    Accepted(Patch),
    Blocked(String),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Attempt {
    pub number: u64,
    pub state: State,
    pub feedback: String,
}

pub(super) struct Scheduler {
    pub(super) graph: Graph,
    pub(super) attempts: BTreeMap<String, Attempt>,
}

#[cfg(test)]
struct Temporary(PathBuf);

#[cfg(test)]
impl Temporary {
    fn create() -> Result<Self> {
        let path = std::env::temp_dir().join(format!("factory-task-{}", uuid::Uuid::new_v4()));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&path)?;
        Ok(Self(path))
    }
}

#[cfg(test)]
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Путь в разложенной форме (содержит комбинируемые метки) канонически
// эквивалентен составному имени, но отличается от него как строка. На
// нормализующих файловых системах (например, APFS) такие имена указывают
// на один файл, поэтому при сравнении результатов их консервативно
// отклоняем, не полагаясь на таблицы нормализации Юникода.
#[cfg(test)]
fn ambiguous_path(path: &str) -> bool {
    path.chars().any(|c| {
        matches!(c as u32,
            0x0300..=0x036F | 0x0483..=0x0489 | 0x0591..=0x05BD
            | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670..=0x0674
            | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
        )
    })
}

#[cfg(test)]
fn collect(root: &Path, dir: &Path, files: &mut BTreeMap<String, String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        let name = path
            .strip_prefix(root)?
            .to_str()
            .context("Путь не является UTF-8")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        ensure!(valid_path(&name), "Недопустимый путь результата");
        ensure!(!ambiguous_path(&name), "Неоднозначный путь результата");
        if kind.is_dir() {
            collect(root, &path, files)?;
        } else {
            ensure!(kind.is_file(), "Ссылки и специальные файлы запрещены");
            files.insert(name, fs::read_to_string(path)?);
        }
    }
    Ok(())
}

// На регистронезависимом томе каждый общий каталог должен иметь единственное
// написание, иначе обход рабочего каталога изменит пути закреплённых файлов.
#[cfg(test)]
fn consistent_paths<'a>(paths: impl Iterator<Item = &'a str> + Clone) -> bool {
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

#[cfg(test)]
fn validate_inputs(node: &Node, inputs: &BTreeMap<String, String>) -> Result<()> {
    ensure!(
        consistent_paths(inputs.keys().map(String::as_str)),
        "Конфликт закреплённых входов узла {}",
        node.id
    );
    Ok(())
}

#[cfg(test)]
fn validate_patch(node: &Node, inputs: &BTreeMap<String, String>, patch: &Patch) -> Result<()> {
    let mut seen = BTreeSet::new();
    for path in patch.keys() {
        ensure!(
            node.permits(path),
            "Запись вне области узла {}: {path}",
            node.id
        );
        ensure!(
            !ambiguous_path(path),
            "Неоднозначный путь результата узла {}",
            node.id
        );
        ensure!(
            seen.insert(path_key(path)),
            "Конфликт путей результата узла {}",
            node.id
        );
    }
    // Изменённые и удалённые пути исключаем из входов, затем добавляем записи.
    let unchanged = inputs.keys().filter(|name| !patch.contains_key(*name));
    let written = patch
        .iter()
        .filter_map(|(name, content)| content.as_ref().map(|_| name));
    let final_paths: Vec<&String> = unchanged.chain(written).collect();
    ensure!(
        final_paths.iter().all(|path| !ambiguous_path(path)),
        "Неоднозначный путь в итоге узла {}",
        node.id
    );
    ensure!(
        consistent_paths(final_paths.into_iter().map(String::as_str)),
        "Конфликт итоговых путей узла {}",
        node.id
    );
    Ok(())
}

#[cfg(test)]
fn perform(
    node: &Node,
    inputs: BTreeMap<String, String>,
    feedback: &str,
    execute: &impl Fn(&Node, &Path, &str) -> Result<()>,
) -> Result<Patch> {
    // Результаты предков могут конфликтовать с собственными входами узла.
    validate_inputs(node, &inputs)?;
    let dir = Temporary::create()?;
    for (name, content) in &inputs {
        let path = dir.0.join(name);
        fs::create_dir_all(path.parent().context("Нет родительского каталога")?)?;
        // Не перезаписываем даже алиасы, специфичные для конкретного тома.
        fs::File::create_new(path)?.write_all(content.as_bytes())?;
    }
    execute(node, &dir.0, feedback)?;
    let mut output = BTreeMap::new();
    collect(&dir.0, &dir.0, &mut output)?;
    let mut patch = Patch::new();
    for name in inputs.keys() {
        if !output.contains_key(name) {
            patch.insert(name.clone(), None);
        }
    }
    for (name, content) in output {
        if inputs.get(&name) != Some(&content) {
            patch.insert(name, Some(content));
        }
    }
    validate_patch(node, &inputs, &patch)?;
    Ok(patch)
}

impl Scheduler {
    pub(super) fn new(graph: Graph) -> Self {
        let attempts = graph
            .nodes()
            .iter()
            .map(|n| (n.id.clone(), Attempt::default()))
            .collect();
        Self { graph, attempts }
    }

    #[cfg(test)]
    pub(super) fn checkpoint(&self) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&(self.graph.nodes(), &self.attempts))?)
    }

    #[cfg(test)]
    pub(super) fn restore(bytes: &[u8]) -> Result<Self> {
        let (nodes, attempts): (Vec<Node>, BTreeMap<String, Attempt>) =
            serde_json::from_slice(bytes)?;
        let graph = Graph::new(nodes)?;
        ensure!(
            graph.nodes().len() == attempts.len()
                && graph.nodes().iter().all(|n| attempts.contains_key(&n.id)),
            "Состояние не соответствует плану"
        );
        let mut scheduler = Self { graph, attempts };
        for node in scheduler.graph.nodes() {
            let attempt = &scheduler.attempts[&node.id];
            if !matches!(attempt.state, State::Pending) {
                ensure!(attempt.number > 0, "Некорректный номер попытки");
                ensure!(
                    scheduler.dependencies_done(node),
                    "Не приняты зависимости {}",
                    node.id
                );
            }
            if let State::Accepted(patch) = &attempt.state {
                let inputs = scheduler.pinned(node);
                validate_inputs(node, &inputs)?;
                validate_patch(node, &inputs, patch)?;
            }
        }
        scheduler.validate_integration()?;
        for attempt in scheduler.attempts.values_mut() {
            if matches!(attempt.state, State::Running) {
                attempt.state = State::Pending;
            }
        }
        Ok(scheduler)
    }

    fn dependencies_done(&self, node: &Node) -> bool {
        node.depends_on
            .iter()
            .all(|id| matches!(self.attempts[id].state, State::Accepted(_)))
    }

    pub(super) fn ready(&self) -> Vec<&Node> {
        self.graph
            .nodes()
            .iter()
            .filter(|n| {
                matches!(self.attempts[&n.id].state, State::Pending) && self.dependencies_done(n)
            })
            .collect()
    }

    #[cfg(test)]
    pub(super) fn integration(&self) -> Vec<(&str, &Patch)> {
        self.graph
            .nodes()
            .iter()
            .filter_map(|node| {
                if let State::Accepted(patch) = &self.attempts[&node.id].state {
                    Some((node.id.as_str(), patch))
                } else {
                    None
                }
            })
            .collect()
    }

    #[cfg(test)]
    fn validate_integration(&self) -> Result<()> {
        // Воспроизводим патчи в порядке интеграции, учитывая удаления и
        // повторные записи зависимых узлов, но не копируя содержимое файлов.
        let mut paths = BTreeSet::new();
        for (_, patch) in self.integration() {
            for (path, content) in patch {
                if content.is_some() {
                    paths.insert(path.as_str());
                } else {
                    paths.remove(path.as_str());
                }
            }
        }
        ensure!(
            distinct_paths(paths.into_iter()),
            "Конфликт итоговых путей при интеграции ветвей"
        );
        Ok(())
    }

    #[cfg(test)]
    fn pinned(&self, node: &Node) -> BTreeMap<String, String> {
        let mut files = node.inputs.clone();
        // Применяются только принятые предки, а не результаты соседних ветвей.
        for (id, patch) in self.integration() {
            if self.graph.precedes(id, &node.id) {
                for (name, content) in patch {
                    if let Some(content) = content {
                        files.insert(name.clone(), content.clone());
                    } else {
                        files.remove(name);
                    }
                }
            }
        }
        files
    }

    // Сохранение вызывается перед запуском и после каждого принятия или отказа.
    // Ошибка отдельного исполнителя блокирует только его подветвь.
    #[cfg(test)]
    pub(super) fn run(
        &mut self,
        limit: usize,
        execute: impl Fn(&Node, &Path, &str) -> Result<()> + Sync,
        save: impl FnMut(&Self) -> Result<()>,
    ) -> Result<()> {
        self.run_with_replan(limit, execute, save, |_, _| None)
    }

    // Решение о замене принимается после сохранения блокировки, до выбора
    // следующего узла. Независимые исполнители продолжают работу в своих каталогах.
    #[cfg(test)]
    pub(super) fn run_with_replan(
        &mut self,
        limit: usize,
        execute: impl Fn(&Node, &Path, &str) -> Result<()> + Sync,
        mut save: impl FnMut(&Self) -> Result<()>,
        mut on_blocked: impl FnMut(&Self, &str) -> Option<Vec<Node>>,
    ) -> Result<()> {
        ensure!(limit > 0, "Лимит исполнителей должен быть положительным");
        ensure!(
            self.attempts
                .values()
                .all(|a| !matches!(a.state, State::Running)),
            "Восстановите прерванное состояние перед запуском"
        );
        let (tx, rx) = std::sync::mpsc::channel::<(String, State)>();
        let execute = &execute;
        std::thread::scope(|scope| -> Result<()> {
            let mut active = 0;
            loop {
                while active < limit {
                    let Some(node) = self.ready().into_iter().next().cloned() else {
                        break;
                    };
                    let inputs = self.pinned(&node);
                    let attempt = self.attempts.get_mut(&node.id).unwrap();
                    attempt.number = attempt
                        .number
                        .checked_add(1)
                        .context("Переполнение номера попытки")?;
                    attempt.state = State::Running;
                    let feedback = attempt.feedback.clone();
                    save(self)?;
                    let sender = tx.clone();
                    scope.spawn(move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            perform(&node, inputs, &feedback, execute)
                        }));
                        let state = match result {
                            Ok(Ok(patch)) => State::Accepted(patch),
                            Ok(Err(e)) => State::Blocked(e.to_string()),
                            Err(_) => State::Blocked("Исполнитель аварийно завершился".into()),
                        };
                        let _ = sender.send((node.id, state));
                    });
                    active += 1;
                }
                if active == 0 {
                    return Ok(());
                }
                let (id, state) = rx.recv()?;
                active -= 1;
                self.attempts.get_mut(&id).unwrap().state = state;
                if matches!(self.attempts[&id].state, State::Accepted(_))
                    && let Err(error) = self.validate_integration()
                {
                    self.attempts.get_mut(&id).unwrap().state = State::Blocked(error.to_string());
                }
                save(self)?;
                if matches!(self.attempts[&id].state, State::Blocked(_))
                    && let Some(replacement) = on_blocked(self, &id)
                {
                    // Ошибка замены не прерывает обработку независимых ветвей.
                    if let Err(error) = self.replan(&id, replacement)
                        && let State::Blocked(reason) =
                            &mut self.attempts.get_mut(&id).unwrap().state
                    {
                        reason.push_str(&format!("; замена отклонена: {error}"));
                    }
                    save(self)?;
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::task_graph::sample;
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::{Barrier, Mutex};

    fn write_result(node: &Node, dir: &Path, _: &str) -> Result<()> {
        fs::write(dir.join(&node.writes[0]), &node.id)?;
        Ok(())
    }

    #[test]
    fn parallel_limit_dependencies_isolation_and_stable_integration() {
        let graph = Graph::new(vec![
            sample("d", &["a", "b"]),
            sample("c", &[]),
            sample("b", &[]),
            sample("a", &[]),
        ])
        .unwrap();
        let mut parallel = Scheduler::new(graph.clone());
        assert_eq!(
            parallel
                .ready()
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        let first = Barrier::new(2);
        let second = Barrier::new(2);
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let completed = AtomicUsize::new(0);
        let paths = Mutex::new(Vec::new());
        let mut b_first = false;
        parallel
            .run(
                2,
                |node, dir, feedback| {
                    let count = active.fetch_add(1, SeqCst) + 1;
                    peak.fetch_max(count, SeqCst);
                    paths.lock().unwrap().push(dir.to_owned());
                    assert_eq!(fs::read_to_string(dir.join("base.txt"))?, "base");
                    if matches!(node.id.as_str(), "a" | "b") {
                        fs::write(dir.join("scratch"), &node.id)?;
                        first.wait();
                        assert_eq!(fs::read_to_string(dir.join("scratch"))?, node.id);
                        fs::remove_file(dir.join("scratch"))?;
                    }
                    match node.id.as_str() {
                        "a" => {
                            second.wait();
                        }
                        "c" => {
                            assert!(!dir.join("b.txt").exists());
                            second.wait();
                        }
                        "d" => {
                            assert_eq!(completed.load(SeqCst), 2);
                            assert_eq!(fs::read_to_string(dir.join("a.txt"))?, "a");
                            assert_eq!(fs::read_to_string(dir.join("b.txt"))?, "b");
                            assert!(!dir.join("c.txt").exists());
                        }
                        _ => {}
                    }
                    write_result(node, dir, feedback)?;
                    if matches!(node.id.as_str(), "a" | "b") {
                        completed.fetch_add(1, SeqCst);
                    }
                    active.fetch_sub(1, SeqCst);
                    Ok(())
                },
                |s| {
                    b_first |= matches!(s.attempts["b"].state, State::Accepted(_))
                        && matches!(s.attempts["a"].state, State::Running);
                    Ok(())
                },
            )
            .unwrap();
        assert!(b_first);
        assert_eq!(peak.load(SeqCst), 2);
        assert_eq!(active.load(SeqCst), 0);
        let paths = paths.into_inner().unwrap();
        assert_eq!(paths.len(), 4);
        assert_eq!(
            paths
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            4
        );
        assert!(paths.iter().all(|path| !path.exists()));
        let mut serial = Scheduler::new(graph);
        serial.run(1, write_result, |_| Ok(())).unwrap();
        assert_eq!(parallel.integration(), serial.integration());
        assert_eq!(
            parallel
                .integration()
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            ["a", "b", "c", "d"]
        );
    }

    #[test]
    fn resumes_running_attempt_without_repeating_accepted_work() {
        let graph = Graph::new(vec![sample("a", &[]), sample("b", &["a"])]).unwrap();
        let mut scheduler = Scheduler::new(graph);
        let mut saved = Vec::new();
        let interrupted = scheduler.run(1, write_result, |s| {
            saved = s.checkpoint()?;
            if matches!(s.attempts["b"].state, State::Running) {
                bail!("Прерывание после сохранения");
            }
            Ok(())
        });
        assert!(interrupted.is_err());
        let mut restored = Scheduler::restore(&saved).unwrap();
        assert_eq!(restored.ready()[0].id, "b");
        restored
            .run(
                1,
                |node, dir, feedback| {
                    assert_eq!(node.id, "b");
                    assert_eq!(fs::read_to_string(dir.join("a.txt"))?, "a");
                    write_result(node, dir, feedback)
                },
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(restored.attempts["a"].number, 1);
        assert_eq!(restored.attempts["b"].number, 2);
        assert_eq!(restored.integration().len(), 2);
        let again = Scheduler::restore(&restored.checkpoint().unwrap()).unwrap();
        assert_eq!(again.integration(), restored.integration());
        assert!(again.ready().is_empty());
    }

    #[test]
    fn rejects_case_aliases_after_pinning_before_execution() {
        let mut b = sample("b", &["a"]);
        b.inputs.insert("A.txt".into(), "pinned".into());
        let graph = Graph::new(vec![sample("a", &[]), b]).unwrap();
        let mut scheduler = Scheduler::new(graph);
        let calls = AtomicUsize::new(0);
        scheduler
            .run(
                2,
                |node, dir, feedback| {
                    calls.fetch_add(1, SeqCst);
                    write_result(node, dir, feedback)
                },
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(calls.load(SeqCst), 1);
        assert!(matches!(scheduler.attempts["a"].state, State::Accepted(_)));
        assert!(matches!(scheduler.attempts["b"].state, State::Blocked(_)));
    }

    #[test]
    fn rejects_inconsistent_directory_case_before_execution() {
        for (inherited, own) in [
            ("Src/a.txt", "src/b.txt"),
            ("src/Lib/a.txt", "src/lib/b.txt"),
            ("Src/first/a.txt", "src/second/b.txt"),
        ] {
            let mut a = sample("a", &[]);
            a.writes = vec![inherited.into()];
            let mut b = sample("b", &["a"]);
            b.inputs.insert(own.into(), "pinned".into());
            let mut scheduler = Scheduler::new(Graph::new(vec![a, b]).unwrap());
            let calls = AtomicUsize::new(0);
            scheduler
                .run(
                    1,
                    |node, dir, _| {
                        calls.fetch_add(1, SeqCst);
                        if node.id == "a" {
                            let path = dir.join(inherited);
                            fs::create_dir_all(path.parent().unwrap())?;
                            fs::write(path, "inherited")?;
                        }
                        Ok(())
                    },
                    |_| Ok(()),
                )
                .unwrap();
            assert_eq!(calls.load(SeqCst), 1);
            assert!(matches!(scheduler.attempts["a"].state, State::Accepted(_)));
            assert!(matches!(&scheduler.attempts["b"].state,
                State::Blocked(reason) if reason.contains("Конфликт закреплённых входов")));
            scheduler.attempts.get_mut("b").unwrap().state = State::Accepted(Patch::new());
            assert!(Scheduler::restore(&scheduler.checkpoint().unwrap()).is_err());
        }
    }

    #[test]
    fn accepts_consistent_shared_directories_without_spurious_changes() {
        let mut node = sample("a", &[]);
        node.inputs.insert("Src/Lib/a.txt".into(), "first".into());
        node.inputs.insert("Src/Lib/b.txt".into(), "second".into());
        node.inputs.insert("Src/Other/c.txt".into(), "third".into());
        let patch = perform(&node, node.inputs.clone(), "", &|_, _, _| Ok(())).unwrap();
        assert!(patch.is_empty());
    }

    #[test]
    fn rejects_inconsistent_directory_case_across_independent_results() {
        for (first, second, conflicting) in [
            ("Src/a.txt", "Src/b.txt", "src/b.txt"),
            ("src/Lib/a.txt", "src/Lib/b.txt", "src/lib/b.txt"),
            ("Src/first/a.txt", "Src/second/b.txt", "src/second/b.txt"),
        ] {
            let mut a = sample("a", &[]);
            a.writes = vec![first.into()];
            let mut b = sample("b", &[]);
            b.writes = vec![second.into()];
            let mut nodes = vec![a, b];
            let mut scheduler = Scheduler::new(Graph::new(nodes.clone()).unwrap());
            scheduler
                .run(
                    2,
                    |node, dir, feedback| {
                        let path = dir.join(&node.writes[0]);
                        fs::create_dir_all(path.parent().unwrap())?;
                        write_result(node, dir, feedback)
                    },
                    |_| Ok(()),
                )
                .unwrap();
            assert_eq!(scheduler.integration().len(), 2);
            assert!(scheduler.validate_integration().is_ok());
            let restored = Scheduler::restore(&scheduler.checkpoint().unwrap()).unwrap();
            assert_eq!(restored.integration(), scheduler.integration());

            // Оба патча допустимы по отдельности, но их общие каталоги
            // должны иметь одинаковое написание и после объединения.
            nodes[1].writes = vec![conflicting.into()];
            let patch = Patch::from([(conflicting.into(), Some("b".into()))]);
            validate_patch(&nodes[1], &nodes[1].inputs, &patch).unwrap();
            scheduler.attempts.get_mut("b").unwrap().state = State::Accepted(patch);
            assert!(scheduler.validate_integration().is_err());
            let saved = serde_json::to_vec(&(&nodes, &scheduler.attempts)).unwrap();
            assert!(Scheduler::restore(&saved).is_err());
        }
    }

    #[test]
    fn rejects_inconsistent_directory_case_in_final_paths() {
        let mut node = sample("a", &[]);
        node.inputs.insert("Src/a.txt".into(), "original".into());
        node.writes = vec!["src/b.txt".into()];
        let patch = Patch::from([("src/b.txt".into(), Some("new".into()))]);
        assert!(node.permits("src/b.txt"));
        assert!(validate_patch(&node, &node.inputs, &patch).is_err());
    }

    #[test]
    fn rejects_case_aliases_in_results_and_checkpoints() {
        let mut node = sample("a", &[]);
        node.writes = vec!["src".into()];
        let patch = BTreeMap::from([
            ("src/Foo.rs".into(), Some("first".into())),
            ("src/foo.rs".into(), Some("second".into())),
        ]);
        assert!(validate_patch(&node, &node.inputs, &patch).is_err());
        let mut scheduler = Scheduler::new(Graph::new(vec![node]).unwrap());
        let attempt = scheduler.attempts.get_mut("a").unwrap();
        attempt.number = 1;
        attempt.state = State::Accepted(patch);
        assert!(Scheduler::restore(&scheduler.checkpoint().unwrap()).is_err());
    }

    fn check_unchanged_input_conflict(input: &str, written: &str) {
        let mut node = sample("a", &[]);
        node.inputs.insert(input.into(), "original".into());
        node.writes = vec![written.into()];
        let patch = Patch::from([(written.into(), Some("new".into()))]);
        assert!(node.permits(written));
        assert!(validate_patch(&node, &node.inputs, &patch).is_err());

        let mut scheduler = Scheduler::new(Graph::new(vec![node]).unwrap());
        scheduler
            .run(
                1,
                |_, dir, _| {
                    let path = dir.join(written);
                    fs::create_dir_all(path.parent().unwrap())?;
                    fs::File::create_new(path)?.write_all(b"new")?;
                    Ok(())
                },
                |_| Ok(()),
            )
            .unwrap();
        assert!(matches!(scheduler.attempts["a"].state, State::Blocked(_)));
        assert!(scheduler.integration().is_empty());
        scheduler.attempts.get_mut("a").unwrap().state = State::Accepted(patch);
        assert!(Scheduler::restore(&scheduler.checkpoint().unwrap()).is_err());
    }

    #[test]
    fn rejects_case_alias_of_unchanged_input() {
        check_unchanged_input_conflict("src/Foo.rs", "src/foo.rs");
    }

    #[test]
    fn rejects_subtree_under_case_alias_of_unchanged_file() {
        check_unchanged_input_conflict("src/Foo", "src/foo/bar.rs");
    }

    #[test]
    fn restore_checks_inherited_files_and_respects_deletions() {
        let mut b = sample("b", &["a"]);
        b.writes = vec!["a.txt".into()];
        let graph = Graph::new(vec![sample("a", &[]), b]).unwrap();
        let mut scheduler = Scheduler::new(graph);
        scheduler
            .run(
                1,
                |node, dir, feedback| {
                    if node.id == "a" {
                        return write_result(node, dir, feedback);
                    }
                    fs::remove_file(dir.join("a.txt"))?;
                    fs::create_dir(dir.join("a.txt"))?;
                    fs::write(dir.join("a.txt/child"), "new")?;
                    Ok(())
                },
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(scheduler.integration().len(), 2);
        let restored = Scheduler::restore(&scheduler.checkpoint().unwrap()).unwrap();
        assert_eq!(restored.integration(), scheduler.integration());

        let State::Accepted(patch) = &mut scheduler.attempts.get_mut("b").unwrap().state else {
            panic!("Нет результата b");
        };
        assert_eq!(patch.remove("a.txt"), Some(None));
        assert!(Scheduler::restore(&scheduler.checkpoint().unwrap()).is_err());
    }

    #[test]
    fn rejects_undeclared_writes_and_invalid_checkpoints() {
        let graph = Graph::new(vec![
            sample("a", &[]),
            sample("b", &["a"]),
            sample("x", &[]),
        ])
        .unwrap();
        let mut scheduler = Scheduler::new(graph);
        assert!(scheduler.run(0, write_result, |_| Ok(())).is_err());
        scheduler
            .run(
                2,
                |node, dir, feedback| {
                    if node.id == "a" {
                        fs::write(dir.join("base.txt"), "changed")?;
                    }
                    write_result(node, dir, feedback)
                },
                |_| Ok(()),
            )
            .unwrap();
        assert!(matches!(scheduler.attempts["a"].state, State::Blocked(_)));
        assert_eq!(scheduler.attempts["b"].number, 0);
        assert_eq!(scheduler.integration()[0].0, "x");
        scheduler.attempts.get_mut("x").unwrap().state = State::Accepted(BTreeMap::from([(
            "../outside".into(),
            Some("invalid".into()),
        )]));
        assert!(Scheduler::restore(&scheduler.checkpoint().unwrap()).is_err());
    }

    #[test]
    fn detects_canonically_equivalent_names_in_independent_branches() {
        // Составная «src/café.rs» и разложенная «src/cafe\u{301}.rs» формы é
        // канонически эквивалентны: на нормализующей файловой системе это
        // один и тот же файл. Исполнитель должен принять лишь одну ветвь.
        let mut a = sample("a", &[]);
        a.writes = vec!["src/café.rs".into()];
        let mut b = sample("b", &[]);
        b.writes = vec!["src/cafe\u{301}.rs".into()];
        let Ok(graph) = Graph::new(vec![a, b]) else {
            return; // План уже отклонён на этапе построения графа.
        };
        let mut scheduler = Scheduler::new(graph);
        scheduler
            .run(
                2,
                |node, dir, _| {
                    let path = dir.join(&node.writes[0]);
                    fs::create_dir_all(path.parent().unwrap())?;
                    fs::write(path, &node.id)?;
                    Ok(())
                },
                |_| Ok(()),
            )
            .unwrap();
        assert_eq!(
            scheduler
                .integration()
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            ["a"]
        );
    }
}
