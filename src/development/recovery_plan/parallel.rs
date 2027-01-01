use super::*;
use std::sync::mpsc;

pub(super) enum Event {
    Scheduled(Vec<V>),
    Progress(Worker),
    Retry(String),
    Consultation(consultation::Event),
}
pub(super) type Report<'a> = dyn FnMut(Event) -> Result<()> + 'a;
pub(super) type Client<'a> = dyn Fn(&V, &str, &V, &mut Report<'_>) -> Result<V> + Sync + 'a;

fn identity(a: &Assignment, solo: bool) -> (String, String) {
    if solo && a.role == Role::Developer {
        return ("developer".into(), "Разработчик".into());
    }
    let (role, title) = match a.role {
        Role::Developer => ("developer", "Разработчик"),
        Role::Tester => ("tester", "Тестировщик"),
        Role::Reviewer => ("reviewer", "Рецензент"),
        Role::Critic => ("critic", "Критик"),
    };
    (format!("{role}#{}", a.slot), format!("{title} {}", a.slot))
}

// Lift the original part dependencies onto the new file owners. A reviewer
// only needs writers of the files it reads, regardless of the lead's order.
#[derive(Default, Clone)]
pub(super) struct Dependencies(BTreeMap<String, Vec<String>>);

impl Dependencies {
    pub(super) fn from_parts(a: &adaptation::Adaptation) -> Self {
        let mut deps = BTreeMap::new();
        for (i, parents) in a.depends_on.iter().enumerate() {
            let mut queue = parents.clone();
            let mut seen = std::collections::BTreeSet::new();
            while let Some(p) = queue.pop() {
                let Some(index) = p.checked_sub(1) else {
                    continue;
                };
                if !seen.insert(index) {
                    continue;
                }
                if let Some(more) = a.depends_on.get(index) {
                    queue.extend(more);
                }
            }
            let paths: Vec<_> = seen
                .iter()
                .filter_map(|&p| a.parts.get(p))
                .flatten()
                .cloned()
                .collect();
            for file in a.parts.get(i).into_iter().flatten() {
                deps.insert(file.clone(), paths.clone());
            }
        }
        Self(deps)
    }

    // A lead may echo the full roster when retrying a failed writer.
    // Preserve independent results only for an unchanged assignment. Explicit
    // rework, changed instructions and contested files still take precedence.
    pub(super) fn reuse_independent(
        &self,
        previous: &[Worker],
        next: &mut [Worker],
        allocation: &mut Allocation,
    ) {
        let mut failed = previous.iter().filter(|w| {
            w.assignment.role == Role::Developer && matches!(w.outcome, Outcome::Failed { .. })
        });
        let requested: Vec<_> = allocation
            .selected
            .iter()
            .map(|&i| &next[i].assignment)
            .filter(|a| a.role == Role::Developer)
            .flat_map(|a| a.files.iter().cloned())
            .collect();
        if !failed.any(|w| w.assignment.files.iter().any(|p| requested.contains(p))) {
            return;
        }
        allocation.selected.retain(|&i| {
            let a = &next[i].assignment;
            if a.role != Role::Developer
                || a.files.iter().any(|p| {
                    allocation.resolved.contains_key(p)
                        || self
                            .0
                            .get(p)
                            .is_some_and(|deps| deps.iter().any(|input| requested.contains(input)))
                })
            {
                return true;
            }
            if let Some(old) = previous.iter().find(|w| {
                let b = &w.assignment;
                b.role == a.role
                    && b.slot == a.slot
                    && b.files == a.files
                    && b.instructions == a.instructions
                    && matches!(w.outcome, Outcome::Proposed { .. } | Outcome::Ready)
            }) {
                next[i].outcome = old.outcome.clone();
                return false;
            }
            true
        });
    }

    // A check skipped for a missing input can run again with its replacement writer.
    pub(super) fn include_blocked(
        &self,
        workers: &mut [Worker],
        selected: &mut Vec<usize>,
    ) -> Result<()> {
        for (i, worker) in workers.iter().enumerate() {
            if matches!(
                worker.outcome,
                Outcome::Failed {
                    kind: temporary_workers::FailureKind::Dependency,
                    ..
                }
            ) && !selected.contains(&i)
            {
                selected.push(i);
            }
        }
        self.schedule(workers, selected)?;
        for &i in selected.iter() {
            workers[i].outcome = Outcome::Pending;
        }
        Ok(())
    }

    fn schedule(
        &self,
        workers: &[Worker],
        selected: &[usize],
    ) -> Result<BTreeMap<usize, Vec<usize>>> {
        let mut deps = BTreeMap::new();
        for &i in selected {
            let a = &workers[i].assignment;
            // A previous failure remains a blocker until that writer is
            // retried or replaced, even during an unrelated assignment.
            let parents: Vec<_> = (0..workers.len())
                .filter(|p| selected.contains(p) || workers[*p].rejected())
                .filter(|&p| {
                    let b = &workers[p].assignment;
                    p != i
                        && b.role == Role::Developer
                        && a.files.iter().any(|path| {
                            if a.role == Role::Developer {
                                self.0
                                    .get(path)
                                    .is_some_and(|paths| paths.iter().any(|x| b.files.contains(x)))
                            } else {
                                b.files.contains(path)
                            }
                        })
                })
                .collect();
            deps.insert(i, parents);
        }
        let mut pending = deps.clone();
        while !pending.is_empty() {
            let n = pending.len();
            let ready: Vec<_> = pending
                .iter()
                .filter(|(_, parents)| parents.iter().all(|p| !pending.contains_key(p)))
                .map(|(&i, _)| i)
                .collect();
            for i in ready {
                pending.remove(&i);
            }
            ensure!(
                pending.len() < n,
                "Назначения создают цикл зависимостей между частями"
            );
        }
        Ok(deps)
    }
}

enum Message {
    Notify(Event, mpsc::Sender<()>),
    Done(usize, Worker, String),
    Panicked,
}

impl RecoveryPlan {
    pub(super) fn dispatch(
        &mut self,
        team: &Team,
        snapshot: &Files,
        allocation: Allocation,
        diagnostic: &str,
        model: &Client<'_>,
        report: &mut Report<'_>,
    ) -> Result<()> {
        let selected = allocation.selected;
        if selected.is_empty() {
            return Ok(());
        }
        let mut queued = self.dependencies.schedule(&self.temporary, &selected)?;
        report(Event::Scheduled(selected.iter().map(|&i| {
            let a = &self.temporary[i].assignment;
            let (key,title) = identity(a, self.solo);
            let waiting_for: Vec<_> = queued[&i].iter().map(|&p| identity(&self.temporary[p].assignment, self.solo).0).collect();
            json!({"key":key,"title":title,"files":a.files,"status":"waiting","waiting_for":waiting_for})
        }).collect()))?;
        let mut inputs = BTreeMap::new();
        let criteria = &self.criteria;
        let project_edits = self.project_edits;
        // Only the coordinator writes the job, including retry checkpoints.
        // Never hold a SQLite transaction while waiting for a model.
        std::thread::scope(|scope| -> Result<()> {
            let (tx, rx) = mpsc::channel();
            while inputs.len() < selected.len() {
                for &i in &selected {
                    let Some(parents) = queued.get(&i) else {
                        continue;
                    };
                    if parents
                        .iter()
                        .any(|p| selected.contains(p) && !inputs.contains_key(p))
                    {
                        continue;
                    }
                    if parents.iter().any(|&p| self.temporary[p].rejected()) {
                        self.temporary[i].outcome = Outcome::Failed {
                            reason: "Не получен результат зависимого назначения".into(),
                            kind: temporary_workers::FailureKind::Dependency,
                        };
                        report(Event::Progress(self.temporary[i].clone()))?;
                        inputs.insert(i, None);
                        queued.remove(&i);
                        continue;
                    }
                    queued.remove(&i);
                    let mut worker = self.temporary[i].clone();
                    let a = &worker.assignment;
                    let mut feedback = diagnostic.to_owned();
                    let mut files: Files = a
                        .files
                        .iter()
                        .map(|p| (p.clone(), snapshot[p].clone()))
                        .collect();
                    if a.role == Role::Developer {
                        if let Some(notes) = allocation.guidance.get(&a.slot) {
                            feedback.push_str(
                                "\nУчти смежные инструкции только в пределах назначенных файлов.\n",
                            );
                            feedback.push_str(&notes.join("\n"));
                        }
                    } else {
                        for changes in Self::edits_effect(&self.saved_edits, snapshot)
                            .into_iter()
                            .chain(
                                self.temporary
                                    .iter()
                                    .filter_map(|w| Self::proposal_effect(w, snapshot)),
                            )
                        {
                            files.extend(changes.into_iter().filter(|(p, _)| a.files.contains(p)));
                        }
                    }
                    report(Event::Progress(worker.clone()))?;
                    let send = tx.clone();
                    scope.spawn(move || {
                        let outcome =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                worker.execute_scoped(
                                    project_edits,
                                    team,
                                    criteria,
                                    &files,
                                    &feedback,
                                    &mut |profile, rule, data| {
                                        model(profile, rule, data, &mut |event| {
                                            let (ack, done) = mpsc::channel();
                                            send.send(Message::Notify(event, ack))
                                                .map_err(|_| anyhow::anyhow!("План остановлен"))?;
                                            done.recv().context("План остановлен")
                                        })
                                    },
                                )
                            }));
                        let _ = send.send(match outcome {
                            Ok(input) => Message::Done(i, worker, input),
                            Err(_) => Message::Panicked,
                        });
                    });
                }
                if inputs.len() == selected.len() {
                    break;
                }
                if queued.values().any(|parents| {
                    parents
                        .iter()
                        .all(|p| !selected.contains(p) || inputs.contains_key(p))
                }) {
                    continue;
                }
                match rx.recv()? {
                    Message::Notify(event, ack) => {
                        report(event)?;
                        let _ = ack.send(());
                    }
                    Message::Done(i, worker, input) => {
                        report(Event::Progress(worker.clone()))?;
                        self.temporary[i] = worker;
                        inputs.insert(i, Some(input));
                    }
                    Message::Panicked => bail!("Ошибка потока исполнителя"),
                }
            }
            Ok(())
        })?;
        // Completion order varies. Keep evidence in the lead's assignment order.
        let attempt = self.attempts.last_mut().unwrap();
        for i in selected {
            let Some(input) = inputs.remove(&i).unwrap() else {
                continue;
            };
            let worker = &self.temporary[i];
            if worker.rejected() {
                use temporary_workers::FailureKind;
                let kind = match worker.outcome {
                    Outcome::Failed {
                        kind: FailureKind::Transport,
                        ..
                    } => "transport",
                    Outcome::Failed {
                        kind: FailureKind::ContextLimit,
                        ..
                    } => "context_limit",
                    Outcome::Failed { .. } => "invalid_response",
                    _ => "rejected",
                };
                attempt
                    .refusals
                    .push(format!("worker:{kind}:{input}:{}", worker.fingerprint()));
            }
            attempt.worker_inputs.push(input);
        }
        Ok(())
    }
}

pub(super) fn report(j: &mut Job, w: &Workspace, db: &Connection, event: Event) -> Result<()> {
    match event {
        Event::Consultation(event) => return event.record(j, db),
        Event::Retry(key) => {
            j.log(
                &key,
                "Повтор вызова после ошибки клиента. Исполнитель не меняется.",
            );
            j.history.last_mut().unwrap()["kind"] = json!("retry");
        }
        Event::Scheduled(assignments) => {
            let rows = j
                .workers
                .get_mut("recovery")
                .unwrap()
                .as_array_mut()
                .unwrap();
            rows[0]["status"] = json!("passed");
            rows.extend(assignments);
        }
        Event::Progress(worker) => {
            let a = &worker.assignment;
            let (key, title) = identity(a, j.adaptation.parts.len() <= 1);
            let (status, message) = match &worker.outcome {
                Outcome::Pending => ("running", "Получил назначение"),
                Outcome::Proposed { .. } => ("passed", "Предложены правки"),
                Outcome::Ready => ("unchanged", "Правок нет"),
                Outcome::Passed { .. } => ("passed", "Проверка пройдена"),
                Outcome::Rejected { .. } => ("failed", "Есть замечания"),
                Outcome::Failed {
                    kind: temporary_workers::FailureKind::Dependency,
                    reason,
                } => ("blocked", reason.as_str()),
                Outcome::Failed { reason, .. } => ("failed", reason.as_str()),
            };
            let rows = j
                .workers
                .get_mut("recovery")
                .unwrap()
                .as_array_mut()
                .unwrap();
            let row = rows
                .iter_mut()
                .find(|r| r["key"] == key)
                .context("Нет назначения")?;
            row["status"] = json!(status);
            if status == "running" && w.safe(&a.instructions).is_ok() {
                j.log("lead", &format!("{title} · {}", a.instructions));
            }
            j.log(&key, message);
            if status == "running" {
                j.history.last_mut().unwrap()["kind"] = json!("handoff");
            }
        }
    }
    j.save(db)
}
