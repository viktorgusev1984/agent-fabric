use super::*;

// Интерфейс совместим с cycle::ask, но исполнитель выбирается вызывающей стороной.
pub(super) type Model<'a> = dyn FnMut(&V, &str, &V) -> Result<V> + 'a;
pub(super) type Files = BTreeMap<String, String>;
pub(super) const LIMIT: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Role {
    Developer,
    Tester,
    Critic,
    Reviewer,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Assignment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) setup: Option<specialists::Setup>,
    pub(super) role: Role,
    pub(super) slot: u8,
    pub(super) files: Vec<String>,
    pub(super) instructions: String,
    reason: String,
}

pub(super) fn valid_text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 4096
}

pub(super) fn valid_scope(files: &[String], allowed: &[String]) -> bool {
    (1..=24).contains(&files.len())
        && files.iter().enumerate().all(|(i, path)| {
            workspace::valid(path) && allowed.contains(path) && !files[..i].contains(path)
        })
}

impl Assignment {
    fn same_slot(&self, other: &Self) -> bool {
        self.role == other.role && self.slot == other.slot
    }

    fn validate(&self, allowed: &[String]) -> Result<()> {
        if let Some(setup) = &self.setup {
            setup.validate(if self.role == Role::Developer {
                "developer"
            } else {
                "reviewer"
            })?;
        }
        let limit = match self.role {
            Role::Developer | Role::Tester => 4,
            Role::Critic | Role::Reviewer => 2,
        };
        ensure!((1..=limit).contains(&self.slot), "Превышен лимит роли");
        ensure!(
            valid_scope(&self.files, allowed),
            "Недопустимая область назначения"
        );
        ensure!(
            valid_text(&self.instructions) && valid_text(&self.reason),
            "Нужны инструкции и причина назначения"
        );
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Edit {
    pub(super) path: String,
    old: String,
    new: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    summary: String,
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Verdict {
    verdicts: Vec<Option<bool>>,
    reason: String,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum FailureKind {
    #[default]
    Unknown,
    Transport,
    InvalidResponse,
    ContextLimit,
    Dependency,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Outcome {
    Pending,
    Ready,
    Proposed {
        summary: String,
        edits: Vec<Edit>,
        #[serde(default)]
        result_hash: String,
    },
    Passed {
        verdicts: Vec<Option<bool>>,
        reason: String,
    },
    Rejected {
        verdicts: Vec<Option<bool>>,
        reason: String,
    },
    Failed {
        reason: String,
        #[serde(default)]
        kind: FailureKind,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Worker {
    pub(super) assignment: Assignment,
    pub(super) outcome: Outcome,
}

#[derive(Default)]
pub(super) struct Allocation {
    pub(super) selected: Vec<usize>,
    pub(super) resolved: BTreeMap<String, u8>,
    pub(super) guidance: BTreeMap<u8, Vec<String>>,
}

impl Worker {
    // Сначала проверяется весь новый состав. Ошибка не меняет старые результаты.
    pub(super) fn assign(
        current: &[Self],
        additions: Vec<Assignment>,
        allowed: &[String],
    ) -> Result<(Vec<Self>, Allocation)> {
        ensure!(
            (1..=LIMIT).contains(&additions.len()),
            "Проверьте число назначений"
        );
        let mut next = current.to_vec();
        let mut selected = Vec::new();
        for (i, assignment) in additions.iter().enumerate() {
            assignment.validate(allowed)?;
            ensure!(
                !additions[..i].iter().any(|a| a.same_slot(assignment)),
                "Повторное назначение одной роли"
            );
        }
        for assignment in additions {
            // Only combine new, read-only work in the exact same scope.
            // Existing slots carry independent results and retry history.
            if assignment.role != Role::Developer
                && !current.iter().any(|w| w.assignment.same_slot(&assignment))
            {
                let same = next[current.len()..].iter_mut().find(|w| {
                    let a = &w.assignment;
                    a.role == assignment.role
                        && a.setup == assignment.setup
                        && a.files.len() == assignment.files.len()
                        && a.files.iter().all(|p| assignment.files.contains(p))
                });
                if let Some(worker) = same {
                    let join = |a: &str, b: &str| {
                        if a == b {
                            a.to_owned()
                        } else {
                            format!("{a}\n{b}")
                        }
                    };
                    let a = &mut worker.assignment;
                    let instructions = join(&a.instructions, &assignment.instructions);
                    let reason = join(&a.reason, &assignment.reason);
                    if valid_text(&instructions) && valid_text(&reason) {
                        a.instructions = instructions;
                        a.reason = reason;
                        continue;
                    }
                }
            }
            let index = next
                .iter()
                .position(|w| w.assignment.same_slot(&assignment));
            let worker = Self {
                assignment,
                outcome: Outcome::Pending,
            };
            let i = if let Some(i) = index {
                next[i] = worker;
                i
            } else {
                next.push(worker);
                next.len() - 1
            };
            selected.push(i);
        }
        // Resolve every contested file against the original scopes before
        // trimming any of them. A narrower request wins ties between new
        // developers, regardless of the order in the lead's response.
        let mut allocation = Allocation::default();
        for path in allowed {
            let writers: Vec<_> = next
                .iter()
                .enumerate()
                .filter(|(_, w)| {
                    w.assignment.role == Role::Developer && w.assignment.files.contains(path)
                })
                .collect();
            if writers.len() < 2 {
                continue;
            }
            let (owner, worker) = *writers
                .iter()
                .min_by_key(|(i, w)| {
                    let edited = matches!(&w.outcome, Outcome::Proposed { edits, .. }
                    if edits.iter().any(|e| e.path == *path));
                    (
                        !edited,
                        !selected.contains(i),
                        w.assignment.files.len(),
                        w.assignment.slot,
                    )
                })
                .unwrap();
            let slot = worker.assignment.slot;
            allocation.resolved.insert(path.clone(), slot);
            for (i, other) in writers {
                if i != owner && selected.contains(&i) {
                    let notes = allocation.guidance.entry(slot).or_default();
                    if !notes.contains(&other.assignment.instructions) {
                        notes.push(other.assignment.instructions.clone());
                    }
                }
            }
        }
        // A superseded failure must not veto a replacement's patch. If only
        // part of the failed scope moved, retry its remainder in this batch.
        for (i, worker) in next.iter_mut().enumerate() {
            let a = &mut worker.assignment;
            if a.role != Role::Developer {
                continue;
            }
            let n = a.files.len();
            a.files.retain(|p| {
                allocation
                    .resolved
                    .get(p)
                    .is_none_or(|&slot| slot == a.slot)
            });
            if !a.files.is_empty() && n != a.files.len() && worker.rejected() {
                worker.outcome = Outcome::Pending;
                selected.push(i);
            }
        }
        // Remap the lead's execution order after removing empty assignments.
        let mut indices = vec![None; next.len()];
        let mut workers = Vec::new();
        for (i, worker) in next.into_iter().enumerate() {
            if !worker.assignment.files.is_empty() {
                indices[i] = Some(workers.len());
                workers.push(worker);
            }
        }
        Self::validate(&workers, allowed)?;
        allocation.selected = selected.into_iter().filter_map(|i| indices[i]).collect();
        if !allocation.resolved.is_empty() {
            allocation
                .selected
                .sort_by_key(|&i| workers[i].assignment.role != Role::Developer);
        }
        Ok((workers, allocation))
    }

    pub(super) fn validate(workers: &[Self], allowed: &[String]) -> Result<()> {
        ensure!(workers.len() <= LIMIT, "Слишком много временных назначений");
        for (i, worker) in workers.iter().enumerate() {
            let a = &worker.assignment;
            a.validate(allowed)?;
            for other in &workers[..i] {
                let b = &other.assignment;
                ensure!(!a.same_slot(b), "Повторное назначение одной роли");
                if a.role == Role::Developer && b.role == Role::Developer {
                    ensure!(
                        !a.files.iter().any(|p| b.files.contains(p)),
                        "Области разработчиков пересекаются"
                    );
                }
            }
        }
        Ok(())
    }

    pub(super) fn affected(workers: &[Self], files: &[String]) -> Result<Vec<usize>> {
        let mut selected = Vec::new();
        for path in files {
            let i = workers
                .iter()
                .position(|w| {
                    w.assignment.role == Role::Developer && w.assignment.files.contains(path)
                })
                .context("Для файла не назначен разработчик")?;
            if !selected.contains(&i) {
                selected.push(i);
            }
        }
        Ok(selected)
    }

    pub(super) fn rejected(&self) -> bool {
        matches!(
            self.outcome,
            Outcome::Rejected { .. } | Outcome::Failed { .. }
        )
    }

    // Текст пояснения не должен маскировать повтор того же результата.
    pub(super) fn fingerprint(&self) -> String {
        let effect = match &self.outcome {
            Outcome::Pending => json!("pending"),
            Outcome::Ready => json!("ready"),
            Outcome::Proposed { result_hash, .. } => {
                // Область назначения может расшириться без изменения самого патча.
                return hash(&json!([self.assignment.role, {"result":result_hash}]));
            }
            Outcome::Passed { verdicts, .. } | Outcome::Rejected { verdicts, .. } => {
                json!({"verdicts":verdicts})
            }
            Outcome::Failed { kind, .. } => json!({"failed":kind}),
        };
        let mut files = self.assignment.files.clone();
        files.sort();
        hash(&json!([self.assignment.role, files, effect]))
    }

    fn parse(&self, reply: V, count: usize, files: &Files) -> Result<Outcome> {
        if self.assignment.role == Role::Developer {
            if reply == json!({"ready":true}) {
                return Ok(Outcome::Ready);
            }
            let p: Proposal = serde_json::from_value(reply)?;
            ensure!(
                valid_text(&p.summary) && !p.edits.is_empty(),
                "Нужен непустой патч"
            );
            ensure!(p.edits.len() <= 128, "Слишком много правок");
            // Проверяем предложения на копии снимка, не меняя индекс или рабочую область.
            let mut proposed = files.clone();
            for edit in &p.edits {
                ensure!(
                    self.assignment.files.contains(&edit.path),
                    "Правка вне назначения"
                );
                let content = proposed
                    .get_mut(&edit.path)
                    .context("Нет файла назначения")?;
                ensure!(edit.old != edit.new, "Пустая правка");
                if edit.old.is_empty() {
                    ensure!(content.is_empty(), "Пустой якорь для непустого файла");
                } else {
                    ensure!(
                        content.matches(&edit.old).count() == 1,
                        "Неоднозначный якорь"
                    );
                }
                *content = content.replacen(&edit.old, &edit.new, 1);
            }
            // Исключаем нетронутые файлы и взаимно отменившиеся правки.
            proposed.retain(|path, content| files[path] != *content);
            ensure!(!proposed.is_empty(), "Патч не меняет файлы");
            // BTreeMap задаёт стабильный порядок путей независимо от порядка правок.
            return Ok(Outcome::Proposed {
                summary: p.summary,
                edits: p.edits,
                result_hash: hash(&json!(proposed)),
            });
        }
        let Verdict { verdicts, reason } = serde_json::from_value(reply)?;
        ensure!(
            verdicts.len() == count && verdicts.iter().any(Option::is_some) && valid_text(&reason),
            "Нужен вердикт по каждому критерию"
        );
        Ok(if !verdicts.contains(&Some(false)) {
            Outcome::Passed { verdicts, reason }
        } else {
            Outcome::Rejected { verdicts, reason }
        })
    }

    // Отпечаток запроса сравнивается вместе с результатом отказа, но не входит
    // в отпечаток состояния плана: новые инструкции сами по себе не прогресс.
    #[cfg(test)]
    fn execute(
        &mut self,
        team: &Team,
        criteria: &[String],
        files: &Files,
        feedback: &str,
        model: &mut Model<'_>,
    ) -> String {
        self.execute_scoped(false, team, criteria, files, feedback, model)
    }

    pub(super) fn execute_scoped(
        &mut self,
        project_edits: bool,
        team: &Team,
        criteria: &[String],
        files: &Files,
        feedback: &str,
        model: &mut Model<'_>,
    ) -> String {
        let a = &self.assignment;
        let mut scoped: Files = a
            .files
            .iter()
            .map(|p| (p.clone(), files[p].clone()))
            .collect();
        if !project_edits && !serde_json::to_vec(&scoped)
            .is_ok_and(|bytes| bytes.len() <= workspace::FILE_CONTEXT_BYTES)
        {
            self.outcome = Outcome::Failed {
                reason: "Уточните набор файлов в пределах лимита контекста".into(),
                kind: FailureKind::ContextLimit,
            };
            return hash(&json!(["context_limit", a, scoped]));
        }
        let (base, rule) = match a.role {
            Role::Developer => (
                "developer",
                r#"Предложи правки только назначенных файлов. Верни {"summary":"описание","edits":[{"path":"путь","old":"точный уникальный фрагмент","new":"замена"}]}. Пустой файл нужно создать с old="" и полным содержимым в new. Не упоминай локальные настройки. Только если все требования к назначенным файлам уже выполнены, верни {"ready":true}. Не выполняй команд."#,
            ),
            Role::Tester => ("tester", REVIEW),
            Role::Critic => ("critic", REVIEW),
            Role::Reviewer => ("reviewer", REVIEW),
        };
        let data = json!({
            "assignment":a,"brief":team.roles.get(base),"criteria":criteria,
            "files":scoped,"feedback":feedback
        });
        // Ошибка одного ответа не отменяет и не подменяет вердикты остальных.
        let reply = model(&team.model, rule, &data);
        // Only a native session can supply the coordinator-checked full-file
        // changes. Never infer this capability from a model response.
        if project_edits && self.assignment.role == Role::Developer
            && let Ok(v) = &reply && let Some(edits) = v["edits"].as_array()
        {
            for edit in edits {
                if let (Some(path), Some(old)) = (edit["path"].as_str(), edit["old"].as_str())
                    && !scoped.contains_key(path)
                {
                    self.assignment.files.push(path.to_owned());
                    scoped.insert(path.to_owned(), old.to_owned());
                }
            }
        }
        self.outcome = match reply {
            Ok(reply) => self
                .parse(reply, criteria.len(), &scoped)
                .unwrap_or_else(|_| Outcome::Failed {
                    reason: "Некорректный ответ специалиста".into(),
                    kind: FailureKind::InvalidResponse,
                }),
            Err(error) => Outcome::Failed {
                reason: timeline::diagnostic("model", &error),
                kind: if harness::developer::local_stop(&error)
                    || matches!(error.to_string().as_str(),
                        "Файл вне назначения" | "Каталог вне назначения"
                        | "Изменена зависимость только для чтения" | "Невалидный JSON модели"
                        | "Нужно краткое описание правки" | "Модель должна вернуть объект JSON")
                {
                    FailureKind::InvalidResponse
                } else {
                    FailureKind::Transport
                },
            },
        };
        hash(&V::Array(vec![team.model.clone(), rule.into(), data]))
    }
}

const REVIEW: &str = r#"Независимо проверь назначенные файлы с учётом своей специализации. Верни {"verdicts":[true,false,null],"reason":"обоснование"} с одним значением на каждый критерий по порядку. true означает подтверждение, false — конкретный дефект в назначенных файлах, null — критерий вне области проверки или для вывода нужны другие файлы. Обоснуй замечания. Нужен хотя бы один проверенный критерий. Итоговая проверка всех критериев пройдёт отдельно. Не предлагай правки и не выполняй команд."#;

#[cfg(test)]
mod tests {
    use super::*;

    fn review_fixture() -> (Worker, Team, Files) {
        let worker = Worker {
            assignment: Assignment {
                setup: None,
                role: Role::Tester,
                slot: 1,
                files: vec!["a.rs".into()],
                instructions: "Проверить первый файл".into(),
                reason: "Нужна проверка".into(),
            },
            outcome: Outcome::Pending,
        };
        let team = Team {
            id: "team".into(),
            repository: "owner/repo".into(),
            base: "main".into(),
            model: json!({"client":"test"}),
            prompt: String::new(),
            source: V::Null,
            title: "Команда".into(),
            setups: Default::default(),
            roles: BTreeMap::from([("tester".into(), "Проверить требования".into())]),
        };
        let files = Files::from([("a.rs".into(), "a".into()), ("b.rs".into(), "b".into())]);
        (worker, team, files)
    }

    #[test]
    fn same_scope_keeps_distinct_specialist_permissions() -> Result<()> {
        let (worker, _, _) = review_fixture();
        let mut first = worker.assignment;
        first.setup = Some(specialists::Setup::standard("tester"));
        let mut second = first.clone();
        second.slot = 2;
        let mut setup = specialists::Setup::standard("security");
        setup.tools = vec!["read_file".into()];
        second.setup = Some(setup.clone());
        let allowed = first.files.clone();
        let (workers, allocation) = Worker::assign(&[], vec![first, second.clone()], &allowed)?;
        assert_eq!(allocation.selected, vec![0, 1]);
        assert_eq!(workers[1].assignment.setup, Some(setup));
        second.setup = Some(specialists::Setup::standard("developer"));
        assert!(Worker::assign(&workers, vec![second], &allowed).is_err());
        Ok(())
    }

    #[test]
    fn scoped_review_can_defer_unrelated_criteria_but_not_ignore_a_defect() {
        let (worker, _, files) = review_fixture();
        let review =
            |values: V| worker.parse(json!({"verdicts":values,"reason":"a.rs"}), 2, &files);
        assert!(matches!(
            review(json!([true, null])),
            Ok(Outcome::Passed { .. })
        ));
        assert!(matches!(
            review(json!([null, false])),
            Ok(Outcome::Rejected { .. })
        ));
        assert!(review(json!([null, null])).is_err());
        assert!(review(json!([true])).is_err());
        assert!(review(json!([true, "yes"])).is_err());
    }

    #[test]
    fn refusal_input_tracks_only_the_actual_request() {
        let (mut worker, mut team, mut files) = review_fixture();
        let criteria = ["Критерий".to_string()];
        let reject = |worker: &mut Worker, team: &Team, files: &Files, feedback: &str| {
            let mut expected = String::new();
            let input = worker.execute(
                team,
                &criteria,
                files,
                feedback,
                &mut |model, rule, data| {
                    assert!(data["files"].get("b.rs").is_none());
                    expected = hash(&json!([model, rule, data]));
                    Ok(json!({"verdicts":[false],"reason":"Есть замечание"}))
                },
            );
            assert!(worker.rejected());
            assert_eq!(input, expected);
            input
        };
        let first = reject(&mut worker, &team, &files, "Проверить");
        let result = worker.fingerprint();
        files.insert("b.rs".into(), "Изменён чужой файл".into());
        assert_eq!(reject(&mut worker, &team, &files, "Проверить"), first);
        assert_ne!(reject(&mut worker, &team, &files, "Перепроверить"), first);
        worker.assignment.instructions = "Проверить граничные случаи".into();
        let revised = reject(&mut worker, &team, &files, "Проверить");
        assert_ne!(revised, first);
        files.insert("a.rs".into(), "Изменён назначенный файл".into());
        let changed = reject(&mut worker, &team, &files, "Проверить");
        assert_ne!(changed, revised);
        team.roles
            .insert("tester".into(), "Проверить ошибки".into());
        assert_ne!(reject(&mut worker, &team, &files, "Проверить"), changed);
        assert_eq!(worker.fingerprint(), result);
    }

    #[test]
    fn failure_fingerprint_distinguishes_categories_and_supports_legacy_data() -> Result<()> {
        let (mut worker, team, files) = review_fixture();
        let criteria = ["Критерий".to_string()];
        let input = worker.execute(
            &team,
            &criteria,
            &files,
            "Проверить",
            &mut |_, _, _| bail!("Нет связи"),
        );
        let transport = worker.fingerprint();
        let repeated = worker.execute(
            &team,
            &criteria,
            &files,
            "Проверить",
            &mut |_, _, _| bail!("Истекло время ожидания"),
        );
        assert_eq!(input, repeated);
        assert_eq!(worker.fingerprint(), transport);
        let invalid = worker.execute(
            &team,
            &criteria,
            &files,
            "Проверить",
            &mut |_, _, _| Ok(json!({"verdicts":[],"reason":"Неполный ответ"})),
        );
        assert_eq!(input, invalid);
        assert_ne!(worker.fingerprint(), transport);
        assert!(worker.rejected());
        let restored: Worker = serde_json::from_value(json!(worker))?;
        assert_eq!(restored.fingerprint(), worker.fingerprint());
        worker.outcome = serde_json::from_value(json!({"status":"failed","reason":"Ошибка"}))?;
        assert!(matches!(
            worker.outcome,
            Outcome::Failed {
                kind: FailureKind::Unknown,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn proposal_fingerprint_tracks_only_effective_changes() -> Result<()> {
        let mut worker = Worker {
            assignment: Assignment {
                setup: None,
                role: Role::Developer,
                slot: 1,
                files: vec!["a.rs".into()],
                instructions: "Исправить файл".into(),
                reason: "Нужна доработка".into(),
            },
            outcome: Outcome::Pending,
        };
        let mut files = Files::from([("a.rs".into(), "a".into())]);
        let reply = json!({"summary":"Замена","edits":[
            {"path":"a.rs","old":"a","new":"c"}
        ]});
        worker.outcome = worker.parse(reply.clone(), 1, &files)?;
        let first = worker.fingerprint();

        worker.assignment.files.push("b.rs".into());
        files.insert("b.rs".into(), "b".into());
        worker.outcome = worker.parse(reply, 1, &files)?;
        assert_eq!(worker.fingerprint(), first);

        worker.outcome = worker.parse(
            json!({"summary":"С отменой лишней правки","edits":[
                {"path":"b.rs","old":"b","new":"x"},
                {"path":"a.rs","old":"a","new":"c"},
                {"path":"b.rs","old":"x","new":"b"}
            ]}),
            1,
            &files,
        )?;
        assert_eq!(worker.fingerprint(), first);

        worker.outcome = worker.parse(
            json!({"summary":"Изменены оба файла","edits":[
                {"path":"a.rs","old":"a","new":"c"},
                {"path":"b.rs","old":"b","new":"x"}
            ]}),
            1,
            &files,
        )?;
        assert_ne!(worker.fingerprint(), first);
        Ok(())
    }
}
