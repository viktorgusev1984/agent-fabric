use super::temporary_workers::{
    Allocation, Assignment, Edit, Files, Outcome, Role, Worker, valid_scope, valid_text,
};
use super::*;
mod parallel;
use parallel::{Client, Event, Report};
mod rounds;
pub(super) use rounds::restore_exhausted;

const MAX_ATTEMPTS: usize = 3;
const LEAD: &str = r#"Пересмотри стратегию после затруднения. Каждое назначение запускает отдельный CLI. При сбое повтори только упавшие назначения, сохрани все пригодные предложения. Для связанных файлов, включая тесты, оставь одного исполнителя. Не дроби задание из-за числа файлов, повторных ошибок или смены раунда. Сохраняй исходное распределение работы. При нехватке контекста уточни минимальный набор файлов исполнителя. Не дублируй предстоящую приёмку. Временная проверка нужна только для конкретного риска до сборки. Объединяй близкие вопросы в одном назначении. Учитывай уже занятые номера и заменяй неудачное назначение в том же слоте. Проверяющие дождутся правок своих файлов. Верни одно решение: {"strategy":"assign","assignments":[{"role":"developer","slot":1,"files":["путь"],"instructions":"задача","reason":"причина"}]} для назначения или замены специалистов, {"strategy":"rework","files":["путь"],"reason":"причина"} для адресной доработки либо {"strategy":"pause","reason":"причина"}. Для developer и tester доступны номера 1–4, для critic и reviewer 1–2. Всего не более 10 назначений вместе с сохранёнными. Области разработчиков не пересекаются. Для каждого назначения можно задать поле setup по каталогу catalog, выбери навыки, инструменты и лимиты для конкретного поручения. По умолчанию действует профиль роли. Не меняй критерии, постоянную команду и права проекта. При повторном отказе или отсутствии прогресса измени подход."#;

#[derive(Deserialize)]
#[serde(tag = "strategy", rename_all = "snake_case", deny_unknown_fields)]
enum Decision {
    Assign { assignments: Vec<Assignment> },
    Rework { files: Vec<String>, reason: String },
    RequestFiles { files: Vec<String>, reason: String },
    Pause { reason: String },
}

#[derive(Clone, Serialize, Deserialize)]
struct Attempt {
    // Полный снимок нужен для сравнения прогресса всего плана.
    input: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    worker_inputs: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    resolved: BTreeMap<String, u8>,
    before: String,
    after: Option<String>,
    strategy: String,
    refusals: Vec<String>,
    repeated_refusal: bool,
    no_progress: bool,
}

// Снимок сохраняется между попытками на одном и том же дереве.
// Старые поля плана сохраняются при чтении и повторной сериализации.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct RecoveryPlan {
    criteria: Vec<String>,
    files: Vec<String>,
    #[serde(default)]
    history: Vec<V>,
    #[serde(default)]
    temporary: Vec<Worker>,
    // Work outside the new scope survives reuse of the same developer slot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    saved_edits: Vec<Edit>,
    #[serde(default)]
    attempts: Vec<Attempt>,
    #[serde(default)]
    round: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous_round: Option<rounds::Summary>,
    #[serde(skip)]
    selection: Vec<String>,
    #[serde(skip)]
    available_bytes: BTreeMap<String, usize>,
    #[serde(default)]
    paused: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    requested: Vec<String>,
    // Rebuilt from the live scheduler and project policy on each attempt.
    #[serde(skip)]
    solo: bool,
    #[serde(skip)]
    project_edits: bool,
    #[serde(skip)]
    handoff: Option<V>,
    #[serde(skip)]
    dependencies: parallel::Dependencies,
    #[serde(skip)]
    current_size: Option<workspace::PatchSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rejected_size: Option<workspace::PatchSize>,
    #[serde(flatten)]
    legacy: BTreeMap<String, V>,
}

impl RecoveryPlan {
    pub(super) fn has_followup_attempt(&self) -> bool {
        self.paused.is_none() && self.attempts.len() + 1 < MAX_ATTEMPTS
    }

    pub(super) fn for_job(j: &Job, requested: Vec<String>) -> Result<Self> {
        let part = stalled_part(&j.adaptation)?;
        let files = part.map_or(&j.files, |i| &j.adaptation.parts[i]);
        Ok(serde_json::from_value(
            json!({"criteria":j.requirements,"files":files,"requested":requested}),
        )?)
    }

    pub(super) fn resume_for_job(
        mut self,
        a: &adaptation::Adaptation,
        allowed: &[String],
    ) -> Option<Self> {
        // Older plans stopped at the boundary of a single part. Retain the
        // proposals, but never derive permissions from a model's explanation.
        if self.attempts.last()?.strategy == "pause"
            && let Some(part) = stalled_part(a).ok()?
            && self.files == a.parts[part]
            && let Some(reason) = &self.paused
        {
            let names: Vec<_> = reason
                .split(|c: char| !c.is_alphanumeric() && !matches!(c, '/' | '_' | '-' | '.'))
                .map(|s| s.trim_end_matches('.'))
                .collect();
            self.requested = a
                .completed
                .iter()
                .flat_map(|&i| &a.parts[i])
                .filter(|p| allowed.contains(p) && names.contains(&p.as_str()))
                .cloned()
                .collect();
            if !self.requested.is_empty() {
                self.paused = None;
                self.attempts.clear();
                return Some(self);
            }
        }
        if (self.rejected_size.is_some() || !self.requested.is_empty())
            && matches!(self.attempts.last()?.strategy.as_str(), "assign" | "rework")
        {
            self.paused = None;
            self.attempts.clear();
            return Some(self);
        }
        self.resume_after_failure()
    }

    fn allow_handoff(&mut self, primary: &[String], snapshot: &Files) -> Result<()> {
        ensure!(
            primary.iter().all(|p| self.files.contains(p))
                && self.files.iter().all(|p| snapshot.contains_key(p)),
            "Изменились границы плана"
        );
        let previous = self
            .files
            .iter()
            .map(|p| (p.clone(), snapshot[p].clone()))
            .collect();
        self.validate(&previous)?;
        let available: Vec<_> = snapshot
            .keys()
            .filter(|p| !primary.contains(p))
            .cloned()
            .collect();
        if !available.is_empty() {
            self.requested.retain(|p| available.contains(p));
            self.handoff = Some(json!({
                "stalled_files":primary,"available_from_completed":available,"requested":self.requested,
                "instructions":"Файлы принятых частей доступны в пределах задачи. Если нужна смежная правка, назначь через assign только нужные файлы разработчику, в первую очередь из requested. Можно использовать свободный номер или заменить назначение. Сохрани готовые правки. Изменённые зависимости будут перепроверены автоматически."
            }));
            self.files = primary.iter().chain(&available).cloned().collect();
        }
        Ok(())
    }

    // A client outage or an invalid assignment does not invalidate other
    // proposals when the owner resumes an interrupted operation.
    pub(super) fn resume_after_failure(mut self) -> Option<Self> {
        let last = self.attempts.last()?;
        let transport = self.temporary.iter().any(|w| {
            matches!(
                w.outcome,
                Outcome::Failed {
                    kind: temporary_workers::FailureKind::Transport,
                    ..
                }
            )
        });
        let invalid = last.strategy == "invalid" && self.temporary.iter().any(Worker::rejected);
        if !invalid && !(transport && matches!(last.strategy.as_str(), "assign" | "rework")) {
            return None;
        }
        self.attempts.clear();
        self.paused = None;
        Some(self)
    }

    // Учитываем итог проверенных правок, а не состав назначения или порядок замен.
    fn proposal_effect(worker: &Worker, snapshot: &Files) -> Option<Files> {
        let Outcome::Proposed { edits, .. } = &worker.outcome else {
            return None;
        };
        Self::edits_effect(edits, snapshot)
    }

    fn edits_effect(edits: &[Edit], snapshot: &Files) -> Option<Files> {
        let mut changed = Files::new();
        for edit in edits {
            let edit = json!(edit);
            let path = edit["path"].as_str()?;
            let old = edit["old"].as_str()?;
            let new = edit["new"].as_str()?;
            let source = snapshot.get(path)?;
            let content = changed
                .entry(path.to_owned())
                .or_insert_with(|| source.clone());
            // Сохранённое предложение могло относиться к другому снимку.
            if old.is_empty() && !content.is_empty()
                || !old.is_empty() && content.matches(old).count() != 1
            {
                return None;
            }
            *content = content.replacen(old, new, 1);
        }
        changed.retain(|path, content| snapshot.get(path) != Some(&*content));
        (!changed.is_empty()).then_some(changed)
    }

    fn fingerprint(&self, snapshot: &Files) -> String {
        let mut results = Vec::new();
        let mut changed = Self::edits_effect(&self.saved_edits, snapshot).unwrap_or_default();
        for worker in &self.temporary {
            if let Some(effect) = Self::proposal_effect(worker, snapshot) {
                // Области разработчиков не пересекаются, поэтому объединение однозначно.
                changed.extend(effect);
            } else {
                results.push(worker.fingerprint());
            }
        }
        if !changed.is_empty() {
            results.push(hash(&json!({"proposed":changed})));
        }
        results.sort();
        hash(&json!(results))
    }

    fn validate(&self, snapshot: &Files) -> Result<()> {
        ensure!(
            (1..=24).contains(&self.criteria.len())
                && self
                    .criteria
                    .iter()
                    .all(|s| valid_text(s) && s.chars().count() <= 1024),
            "Проверьте критерии плана"
        );
        ensure!(
            valid_scope(&self.files, &self.files)
                && self.files.len() == snapshot.len()
                && self.files.iter().all(|p| snapshot.contains_key(p)),
            "Снимок не соответствует разрешённым файлам плана"
        );
        Worker::validate(&self.temporary, &self.files)?;
        ensure!(
            self.saved_edits.is_empty()
                || (self
                    .saved_edits
                    .iter()
                    .all(|edit| !Self::assigned(&self.temporary, &edit.path))
                    && Self::edits_effect(&self.saved_edits, snapshot).is_some()),
            "Сохранённые правки не соответствуют текущему назначению"
        );
        Ok(())
    }

    fn assigned(workers: &[Worker], path: &str) -> bool {
        workers.iter().any(|w| {
            w.assignment.role == Role::Developer
                && w.assignment.files.iter().any(|file| file == path)
        })
    }

    fn check_writers(&self, workers: &[Worker]) -> Result<()> {
        if self.solo {
            let mut writers = workers.iter().filter(|w| w.assignment.role == Role::Developer);
            ensure!(
                writers.nth(1).is_none(),
                "Сохраните единое назначение одного разработчика для связной задачи"
            );
        }
        Ok(())
    }

    fn apply(&mut self, decision: Decision, feedback: &str) -> Result<(Allocation, String)> {
        match decision {
            Decision::Assign { assignments } => {
                let (mut next, mut allocation) =
                    Worker::assign(&self.temporary, assignments, &self.files)?;
                self.check_writers(&next)?;
                self.dependencies
                    .reuse_independent(&self.temporary, &mut next, &mut allocation);
                self.dependencies
                    .include_blocked(&mut next, &mut allocation.selected)?;
                // Explicit reassignment supersedes only that file. Keep the
                // original edit order for multiple anchors in the same file.
                self.saved_edits.retain(|e| !Self::assigned(&next, &e.path));
                for worker in &self.temporary {
                    if let Outcome::Proposed { edits, .. } = &worker.outcome {
                        self.saved_edits.extend(
                            edits
                                .iter()
                                .filter(|e| !Self::assigned(&next, &e.path))
                                .cloned(),
                        );
                    }
                }
                self.temporary = next;
                self.attempts.last_mut().unwrap().strategy = "assign".into();
                Ok((allocation, feedback.into()))
            }
            Decision::Rework { files, reason } => {
                self.check_writers(&self.temporary)?;
                ensure!(
                    valid_text(&reason) && valid_scope(&files, &self.files),
                    "Недопустимая доработка"
                );
                let mut selected = Worker::affected(&self.temporary, &files)?;
                self.dependencies
                    .include_blocked(&mut self.temporary, &mut selected)?;

                self.attempts.last_mut().unwrap().strategy = "rework".into();
                Ok((
                    Allocation {
                        selected,
                        ..Default::default()
                    },
                    format!("{feedback}\n{reason}"),
                ))
            }
            Decision::RequestFiles { files, reason } => {
                ensure!(
                    valid_text(&reason) && valid_scope(&files, &files),
                    "Некорректный запрос файлов"
                );
                self.selection = files;
                self.attempts.last_mut().unwrap().strategy = "request_files".into();
                Ok((Allocation::default(), String::new()))
            }
            Decision::Pause { reason } => {
                ensure!(valid_text(&reason), "Укажите причину паузы");
                self.attempts.last_mut().unwrap().strategy = "pause".into();
                self.paused = Some(reason);
                Ok((Allocation::default(), String::new()))
            }
        }
    }

    fn run(
        &mut self,
        team: &Team,
        snapshot: &Files,
        feedback: &str,
        model: &Client<'_>,
        progress: &mut Report<'_>,
    ) -> Result<()> {
        let index = self.attempts.len() - 1;
        let mut request = json!({
            "catalog":specialists::catalog(),"defaults":team.setups,"brief":team.roles.get("lead"),"criteria":self.criteria,"files":self.files,
            "free_slots":temporary_workers::LIMIT.saturating_sub(self.temporary.len()),
            "feedback":feedback,"temporary":self.temporary.iter().map(|worker| {
                let mut summary = json!(worker);
                summary["outcome"].as_object_mut().unwrap().remove("edits");
                summary
            }).collect::<Vec<_>>(),
            "has_patch":!self.saved_edits.is_empty() || self.temporary.iter().any(|w| Self::proposal_effect(w,snapshot).is_some())
        });
        if self.solo {
            request["developer_guidance"] = json!(
                "У задачи один разработчик. Сохрани его слот и общий набор файлов, включая тесты. Если контекст превышен, выбери нужные файлы в пределах лимита для того же исполнителя. Не создавай дополнительные назначения разработчиков."
            );
        }
        if self.temporary.len() == temporary_workers::LIMIT {
            request["capacity_guidance"] = json!(
                "Свободных мест нет. Используй только существующие пары role и slot из temporary. Для повторной проверки замени отказавшего специалиста в его слоте. Не запускай повторно успешные проверки без изменения их файлов."
            );
        }
        if let Some(handoff) = &self.handoff {
            request["handoff"] = handoff.clone();
        } else if !self.available_bytes.is_empty() {
            request["available_bytes"] = json!(self.available_bytes);
            request["scope_guidance"] = json!(
                r#"files — текущий выбор. Если нужен другой существующий файл проекта, запроси его отдельным решением {"strategy":"request_files","files":["путь"],"reason":"цель"}. Фабрика проверит доступ. Назначай только после подтверждения. Если доступ закрыт, ищи решение в имеющихся файлах."#
            );
        }
        if let Some(previous) = &self.previous_round {
            request["round"] = json!(self.round);
            request["previous_round"] = json!(previous);
            request["strategy_guidance"] = json!(
                "Начат новый раунд. По итогам предыдущего измени конкретные инструкции, состав или границы назначения. Сохрани пригодные предложения. При сбое клиента уменьши объём работы за один вызов. Для превышенного бюджета сначала сократи крупнейшие изменения."
            );
        }
        if !self.project_edits && let Some(size) = &self.current_size {
            request["patch_bytes"] = json!({
                "current":size,"rejected":self.rejected_size,
                "limit":workspace::PATCH_BYTES,"per_file":workspace::PATCH_FILE_BYTES,
                "instructions":"Лимиты действуют на весь патч задачи. Если rejected превышает лимит, переназначь крупные файлы для компактной реализации без дублирования. Укажи бюджет в инструкциях. При переназначении подготовь правки файла заново от текущего снимка, сохрани все критерии и тесты."
            });
        }
        if !self.saved_edits.is_empty() {
            request["saved_files"] = json!(
                self.saved_edits
                    .iter()
                    .map(|e| &e.path)
                    .collect::<std::collections::BTreeSet<_>>()
            );
        }
        request["guidance"] = json!(
            "Нужен непустой патч. ready означает отсутствие правок. При has_patch=false назначь разработчика с конкретными техническими инструкциями, не отправляй пустой результат на проверку. После применения автоматически пройдут сборка, тестирование и критика. При ошибке вызова сохрани готовые правки и переназначь только неудавшуюся роль. Не повторяй отклонённую правку. Для тестов копируй нужные исходники по явному списку без имён локальных каталогов. Пауза нужна при нехватке полномочий или противоречии требований."
        );
        if !self.project_edits && serde_json::to_vec(snapshot)?.len() > workspace::FILE_CONTEXT_BYTES {
            request["file_bytes"] = json!(
                snapshot
                    .iter()
                    .map(|(path, body)| {
                        (
                            path,
                            serde_json::to_vec(body).map_or(usize::MAX, |v| v.len()),
                        )
                    })
                    .collect::<BTreeMap<_, _>>()
            );
            request["max_assignment_bytes"] = json!(workspace::FILE_CONTEXT_BYTES);
        }
        // История попыток и остаток бюджета меняются даже при повторе той же задачи.
        let lead_input = hash(&json!([team.model, LEAD, request]));
        request["attempts"] = json!(&self.attempts[..index]);
        request["remaining"] = json!(MAX_ATTEMPTS - self.attempts.len());
        let failure = |kind: &str| format!("lead:{kind}:{lead_input}");
        let reply = model(&team.model, LEAD, &request, progress).inspect_err(|_| {
            self.attempts[index].refusals.push(failure("transport"));
        })?;
        let decision: Decision = serde_json::from_value(reply).inspect_err(|_| {
            self.attempts[index]
                .refusals
                .push(failure("invalid_response"));
        })?;
        let (allocation, diagnostic) = self.apply(decision, feedback).inspect_err(|_| {
            self.attempts[index]
                .refusals
                .push(failure("invalid_decision"));
        })?;
        let attempt = &mut self.attempts[index];
        attempt.resolved = allocation.resolved.clone();
        self.dispatch(team, snapshot, allocation, &diagnostic, model, progress)
    }

    fn pause_exhausted(&mut self) {
        let detail = match self.attempts.last() {
            Some(a) if a.repeated_refusal => "повторяется отказ по тем же входным данным",
            Some(a) if a.no_progress => "результат не изменился",
            _ if self.temporary.iter().any(Worker::rejected) => {
                "остались неустранённые отказы специалистов"
            }
            _ => "устранение затруднения не подтверждено",
        };
        self.paused = Some(format!(
            "Исчерпаны {MAX_ATTEMPTS} попытки восстановления: {detail}."
        ));
    }

    #[cfg(test)]
    fn attempt(
        &mut self,
        team: &Team,
        snapshot: &Files,
        feedback: &str,
        model: &mut (dyn FnMut(&V, &str, &V) -> Result<V> + Send),
    ) -> Result<()> {
        let model = std::sync::Mutex::new(model);
        self.observed_attempt(
            team,
            snapshot,
            feedback,
            &|profile, rule, data, _| model.lock().unwrap()(profile, rule, data),
            &mut |_| Ok(()),
        )
    }

    fn observed_attempt(
        &mut self,
        team: &Team,
        snapshot: &Files,
        feedback: &str,
        model: &Client<'_>,
        progress: &mut Report<'_>,
    ) -> Result<()> {
        ensure!(self.paused.is_none(), "План приостановлен");
        if self.attempts.len() >= MAX_ATTEMPTS {
            self.pause_exhausted();
            bail!("Исчерпаны попытки восстановления");
        }
        self.validate(snapshot)?;
        ensure!(valid_text(feedback), "Нужно описание затруднения");
        let input = hash(&json!([self.criteria, snapshot]));
        let before = self.fingerprint(snapshot);
        let index = self.attempts.len();
        self.history.push(json!({
            "event":"recovery_before","attempt":index + 1,"input":input,
            "results":before,"feedback":hash(&json!(feedback))
        }));
        self.attempts.push(Attempt {
            input: input.clone(),
            worker_inputs: vec![],
            resolved: BTreeMap::new(),
            before: before.clone(),
            after: None,
            strategy: "invalid".into(),
            refusals: vec![],
            repeated_refusal: false,
            no_progress: false,
        });

        // Завершаем свидетельство и при ошибке транспорта или решения руководителя.
        let result = self.run(team, snapshot, feedback, model, progress);
        let after = self.fingerprint(snapshot);
        let refusals = &self.attempts[index].refusals;
        let previous = &self.attempts[..index];
        // Каждый отказ уже связан со своим входом, а не со всем снимком плана.
        let repeated_refusal = previous
            .iter()
            .any(|a| refusals.iter().any(|r| a.refusals.contains(r)));
        // Результат до попытки мог быть получен на другом снимке.
        let no_progress = previous
            .iter()
            .any(|a| a.input == input && a.after.as_ref() == Some(&after));
        let attempt = &mut self.attempts[index];
        attempt.after = Some(after);
        attempt.repeated_refusal = repeated_refusal;
        attempt.no_progress = no_progress;
        self.history.push(json!({
            "event":"recovery_after","attempt":index + 1,"evidence":attempt
        }));
        // Новое предложение само по себе не подтверждает устранение затруднения.
        // Сохранённый отказ учитывается при паузе, но не считается новым вердиктом.
        if self.paused.is_none() && self.attempts.len() == MAX_ATTEMPTS {
            self.pause_exhausted();
        }
        if let Some(reason) = &self.paused {
            self.history
                .push(json!({"event":"recovery_paused","reason":reason}));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (RecoveryPlan, Team, Files) {
        let plan = serde_json::from_value(json!({
            "criteria":["Первый критерий","Второй критерий"],
            "files":["a.rs","b.rs"],"parts":[["a.rs"],["b.rs"]],
            "history":[{"event":"original"}]
        }))
        .unwrap();
        let team = Team {
            id: "team".into(),
            repository: "owner/repo".into(),
            base: "main".into(),
            model: json!({"client":"test"}),
            prompt: String::new(),
            source: V::Null,
            title: "Команда".into(),
            setups: Default::default(),
            roles: ["lead", "developer", "tester", "critic"]
                .into_iter()
                .map(|role| (role.to_string(), role.to_string()))
                .collect(),
        };
        let files = Files::from([("a.rs".into(), "a".into()), ("b.rs".into(), "b".into())]);
        (plan, team, files)
    }

    fn assignment(role: &str, slot: u8, file: &str) -> V {
        json!({"role":role,"slot":slot,"files":[file],
            "instructions":format!("Проверь {file}"),"reason":"Нужна помощь"})
    }

    #[test]
    fn solo_recovery_rejects_disjoint_writers_before_dispatch() {
        let (mut plan, team, files) = fixture();
        plan.solo = true;
        let split = assign(vec![
            assignment("developer", 1, "a.rs"),
            assignment("developer", 2, "b.rs"),
        ]);
        let error = run(&mut plan, &team, &files, vec![split]).unwrap_err();
        assert!(error.to_string().contains("единое назначение"));
        assert!(plan.temporary.is_empty());
    }

    fn assign(items: Vec<V>) -> V {
        json!({"strategy":"assign","assignments":items})
    }

    fn run(plan: &mut RecoveryPlan, team: &Team, files: &Files, replies: Vec<V>) -> Result<()> {
        let mut replies = replies.into_iter();
        let mut lead = replies.next();
        let assignments = lead
            .as_ref()
            .and_then(|v| v["assignments"].as_array())
            .cloned()
            .unwrap_or_default();
        let mut replies: Vec<_> = replies.map(Some).collect();
        let result = plan.attempt(
            team,
            files,
            "Замечание",
            &mut |model, rule, data| {
                assert_eq!(model, &team.model);
                assert!(!rule.is_empty());
                assert_eq!(data["criteria"].as_array().unwrap().len(), 2);
                if let Some(a) = data.get("assignment") {
                    let scope = a["files"].as_array().unwrap();
                    assert_eq!(data["files"].as_object().unwrap().len(), scope.len());
                    for path in scope {
                        let path = path.as_str().unwrap();
                        assert_eq!(data["files"][path], json!(files[path]));
                    }
                    assert!(!a["instructions"].as_str().unwrap().is_empty());
                }
                if let Some(reply) = lead.take() {
                    return Ok(reply);
                }
                let a = &data["assignment"];
                let i = assignments
                    .iter()
                    .position(|v| v["slot"] == a["slot"] && v["role"] == a["role"])
                    .unwrap_or(assignments.len());
                Ok(replies[i].take().expect("Лишний запрос модели"))
            },
        );
        assert!(
            lead.is_none() && replies.iter().all(Option::is_none),
            "Не все запросы исполнены"
        );
        result
    }

    #[test]
    fn repeating_the_plan_reuses_an_independent_proposal() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let decision = assign(vec![
            assignment("developer", 1, "a.rs"),
            assignment("developer", 2, "b.rs"),
        ]);
        let edit = |path: &str, old: &str| json!({"summary":"fix","edits":[{"path":path,"old":old,"new":"fixed"}]});
        run(
            &mut plan,
            &team,
            &files,
            vec![decision.clone(), edit("a.rs", "a"), V::Null],
        )?;
        assert!(matches!(
            plan.temporary[0].outcome,
            Outcome::Proposed { .. }
        ));
        assert!(matches!(plan.temporary[1].outcome, Outcome::Failed { .. }));
        plan.attempt(&team, &files, "Повтор", &mut |_, _, data| {
            let a = &data["assignment"];
            if a.is_null() {
                return Ok(decision.clone());
            }
            assert_eq!(a["slot"], 2);
            Ok(edit("b.rs", "b"))
        })?;
        assert_eq!(plan.attempts[1].worker_inputs.len(), 1);
        assert!(
            plan.temporary
                .iter()
                .all(|w| matches!(w.outcome, Outcome::Proposed { .. }))
        );
        Ok(())
    }

    #[test]
    fn failed_writer_blocks_only_its_consumer_until_replacement() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let decision = assign(vec![
            assignment("tester", 1, "a.rs"),
            assignment("developer", 1, "a.rs"),
            assignment("developer", 2, "b.rs"),
        ]);
        plan.attempt(&team, &files, "Замечание", &mut |_, _, data| {
            let a = &data["assignment"];
            match a["role"].as_str() {
                None => Ok(decision.clone()),
                Some("developer") if a["slot"] == 2 => Ok(json!({"ready":true})),
                Some("developer") => bail!("Нет связи"),
                _ => panic!("Проверка устаревшего снимка"),
            }
        })?;
        assert_eq!(plan.attempts[0].worker_inputs.len(), 2);
        assert!(matches!(
            plan.temporary[0].outcome,
            Outcome::Failed {
                kind: temporary_workers::FailureKind::Dependency,
                ..
            }
        ));
        assert!(matches!(plan.temporary[2].outcome, Outcome::Ready));
        plan.attempt(
            &team,
            &files,
            "Независимая правка",
            &mut |_, _, data| match data["assignment"]["role"].as_str() {
                None => Ok(assign(vec![assignment("developer", 2, "b.rs")])),
                Some("developer") => Ok(json!({"ready":true})),
                _ => panic!("Проверка до замены разработчика"),
            },
        )?;
        assert_eq!(plan.attempts[1].worker_inputs.len(), 1);
        assert!(plan.temporary[0].rejected());
        plan.attempt(
            &team,
            &files,
            "Исправление",
            &mut |_, _, data| match data["assignment"]["role"].as_str() {
                None => Ok(assign(vec![assignment("developer", 3, "a.rs")])),
                Some("developer") => {
                    Ok(json!({"summary":"fix","edits":[{"path":"a.rs","old":"a","new":"A"}]}))
                }
                Some("tester") => {
                    assert_eq!(data["files"], json!({"a.rs":"A"}));
                    Ok(json!({"verdicts":[true,true],"reason":"ok"}))
                }
                _ => unreachable!(),
            },
        )?;
        assert!(matches!(plan.temporary[0].outcome, Outcome::Passed { .. }));
        assert!(!plan.temporary.iter().any(Worker::rejected));
        Ok(())
    }

    #[test]
    fn dependency_cycle_from_regrouping_does_not_replace_the_plan() -> Result<()> {
        let (mut plan, team, mut files) = fixture();
        files.insert("c.rs".into(), "c".into());
        plan.files.push("c.rs".into());
        plan.dependencies = parallel::Dependencies::from_parts(&adaptation::Adaptation {
            parts: vec![
                vec!["a.rs".into()],
                vec!["b.rs".into()],
                vec!["c.rs".into()],
            ],
            depends_on: vec![vec![], vec![1], vec![2]],
            ..Default::default()
        });
        let mut group = assignment("developer", 1, "a.rs");
        group["files"] = json!(["a.rs", "c.rs"]);
        let cycle = assign(vec![group, assignment("developer", 2, "b.rs")]);
        assert!(run(&mut plan, &team, &files, vec![cycle]).is_err());
        assert!(plan.temporary.is_empty());
        assert_eq!(plan.attempts[0].strategy, "invalid");
        Ok(())
    }

    #[test]
    fn client_retry_does_not_repeat_policy_errors() -> Result<()> {
        let value = retry_call(|retry| {
            if !retry {
                bail!(harness::ClientRunFailure("Сбой".into()));
            }
            Ok(json!(1))
        })?;
        assert_eq!(value, 1);
        assert!(
            retry_call(|retry| {
                assert!(!retry);
                bail!("Отказ политики")
            })
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn recovery_shows_the_candidate_to_the_tester_and_reports_both_handoffs() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let mut events = vec![];
        plan.observed_attempt(
            &team,
            &files,
            "Исправить",
            &|_, _, data, _| match data["assignment"]["role"].as_str() {
                Some("developer") => Ok(
                    json!({"summary":"Правка","edits":[{"path":"a.rs","old":"a","new":"fixed"}]}),
                ),
                Some("tester") => {
                    assert_eq!(data["files"], json!({"a.rs":"fixed"}));
                    Ok(json!({"verdicts":[true,true],"reason":"ok"}))
                }
                _ => Ok(assign(vec![
                    assignment("developer", 4, "a.rs"),
                    assignment("tester", 1, "a.rs"),
                ])),
            },
            &mut |event| {
                if let Event::Progress(worker) = event {
                    events.push(json!(worker.outcome)["status"].clone());
                }
                Ok(())
            },
        )?;
        assert_eq!(events, ["pending", "proposed", "pending", "passed"]);
        assert_eq!(files["a.rs"], "a");
        Ok(())
    }

    #[test]
    fn legacy_boundary_pause_preserves_proposals_and_limits_the_new_assignment() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let mut a = adaptation::Adaptation {
            parts: vec![
                vec!["a.rs".into()],
                vec!["b.rs".into()],
                vec!["pending.rs".into()],
            ],
            completed: vec![1],
            failed: vec![0],
            ..Default::default()
        };
        let allowed: Vec<_> = a.parts.iter().flatten().cloned().collect();
        plan.files = a.parts[0].clone();
        let primary = Files::from([("a.rs".into(), "a".into())]);
        run(
            &mut plan,
            &team,
            &primary,
            vec![
                assign(vec![assignment("developer", 1, "a.rs")]),
                json!({"summary":"first","edits":[{"path":"a.rs","old":"a","new":"first"}]}),
            ],
        )?;
        run(
            &mut plan,
            &team,
            &primary,
            vec![json!({"strategy":"pause","reason":"Need b.rs, pending.rs and external.rs."})],
        )?;
        assert!(plan.clone().resume_for_job(&a, &a.parts[0]).is_none());
        let mut plan = plan.resume_for_job(&a, &allowed).unwrap();
        assert!(plan.paused.is_none() && plan.attempts.is_empty());
        assert_eq!(handoff_candidates(&a, &allowed)?, a.parts[1]);
        assert!(handoff_candidates(&a, &a.parts[0]).is_err());
        plan.allow_handoff(&a.parts[0], &files)?;
        assert_eq!(plan.handoff.as_ref().unwrap()["requested"], json!(["b.rs"]));
        assert!(!valid_scope(&a.parts[2], &plan.files));
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![assignment("developer", 1, "b.rs")]),
                json!({"summary":"second","edits":[{"path":"b.rs","old":"b","new":"second"}]}),
            ],
        )?;
        assert_eq!(plan.saved_edits.len(), 1);
        assert_eq!(plan.saved_edits[0].path, "a.rs");
        a.running.push(2);
        assert!(stalled_part(&a).is_err());
        Ok(())
    }

    #[test]
    fn only_changed_handoffs_reopen_transitive_consumers() -> Result<()> {
        let a = adaptation::Adaptation {
            parts: ["root", "child", "grandchild", "independent", "failed"]
                .map(|p| vec![p.to_owned()])
                .into(),
            depends_on: vec![vec![], vec![1], vec![2], vec![], vec![]],
            completed: vec![0, 1, 2, 3],
            failed: vec![4],
            ..Default::default()
        };
        let mut changed = Files::from([("failed".into(), "fix".into())]);
        assert_eq!(completion(&a, 4, &changed)?, (vec![0, 1, 2, 3, 4], vec![]));
        changed.insert("root".into(), "updated".into());
        assert_eq!(completion(&a, 4, &changed)?, (vec![0, 3, 4], vec![1]));
        changed.remove("failed");
        assert_eq!(completion(&a, 4, &changed)?, (vec![0, 3], vec![1]));
        Ok(())
    }

    #[test]
    fn recovery_preserves_accepted_siblings_and_obeys_dependencies() -> Result<()> {
        let mut a = adaptation::Adaptation {
            parts: vec![
                vec!["a.rs".into()],
                vec!["b.rs".into()],
                vec!["c.rs".into()],
            ],
            depends_on: vec![vec![], vec![], vec![1, 2]],
            completed: vec![1, 0],
            failed: vec![2],
            ..Default::default()
        };
        assert_eq!(stalled_part(&a)?, Some(2));
        a.completed = vec![0];
        assert!(stalled_part(&a).is_err());
        a.failed = vec![0, 1];
        assert_eq!(stalled_part(&a)?, Some(1));
        Ok(())
    }

    #[test]
    fn recovery_caps_worker_inputs_independently_of_the_local_tree() -> Result<()> {
        let (mut plan, team, mut files) = fixture();
        files.insert("a.rs".into(), "x".repeat(75_000));
        files.insert("b.rs".into(), "y".repeat(75_000));
        let mut large = assignment("developer", 1, "a.rs");
        large["files"] = json!(["a.rs", "b.rs"]);
        run(&mut plan, &team, &files, vec![assign(vec![large])])?;
        assert!(plan.temporary[0].rejected());
        assert!(plan.attempts[0].refusals[0].contains("context_limit"));
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![
                    assignment("developer", 1, "a.rs"),
                    assignment("developer", 2, "b.rs"),
                ]),
                json!({"ready":true}),
                json!({"ready":true}),
            ],
        )?;
        assert_eq!(plan.attempts[1].worker_inputs.len(), 2);
        Ok(())
    }

    #[test]
    fn changes_strategy_and_reworks_only_affected_assignments() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let permanent = json!(team);
        let criteria = plan.criteria.clone();
        let ready = json!({"ready":true});
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![
                    assignment("developer", 1, "a.rs"),
                    assignment("developer", 2, "b.rs"),
                ]),
                ready.clone(),
                ready,
            ],
        )?;
        let retained = json!(plan.temporary[1]);
        run(
            &mut plan,
            &team,
            &files,
            vec![
                json!({"strategy":"rework","files":["a.rs"],"reason":"Исправить первый файл"}),
                json!({"summary":"Исправлено","edits":[{"path":"a.rs","old":"a","new":"c"}]}),
            ],
        )?;
        assert!(matches!(
            plan.temporary[0].outcome,
            Outcome::Proposed { .. }
        ));
        assert_eq!(json!(plan.temporary[1]), retained);
        assert_eq!(plan.attempts[0].strategy, "assign");
        assert_eq!(plan.attempts[1].strategy, "rework");
        assert!(!plan.attempts[1].no_progress);
        assert_eq!(plan.criteria, criteria);
        assert_eq!(plan.history[0], json!({"event":"original"}));
        assert_eq!(plan.history.len(), 5);
        assert_eq!(json!(team), permanent);
        assert_eq!(files["a.rs"], "a");
        Ok(())
    }

    #[test]
    fn full_plan_can_replace_a_worker_without_an_extra_slot() -> Result<()> {
        let (mut plan, team, files) = fixture();
        for (role, slots) in [
            ("developer", 2),
            ("tester", 4),
            ("critic", 2),
            ("reviewer", 2),
        ] {
            for slot in 1..=slots {
                let path = if slot % 2 == 1 { "a.rs" } else { "b.rs" };
                let worker = serde_json::from_value(assignment(role, slot, path))?;
                plan.temporary = Worker::assign(&plan.temporary, vec![worker], &plan.files)?.0;
            }
        }
        assert_eq!(plan.temporary.len(), temporary_workers::LIMIT);
        plan.attempt(&team, &files, "retry", &mut |_, _, data| {
            assert_eq!(data["free_slots"], 0);
            assert!(data["capacity_guidance"].is_string());
            Ok(json!({"strategy":"pause","reason":"Проверка лимита"}))
        })?;
        let replacement = serde_json::from_value(assignment("critic", 2, "a.rs"))?;
        let (workers, allocation) =
            Worker::assign(&plan.temporary, vec![replacement], &plan.files)?;
        assert_eq!(workers.len(), temporary_workers::LIMIT);
        assert_eq!(allocation.selected.len(), 1);
        assert_eq!(workers[allocation.selected[0]].assignment.files, ["a.rs"]);
        Ok(())
    }

    #[test]
    fn one_call_covers_new_checks_of_the_same_role_and_files() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let mut second = assignment("tester", 2, "a.rs");
        second["instructions"] = json!("Проверь также границы");
        let pass = json!({"verdicts":[true,null],"reason":"Проверен a.rs"});
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![assignment("tester", 1, "a.rs"), second]),
                pass.clone(),
            ],
        )?;
        assert_eq!(plan.attempts[0].worker_inputs.len(), 1);
        assert_eq!(
            plan.temporary[0].assignment.instructions,
            "Проверь a.rs\nПроверь также границы"
        );
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![
                    assignment("tester", 1, "a.rs"),
                    assignment("tester", 2, "a.rs"),
                ]),
                pass.clone(),
                pass,
            ],
        )?;
        assert_eq!(plan.attempts[1].worker_inputs.len(), 2);
        Ok(())
    }

    #[test]
    fn verdicts_are_independent_and_never_grant_edit_permissions() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let permanent = json!(team);
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![
                    assignment("tester", 1, "a.rs"),
                    assignment("critic", 1, "b.rs"),
                    assignment("reviewer", 1, "a.rs"),
                    assignment("reviewer", 2, "b.rs"),
                ]),
                json!({"verdicts":[true],"reason":"Неполный ответ"}),
                json!({"verdicts":[true,false],"reason":"Нет проверки"}),
                json!({"verdicts":[true,true],"reason":"Проверено"}),
                json!({"verdicts":[true,true],"reason":"Проверено","edits":[]}),
            ],
        )?;
        assert!(matches!(plan.temporary[0].outcome, Outcome::Failed { .. }));
        assert!(matches!(
            plan.temporary[1].outcome,
            Outcome::Rejected { .. }
        ));
        assert!(matches!(plan.temporary[2].outcome, Outcome::Passed { .. }));
        assert!(matches!(plan.temporary[3].outcome, Outcome::Failed { .. }));
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![assignment("developer", 1, "a.rs")]),
                json!({"summary":"Чужой файл","edits":[{"path":"b.rs","old":"b","new":"c"}]}),
            ],
        )?;
        assert!(matches!(plan.temporary[4].outcome, Outcome::Failed { .. }));
        assert_eq!(json!(team), permanent);
        Ok(())
    }

    #[test]
    fn new_slots_take_over_failed_scopes_even_after_legacy_pause() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let pair = |first| {
            assign(vec![
                assignment("developer", first, "a.rs"),
                assignment("developer", first + 1, "b.rs"),
            ])
        };
        run(&mut plan, &team, &files, vec![pair(1), V::Null, V::Null])?;
        assert!(plan.temporary.iter().all(Worker::rejected));
        // A pre-upgrade pause kept the failed slots and two invalid attempts.
        let mut invalid = plan.attempts[0].clone();
        invalid.strategy = "invalid".into();
        plan.attempts.extend([invalid.clone(), invalid]);
        plan.pause_exhausted();
        let saved: RecoveryPlan = serde_json::from_value(json!(plan))?;
        let mut plan = saved.resume_after_failure().unwrap();
        run(
            &mut plan,
            &team,
            &files,
            vec![
                pair(3),
                json!({"summary":"fix","edits":[{"path":"a.rs","old":"a","new":"A"}]}),
                json!({"ready":true}),
            ],
        )?;
        assert_eq!(plan.attempts.len(), 1);
        assert_eq!(json!(plan.attempts[0].resolved), json!({"a.rs":3,"b.rs":4}));
        assert_eq!(Worker::affected(&plan.temporary, &plan.files)?, [0, 1]);
        assert_eq!(plan.temporary.len(), 2);
        assert!(!plan.temporary.iter().any(Worker::rejected));
        assert!(plan.paused.is_none());
        Ok(())
    }

    #[test]
    fn reusing_a_successful_slot_keeps_earlier_edits_through_failure_and_review() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let patch = |p: &str, s: &str| json!({"summary":"fix","edits":[{"path":p,"old":s,"new":s.to_uppercase()}]});
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![
                    assignment("developer", 3, "a.rs"),
                    assignment("developer", 4, "b.rs"),
                ]),
                V::Null,
                patch("b.rs", "b"),
            ],
        )?;
        run(
            &mut plan,
            &team,
            &files,
            vec![assign(vec![assignment("developer", 4, "a.rs")]), V::Null],
        )?;
        let mut plan: RecoveryPlan = serde_json::from_value(json!(plan))?;
        assert_eq!(plan.saved_edits.len(), 1);
        assert_eq!(plan.temporary.len(), 1);
        assert!(plan.temporary[0].rejected());
        let mut calls = 0;
        plan.attempt(&team, &files, "Ошибка", &mut |_, _, data| {
            calls += 1;
            match calls {
                1 => {
                    assert_eq!(data["saved_files"], json!(["b.rs"]));
                    assert_eq!(data["has_patch"], true);
                    let mut tester = assignment("tester", 1, "a.rs");
                    tester["files"] = json!(["a.rs", "b.rs"]);
                    Ok(assign(vec![assignment("developer", 1, "a.rs"), tester]))
                }
                2 => {
                    assert_eq!(data["files"], json!({"a.rs":"a"}));
                    Ok(patch("a.rs", "a"))
                }
                3 => {
                    assert_eq!(data["files"], json!({"a.rs":"A","b.rs":"B"}));
                    Ok(json!({"verdicts":[true,true],"reason":"ok"}))
                }
                _ => unreachable!(),
            }
        })?;
        assert_eq!(calls, 3);
        assert_eq!(plan.saved_edits.len(), 1);
        plan.apply(
            serde_json::from_value(assign(vec![assignment("developer", 2, "b.rs")]))?,
            "Передача",
        )?;
        assert!(plan.saved_edits.is_empty());
        Ok(())
    }

    #[test]
    fn overlapping_new_assignments_keep_one_writer_and_review_the_final_result() -> Result<()> {
        for reverse in [false, true] {
            let (mut plan, team, files) = fixture();
            let mut first = assignment("developer", 1, "a.rs");
            first["instructions"] = json!("Исправить расчёт");
            let mut second = assignment("developer", 2, "a.rs");
            second["instructions"] = json!("Обработать ноль");
            let mut devs = vec![first, second];
            if reverse {
                devs.reverse()
            }
            devs.insert(0, assignment("tester", 1, "a.rs"));
            let mut calls = vec![];
            plan.attempt(&team, &files, "Замечание", &mut |_, _, data| {
                let a = &data["assignment"];
                calls.push(a["role"].clone());
                match a["role"].as_str() {
                    None => Ok(assign(devs.clone())),
                    Some("developer") => {
                        assert_eq!(a["slot"], 1);
                        assert!(
                            data["feedback"]
                                .as_str()
                                .unwrap()
                                .contains("Обработать ноль")
                        );
                        Ok(json!({"summary":"fix","edits":[{"path":"a.rs","old":"a","new":"A"}]}))
                    }
                    _ => {
                        assert_eq!(data["files"], json!({"a.rs":"A"}));
                        Ok(json!({"verdicts":[true,true],"reason":"ok"}))
                    }
                }
            })?;
            assert_eq!(json!(calls), json!([null, "developer", "tester"]));
            assert_eq!(plan.attempts[0].resolved["a.rs"], 1);
            assert!(plan.attempts[0].refusals.is_empty());
        }
        Ok(())
    }

    #[test]
    fn partial_takeover_retries_only_the_remainder_and_preserves_proposals() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let mut both = assignment("developer", 1, "a.rs");
        both["files"] = json!(["a.rs", "b.rs"]);
        run(&mut plan, &team, &files, vec![assign(vec![both]), V::Null])?;
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![assignment("developer", 3, "a.rs")]),
                json!({"summary":"fix","edits":[{"path":"a.rs","old":"a","new":"A"}]}),
                json!({"ready":true}),
            ],
        )?;
        assert_eq!(plan.temporary[0].assignment.files, ["b.rs"]);
        assert!(matches!(plan.temporary[0].outcome, Outcome::Ready));
        let proposal = json!(plan.temporary[1]);
        let mut both = assignment("developer", 4, "b.rs");
        both["files"] = json!(["a.rs", "b.rs"]);
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![both]),
                json!({"summary":"fix","edits":[{"path":"b.rs","old":"b","new":"B"}]}),
            ],
        )?;
        assert_eq!(json!(plan.temporary[0]), proposal);
        assert_eq!(plan.temporary[1].assignment.files, ["b.rs"]);
        assert_eq!(plan.attempts[2].worker_inputs.len(), 1);
        assert!(
            plan.temporary
                .iter()
                .all(|w| matches!(w.outcome, Outcome::Proposed { .. }))
        );
        Ok(())
    }

    #[test]
    fn invalid_decisions_do_not_execute_or_change_assignments() -> Result<()> {
        let mut blank = assignment("tester", 1, "a.rs");
        blank["instructions"] = json!(" ");
        let mut excessive = Vec::new();
        for (role, count) in [
            ("tester", 4),
            ("critic", 2),
            ("reviewer", 2),
            ("developer", 3),
        ] {
            for slot in 1..=count {
                excessive.push(assignment(role, slot, "a.rs"));
            }
        }
        for invalid in [
            assign(vec![]),
            assign(excessive),
            assign(vec![blank]),
            assign(vec![assignment("lead", 1, "a.rs")]),
            assign(vec![assignment("developer", 5, "a.rs")]),
            assign(vec![assignment("tester", 0, "a.rs")]),
            assign(vec![assignment("critic", 3, "a.rs")]),
            assign(vec![assignment("reviewer", 3, "a.rs")]),
            assign(vec![assignment("tester", 1, "outside.rs")]),
            assign(vec![
                assignment("tester", 1, "a.rs"),
                assignment("tester", 1, "b.rs"),
            ]),
            assign(vec![
                assignment("developer", 1, "a.rs"),
                assignment("developer", 2, "outside.rs"),
            ]),
            json!({"strategy":"rework","files":["a.rs"],"reason":"Нет исполнителя"}),
            json!({"strategy":"pause","reason":" "}),
            json!({"strategy":"pause","reason":"Пауза","publish":true}),
        ] {
            let (mut plan, team, files) = fixture();
            assert!(run(&mut plan, &team, &files, vec![invalid]).is_err());
            assert!(plan.temporary.is_empty());
            assert!(plan.paused.is_none());
            assert!(plan.attempts[0].after.is_some());
            assert_eq!(plan.history[1]["event"], "recovery_before");
            assert_eq!(plan.history[2]["event"], "recovery_after");
        }
        let (mut plan, team, files) = fixture();
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![assignment("developer", 1, "a.rs")]),
                json!({"ready":true}),
            ],
        )?;
        let saved = json!(plan.temporary);
        assert!(
            run(
                &mut plan,
                &team,
                &files,
                vec![assign(vec![
                    assignment("developer", 1, "b.rs"),
                    assignment("tester", 5, "a.rs"),
                ])]
            )
            .is_err()
        );
        assert_eq!(json!(plan.temporary), saved);
        Ok(())
    }

    #[test]
    fn replay_detects_repeated_refusal_and_pauses_with_evidence() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let decision = assign(vec![assignment("tester", 1, "a.rs")]);
        for i in 0..MAX_ATTEMPTS {
            assert_eq!(plan.has_followup_attempt(), i + 1 < MAX_ATTEMPTS);
            let reply = json!({"verdicts":[false,true],"reason":format!("Отказ {i}")});
            let saved = serde_json::to_vec(&plan)?;
            let mut replay: RecoveryPlan = serde_json::from_slice(&saved)?;
            run(
                &mut plan,
                &team,
                &files,
                vec![decision.clone(), reply.clone()],
            )?;
            run(&mut replay, &team, &files, vec![decision.clone(), reply])?;
            assert_eq!(json!(plan), json!(replay));
            let evidence = &plan.attempts[i];
            assert!(!evidence.before.is_empty() && evidence.after.is_some());
            assert_eq!(evidence.repeated_refusal, i > 0);
            assert_eq!(evidence.no_progress, i > 0);
        }
        assert!(
            plan.paused
                .as_deref()
                .unwrap()
                .contains("повторяется отказ")
        );
        assert_eq!(plan.history.last().unwrap()["event"], "recovery_paused");
        assert!(run(&mut plan, &team, &files, vec![]).is_err());
        assert_eq!(plan.attempts.len(), MAX_ATTEMPTS);
        Ok(())
    }

    #[test]
    fn repeated_results_require_matching_inputs() -> Result<()> {
        for (role, reply, rejected) in [
            ("developer", json!({"ready":true}), false),
            (
                "tester",
                json!({"verdicts":[true,true],"reason":"Проверено"}),
                false,
            ),
            (
                "critic",
                json!({"verdicts":[false,true],"reason":"Есть замечание"}),
                true,
            ),
        ] {
            let (mut plan, team, mut files) = fixture();
            let decision = assign(vec![assignment(role, 1, "a.rs")]);
            for (i, content) in ["a", "изменено", "a"].into_iter().enumerate() {
                files.insert("a.rs".into(), content.into());
                run(
                    &mut plan,
                    &team,
                    &files,
                    vec![decision.clone(), reply.clone()],
                )?;
                let attempt = &plan.attempts[i];
                assert_eq!(attempt.no_progress, i == 2, "{role}, попытка {i}");
                assert_eq!(attempt.repeated_refusal, rejected && i == 2);
            }
            assert_ne!(plan.attempts[0].input, plan.attempts[1].input);
            assert_eq!(plan.attempts[0].input, plan.attempts[2].input);
            assert_eq!(
                plan.attempts[1].after.as_ref(),
                Some(&plan.attempts[1].before)
            );
        }
        Ok(())
    }

    #[test]
    fn unrelated_file_change_preserves_worker_refusal() -> Result<()> {
        let (mut plan, team, mut files) = fixture();
        let decision = assign(vec![assignment("tester", 1, "a.rs")]);
        let reply = json!({"verdicts":[false,true],"reason":"Есть замечание"});
        run(
            &mut plan,
            &team,
            &files,
            vec![decision.clone(), reply.clone()],
        )?;
        let mut plan: RecoveryPlan = serde_json::from_value(json!(plan))?;
        files.insert("b.rs".into(), "Изменён другой файл".into());
        run(&mut plan, &team, &files, vec![decision, reply])?;
        let first = &plan.attempts[0];
        let second = &plan.attempts[1];
        assert_ne!(first.input, second.input);
        assert_eq!(first.worker_inputs.len(), 1);
        assert_eq!(first.worker_inputs, second.worker_inputs);
        assert_eq!(first.refusals, second.refusals);
        assert!(second.repeated_refusal);
        assert!(!second.no_progress);
        Ok(())
    }

    #[test]
    fn instructions_and_feedback_change_worker_input_but_not_plan_result() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let mut item = assignment("critic", 1, "a.rs");
        let reply = json!({"verdicts":[false,true],"reason":"Есть замечание"});
        run(
            &mut plan,
            &team,
            &files,
            vec![assign(vec![item.clone()]), reply.clone()],
        )?;
        item["instructions"] = json!("Проверь первый критерий отдельно");
        let decision = assign(vec![item]);
        run(
            &mut plan,
            &team,
            &files,
            vec![decision.clone(), reply.clone()],
        )?;
        plan.attempt(
            &team,
            &files,
            "Уточнённое замечание",
            &mut |_, _, data| {
                Ok(if data.get("assignment").is_some() {
                    reply.clone()
                } else {
                    decision.clone()
                })
            },
        )?;
        for pair in plan.attempts.windows(2) {
            assert_eq!(pair[0].input, pair[1].input);
            assert_ne!(pair[0].worker_inputs, pair[1].worker_inputs);
            assert_ne!(pair[0].refusals, pair[1].refusals);
            assert!(!pair[1].repeated_refusal);
            assert!(pair[1].no_progress);
        }
        Ok(())
    }

    #[test]
    fn lead_error_categories_have_distinct_evidence() -> Result<()> {
        let (mut plan, team, files) = fixture();
        assert!(
            plan.attempt(&team, &files, "Замечание", &mut |_, _, _| {
                bail!("Нет связи")
            })
            .is_err()
        );
        assert!(run(&mut plan, &team, &files, vec![json!({})]).is_err());
        assert!(run(&mut plan, &team, &files, vec![assign(vec![])]).is_err());
        for (i, attempt) in plan.attempts.iter().enumerate() {
            assert_eq!(attempt.refusals.len(), 1);
            assert!(attempt.worker_inputs.is_empty());
            assert!(!attempt.repeated_refusal);
            assert_eq!(attempt.no_progress, i > 0);
            assert_eq!(attempt.after.as_ref(), Some(&attempt.before));
            for previous in &plan.attempts[..i] {
                assert_ne!(previous.refusals, attempt.refusals);
            }
        }
        assert!(plan.paused.is_some());
        Ok(())
    }

    #[test]
    fn repeated_lead_failure_requires_matching_task() -> Result<()> {
        let (mut plan, team, files) = fixture();
        for (i, feedback) in ["Замечание", "Уточнение", "Замечание"]
            .into_iter()
            .enumerate()
        {
            assert!(
                plan.attempt(&team, &files, feedback, &mut |_, _, _| {
                    bail!("Нет связи")
                })
                .is_err()
            );
            assert_eq!(plan.attempts[i].repeated_refusal, i == 2);
        }
        assert_eq!(plan.attempts[0].refusals, plan.attempts[2].refusals);
        assert!(
            plan.paused
                .as_deref()
                .unwrap()
                .contains("повторяется отказ")
        );
        Ok(())
    }

    #[test]
    fn worker_transport_and_invalid_reply_are_distinct_failures() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let decision = assign(vec![assignment("tester", 1, "a.rs")]);
        for i in 0..MAX_ATTEMPTS {
            plan.attempt(&team, &files, "Замечание", &mut |_, _, data| {
                if data.get("assignment").is_none() {
                    return Ok(decision.clone());
                }
                if i == 1 {
                    return Ok(json!({}));
                }
                bail!("Нет связи")
            })?;
            assert!(matches!(plan.temporary[0].outcome, Outcome::Failed { .. }));
            assert_eq!(plan.attempts[i].repeated_refusal, i == 2);
        }
        assert_eq!(
            plan.attempts[0].worker_inputs,
            plan.attempts[1].worker_inputs
        );
        assert_ne!(plan.attempts[0].refusals, plan.attempts[1].refusals);
        assert_eq!(plan.attempts[0].refusals, plan.attempts[2].refusals);
        Ok(())
    }

    #[test]
    fn resume_after_transport_keeps_proposals_and_respects_lead_pause() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let decision = assign(vec![
            assignment("developer", 1, "a.rs"),
            assignment("developer", 2, "b.rs"),
        ]);
        plan.attempt(&team, &files, "Замечание", &mut |_, _, data| {
            if data.get("assignment").is_none() {
                return Ok(decision.clone());
            }
            if data["assignment"]["slot"] == 1 {
                return Ok(json!({"summary":"fix","edits":[{"path":"a.rs","old":"a","new":"A"}]}));
            }
            bail!("Нет связи")
        })?;
        plan.pause_exhausted();
        let mut saved: RecoveryPlan = serde_json::from_value(json!(plan))?;
        let resumed = saved.clone().resume_after_failure().unwrap();
        assert_eq!(json!(resumed.temporary), json!(plan.temporary));
        assert!(matches!(
            resumed.temporary[0].outcome,
            Outcome::Proposed { .. }
        ));
        assert!(resumed.attempts.is_empty() && resumed.paused.is_none());
        assert_eq!(resumed.history, plan.history);
        saved.attempts[0].strategy = "pause".into();
        assert!(saved.resume_after_failure().is_none());
        Ok(())
    }

    #[test]
    fn wider_assignment_with_same_edit_is_not_progress() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let mut developer = assignment("developer", 1, "a.rs");
        let proposal = json!({"summary":"Исправлен первый файл","edits":[
            {"path":"a.rs","old":"a","new":"c"}
        ]});
        run(
            &mut plan,
            &team,
            &files,
            vec![assign(vec![developer.clone()]), proposal.clone()],
        )?;
        let first = plan.attempts[0].after.clone();
        let mut plan: RecoveryPlan = serde_json::from_value(json!(plan))?;
        developer["files"] = json!(["a.rs", "b.rs"]);
        run(
            &mut plan,
            &team,
            &files,
            vec![assign(vec![developer.clone()]), proposal],
        )?;
        assert!(matches!(
            plan.temporary[0].outcome,
            Outcome::Proposed { .. }
        ));
        assert_eq!(plan.temporary[0].assignment.files.len(), 2);
        assert_eq!(plan.attempts[1].after, first);
        assert!(plan.attempts[1].no_progress);
        assert!(!plan.attempts[1].repeated_refusal);
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![developer]),
                json!({"summary":"Исправлены оба файла","edits":[
                    {"path":"a.rs","old":"a","new":"c"},
                    {"path":"b.rs","old":"b","new":"d"}
                ]}),
            ],
        )?;
        assert_ne!(plan.attempts[2].after, first);
        assert!(!plan.attempts[2].no_progress);
        assert_eq!(files["a.rs"], "a");
        assert_eq!(files["b.rs"], "b");
        Ok(())
    }

    #[test]
    fn equivalent_edits_do_not_count_as_progress() -> Result<()> {
        let (mut plan, team, files) = fixture();
        let decision = assign(vec![assignment("developer", 1, "a.rs")]);
        run(
            &mut plan,
            &team,
            &files,
            vec![
                decision.clone(),
                json!({"summary":"Прямая замена","edits":[
                    {"path":"a.rs","old":"a","new":"c"}
                ]}),
            ],
        )?;
        let first = plan.attempts[0].after.clone();
        let mut plan: RecoveryPlan = serde_json::from_value(json!(plan))?;
        run(
            &mut plan,
            &team,
            &files,
            vec![
                decision.clone(),
                json!({"summary":"Последовательные замены","edits":[
                    {"path":"a.rs","old":"a","new":"b"},
                    {"path":"a.rs","old":"b","new":"c"}
                ]}),
            ],
        )?;
        assert!(matches!(
            plan.temporary[0].outcome,
            Outcome::Proposed { .. }
        ));
        assert_eq!(plan.attempts[1].after, first);
        assert_eq!(
            plan.attempts[1].after.as_ref(),
            Some(&plan.attempts[1].before)
        );
        assert!(plan.attempts[1].no_progress);
        assert!(!plan.attempts[1].repeated_refusal);
        run(
            &mut plan,
            &team,
            &files,
            vec![
                decision,
                json!({"summary":"Другой результат","edits":[
                    {"path":"a.rs","old":"a","new":"d"}
                ]}),
            ],
        )?;
        assert_ne!(plan.attempts[2].after, first);
        assert!(!plan.attempts[2].no_progress);
        assert!(plan.paused.as_deref().unwrap().contains("не подтверждено"));
        assert_eq!(files["a.rs"], "a");
        Ok(())
    }

    #[test]
    fn exhausted_budget_pauses_with_retained_critic_refusal() -> Result<()> {
        let (mut plan, team, files) = fixture();
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![assignment("critic", 1, "a.rs")]),
                json!({"verdicts":[false,true],"reason":"Первый критерий не выполнен"}),
            ],
        )?;
        let retained = json!(plan.temporary[0]);
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![assignment("tester", 1, "b.rs")]),
                json!({"verdicts":[true,true],"reason":"Проверено"}),
            ],
        )?;
        assert!(plan.paused.is_none());
        run(
            &mut plan,
            &team,
            &files,
            vec![
                assign(vec![assignment("developer", 1, "a.rs")]),
                json!({"summary":"Предложено исправление","edits":[
                    {"path":"a.rs","old":"a","new":"c"}
                ]}),
            ],
        )?;
        assert_eq!(plan.attempts.len(), MAX_ATTEMPTS);
        assert_eq!(json!(plan.temporary[0]), retained);
        assert!(plan.temporary[0].rejected());
        assert!(matches!(
            plan.temporary[2].outcome,
            Outcome::Proposed { .. }
        ));
        let last = plan.attempts.last().unwrap();
        assert!(last.refusals.is_empty());
        assert!(!last.no_progress && !last.repeated_refusal);
        let reason = plan.paused.as_deref().unwrap();
        assert!(reason.contains("Исчерпаны") && reason.contains("отказы"));
        let event = plan.history.last().unwrap();
        assert_eq!(event["event"], "recovery_paused");
        assert_eq!(event["reason"], reason);
        assert!(run(&mut plan, &team, &files, vec![]).is_err());
        assert_eq!(plan.attempts.len(), MAX_ATTEMPTS);
        Ok(())
    }

    #[test]
    fn unchanged_results_and_transport_errors_are_recorded() -> Result<()> {
        let (mut plan, team, files) = fixture();
        for _ in 0..MAX_ATTEMPTS {
            run(
                &mut plan,
                &team,
                &files,
                vec![
                    assign(vec![assignment("developer", 1, "a.rs")]),
                    json!({"ready":true}),
                ],
            )?;
        }
        assert!(plan.attempts[1].no_progress);
        assert!(!plan.attempts[1].repeated_refusal);
        assert!(plan.paused.unwrap().contains("результат не изменился"));
        let (mut plan, team, files) = fixture();
        assert!(
            plan.attempt(&team, &files, "Ошибка", &mut |_, _, _| {
                bail!("Нет связи")
            })
            .is_err()
        );
        assert_eq!(
            plan.attempts[0].after.as_ref(),
            Some(&plan.attempts[0].before)
        );
        assert_eq!(plan.history.len(), 3);
        Ok(())
    }

    #[test]
    fn legacy_plans_and_explicit_pause_preserve_original_fields() -> Result<()> {
        let (mut plan, team, files) = fixture();
        assert!(plan.temporary.is_empty() && plan.attempts.is_empty());
        let legacy = json!(plan);
        run(
            &mut plan,
            &team,
            &files,
            vec![json!({"strategy":"pause","reason":"Нужно уточнение владельца"})],
        )?;
        assert_eq!(plan.paused.as_deref(), Some("Нужно уточнение владельца"));
        let restored: RecoveryPlan = serde_json::from_value(json!(plan))?;
        for field in ["criteria", "files", "parts"] {
            assert_eq!(json!(restored)[field], legacy[field]);
        }
        assert_eq!(restored.history[0], legacy["history"][0]);
        let minimal: RecoveryPlan = serde_json::from_value(json!({
            "criteria":["Критерий"],"files":["a.rs"],"split":false
        }))?;
        assert!(minimal.history.is_empty() && minimal.paused.is_none());
        assert_eq!(json!(minimal)["split"], false);
        Ok(())
    }
}

fn stalled_part(a: &adaptation::Adaptation) -> Result<Option<usize>> {
    ensure!(
        a.running.is_empty(),
        "Дождитесь завершения активных назначений"
    );
    if a.completed.is_empty() && (a.failed.is_empty() || a.parts.len() <= 1) {
        return Ok(None);
    }
    let scheduler = a.schedule()?.context("Нет плана частей")?;
    let ready = scheduler.ready();
    let part = a
        .failed
        .iter()
        .copied()
        .find(|&i| i < a.parts.len() && ready.iter().any(|node| node.id == (i + 1).to_string()))
        .context("Нет доступной части для восстановления")?;
    Ok(Some(part))
}

fn handoff_candidates(a: &adaptation::Adaptation, allowed: &[String]) -> Result<Vec<String>> {
    let paths: Vec<_> = a
        .completed
        .iter()
        .flat_map(|&i| &a.parts[i])
        .cloned()
        .collect();
    ensure!(
        paths.is_empty() || valid_scope(&paths, allowed),
        "Неверная область принятых частей"
    );
    Ok(paths)
}

// Indices in the scheduler are zero-based, dependency IDs are one-based.
// Only net changes invalidate consumers of a previously accepted snapshot.
fn completion(
    a: &adaptation::Adaptation,
    part: usize,
    changed: &Files,
) -> Result<(Vec<usize>, Vec<usize>)> {
    let touched = |i: usize| a.parts[i].iter().any(|p| changed.contains_key(p));
    let transferred: Vec<_> = a
        .completed
        .iter()
        .filter(|&&i| touched(i))
        .map(|&i| i + 1)
        .collect();
    let consumers: Vec<_> = a
        .depends_on
        .iter()
        .enumerate()
        .filter(|(_, parents)| parents.iter().any(|p| transferred.contains(p)))
        .map(|(i, _)| i + 1)
        .collect();
    let mut completed = if consumers.is_empty() {
        a.completed.clone()
    } else {
        a.retained(&[json!(consumers)])
            .context("Не удалось пересмотреть зависимости")?
    };
    if touched(part)
        && !consumers.contains(&(part + 1))
        && a.depends_on
            .get(part)
            .into_iter()
            .flatten()
            .all(|id| completed.contains(&(id - 1)))
    {
        completed.push(part);
    }
    Ok((completed, transferred))
}

fn retry_call(mut call: impl FnMut(bool) -> Result<V>) -> Result<V> {
    match call(false) {
        Err(e) if e.is::<harness::ClientRunFailure>() => call(true),
        other => other,
    }
}

// A recovery round may change the proposed tree only. All normal checks,
// including independent reviewers, still run against the resulting tree.
pub(super) fn recover(
    t: &Team,
    j: &mut Job,
    w: &Workspace,
    db: &Connection,
    meter: analytics::Meter,
) -> Result<()> {
    let part = stalled_part(&j.adaptation)?;
    let primary = part.map_or(&j.files, |i| &j.adaptation.parts[i]);
    ensure!(valid_scope(primary, &j.files), "Неверная область доработки");
    let mut snapshot = w.recovery_snapshot(primary)?;
    let mut plan: RecoveryPlan = match &j.recovery {
        Some(plan) => plan.clone(),
        None => RecoveryPlan::for_job(j, vec![])?,
    };
    ensure!(plan.criteria == j.requirements, "Изменились критерии плана");
    if part.is_some() {
        let candidates = handoff_candidates(&j.adaptation, &j.files)?;
        snapshot.extend(w.handoff_files(&candidates)?);
        plan.allow_handoff(primary, &snapshot)?;
    }
    plan.current_size = Some(w.patch_size(&j.base, &plan.files)?);
    plan.round = plan.round.max(1);
    let feedback = rounds::feedback(&j.feedback);
    let solo = j.adaptation.parts.len() <= 1;
    plan.solo = solo;
    plan.dependencies = parallel::Dependencies::from_parts(&j.adaptation);
    j.iteration += 1;
    let lead_model = j.lead_model(t).clone();
    let developer_model = if solo {
        j.developer_model(t, 0)
    } else {
        j.developer_client.as_ref().unwrap_or(&t.model)
    }.clone();
    let project = w.lead_project(&lead_model)?;
    if part.is_none() && j.files.len() < 24 {
        plan.available_bytes = project
            .inventory
            .into_iter()
            .filter(|(p, _)| !j.files.contains(p))
            .collect();
    }
    j.workers.insert(
        "recovery".into(),
        json!([{"key":"lead","title":"Руководитель","status":"running"}]),
    );
    j.log(
        "lead",
        &format!(
            "Пересматриваю назначение. Раунд {}, попытка {} из {MAX_ATTEMPTS}.",
            plan.round,
            plan.attempts.len() + 1
        ),
    );
    j.save(db)?;
    let sources = std::sync::OnceLock::new();
    let developer_sources = std::sync::OnceLock::new();
    let revision = j.tree.clone();
    plan.project_edits = w.policy.whole_project() && meter.native(&developer_model);
    let initial = j.files.clone();
    let claimed = std::sync::Mutex::new(BTreeMap::<String, String>::new());
    let advice = j.recommendation().map(str::to_owned);
    let repair = repair::context(j);
    let desk = consultation::Desk::new(t, j, meter);
    let result = plan.observed_attempt(
        t,
        &snapshot,
        &feedback,
        &|_, rule, data, report| {
            let mut advised;
            let data = if advice.is_some() || repair.is_some() {
                advised = data.clone();
                if let Some(note) = &advice {
                    advised["owner_advice"] = json!(note);
                }
                if let Some(context) = &repair {
                    advised["repair"] = context.clone();
                }
                &advised
            } else {
                data
            };
            let assignment = &data["assignment"];
            let role = assignment["role"].as_str().unwrap_or("lead");
            let key = match assignment["slot"].as_u64() {
                Some(_) if solo && role == "developer" => role.to_owned(),
                Some(slot) => format!("{role}#{slot}"),
                None => role.to_owned(),
            };
            let model = if matches!(role, "lead" | "critic") {
                &lead_model
            } else if role == "developer" {
                &developer_model
            } else {
                &t.model
            };
            if let Some(files) = data["files"].as_object() {
                for content in files.values() {
                    w.project_text(text(content)?)?;
                }
            }
            let mut draft = Vec::new();
            retry_call(|retry| {
                if retry {
                    report(Event::Retry(key.clone()))?;
                }
                let directory = if role == "lead" {
                    project.directory.as_ref()
                } else {
                    None
                };
                let context = if role == "developer" && w.policy.whole_project() && meter.native(model) {
                    Some(developer_sources.get_or_init(|| w.developer_sources(&revision))
                        .as_ref().map_err(|e| anyhow!("{e}"))?)
                } else if role != "lead" && (meter.native(model) || meter.native(&lead_model)) {
                    Some(sources.get_or_init(|| w.session_sources())
                        .as_ref().map_err(|e| anyhow!("{e}"))?)
                } else {
                    None
                };
                let setup = assignment
                    .get("setup")
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()?
                    .unwrap_or_else(|| t.setup(role));
                desk.run(&key, setup, data.clone(), w, context, (role == "developer" && meter.native(model)).then_some(w), |event| report(Event::Consultation(event)), |data, setup, conversation| {
                    if meter.native(model) {
                        if role == "developer" {
                            let reply = developer::write(
                                model,
                                setup,
                                data,
                                "Complete your assigned outcome. Respect ongoing work by other developers.",
                                context.context("Нет снимка проекта для разработки")?,
                                Some(w),
                                &mut draft,
                                conversation,
                            )?;
                            if w.policy.whole_project() && let Some(edits) = reply["edits"].as_array() {
                                let mut extra = BTreeMap::new();
                                for edit in edits {
                                    let name = text(&edit["path"])?;
                                    if data["files"].get(name).is_some() { continue; }
                                    ensure!(!initial.iter().any(|p| p == name), "Файл занят другим назначением");
                                    extra.insert(name.to_owned(), text(&edit["old"])?.to_owned());
                                }
                                if !extra.is_empty() {
                                    ensure!(w.recovery_snapshot(&extra.keys().cloned().collect::<Vec<_>>())? == extra,
                                        "Изменилась основа дополнительных правок");
                                    let mut taken = claimed.lock().map_err(|_| anyhow!("Ошибка учёта правок"))?;
                                    ensure!(initial.len() + taken.len() + extra.len() <= 24
                                        && extra.keys().all(|p| !taken.contains_key(p)),
                                        "Пересечение назначений или слишком много файлов");
                                    taken.extend(extra);
                                }
                            }
                            Ok(reply)
                        } else {
                            developer::inspect_in(model, setup, data, rule, directory, conversation)
                        }
                    } else {
                        developer::single(model, setup, data, rule, directory)
                    }
                })
            })
        },
        &mut |event| {
            if desk.redirected() && !matches!(event, Event::Consultation(_)) {
                return Ok(());
            }
            parallel::report(j, w, db, event)
        },
    );
    // Keep the accepted file set with its proposal across retries and reviews.
    let additions = claimed.into_inner().map_err(|_| anyhow!("Ошибка учёта правок"))?;
    for (name, old) in additions {
        let Some(worker) = plan.temporary.iter().find(|worker|
            worker.assignment.role == Role::Developer && worker.assignment.files.contains(&name)
        ) else { continue };
        let owner = part.or_else(|| j.adaptation.parts.iter().position(|paths|
            paths.iter().any(|path| worker.assignment.files.contains(path))
        ));
        if let Some(i) = owner {
            j.adaptation.parts[i].push(name.clone());
        }
        plan.files.push(name.clone());
        plan.available_bytes.remove(&name);
        j.files.push(name.clone());
        j.log("developer", &format!("Добавил к проверке файл проекта — {name}"));
        snapshot.insert(name, old);
    }
    if desk.redirected() {
        // The interrupted attempt already consumed a slot. Keep its evidence
        // and any prior proposals if the lead revises this assignment.
        if desk.checkpoint(j, w)? {
            // Previous proposals are relative to the old tree. Retain the job budget.
            j.recovery = None;
            desk.finish(j);
        } else {
            desk.finish_with_plan(j, Some(plan));
        }
        return Ok(());
    }
    j.workers.get_mut("recovery").unwrap()[0]["status"] =
        json!(if result.is_err() { "failed" } else { "passed" });
    let attempt = plan.attempts.len();
    if let Some(record) = plan.attempts.last().filter(|a| !a.resolved.is_empty()) {
        let mut counts = BTreeMap::new();
        for slot in record.resolved.values() {
            *counts.entry(slot).or_insert(0) += 1;
        }
        let owners = counts
            .iter()
            .map(|(slot, n)| {
                if solo {
                    format!("разработчик — {n}")
                } else {
                    format!("разработчик №{slot} — {n}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        j.log("lead", &format!("Конфликт назначений разрешён автоматически. Распределение общих файлов по исполнителям — {owners}."));
    }
    let mut progress = None;
    let decision_error = result.is_err()
        && plan
            .attempts
            .last()
            .is_some_and(|a| a.strategy == "invalid" && !a.refusals.is_empty());
    let apply = result.and_then(|_| -> Result<Option<String>> {
        if !plan.selection.is_empty() {
            projects::revalidate(t, j, &w.policy)?;
            plan.select_files(j, w)?;
            return Ok(None);
        }
        if plan.temporary.iter().any(Worker::rejected)
            || plan
                .attempts
                .last()
                .is_none_or(|a| a.strategy == "pause" || a.no_progress)
        {
            return Ok(None);
        }
        let mut edits: Vec<_> = plan.saved_edits.iter().map(|edit| json!(edit)).collect();
        for worker in &plan.temporary {
            if let Outcome::Proposed {
                edits: proposed, ..
            } = &worker.outcome
            {
                ensure!(
                    RecoveryPlan::proposal_effect(worker, &snapshot).is_some(),
                    "Предложение не изменяет текущий снимок"
                );
                edits.extend(proposed.iter().map(|e| json!(e)));
            }
        }
        if edits.is_empty() {
            return Ok(None);
        }
        projects::revalidate(t, j, &w.policy)?;
        projects::check_paths(
            &w.policy.path_rules(),
            edits.iter().filter_map(|e| e["path"].as_str()),
        )?;
        let tree = w.edit(&plan.files, &V::Array(edits))?;
        if tree == j.tree || tree == j.adaptation.rejected_tree {
            plan.attempts.last_mut().unwrap().no_progress = true;
            j.log(
                "lead",
                "Повтор отклонённого результата. Требуется другой подход.",
            );
            return Ok(None);
        }
        if let Err(e) = w.diff(&j.base) {
            let size = w.patch_size(&j.base, &plan.files)?;
            if size.exceeds_limit() {
                plan.rejected_size = Some(size);
                j.log(
                    "lead",
                    "Общий патч превышает лимит. Передаю размеры файлов для перераспределения.",
                );
                return Ok(None);
            }
            return Err(e);
        }
        if let Some(i) = part {
            let mut changed = w.recovery_snapshot(&plan.files)?;
            changed.retain(|p, body| snapshot.get(p) != Some(body));
            progress = Some((i, completion(&j.adaptation, i, &changed)?));
        }
        Ok(Some(tree))
    });
    j.log(
        "lead",
        &format!(
            "Восстановление — попытка {attempt}, временных специалистов — {}.",
            plan.temporary.len()
        ),
    );
    if let Ok(Some(tree)) = apply {
        j.recovery = None;
        j.tree = tree;
        j.stage = Stage::Check;
        j.tests.clear();
        j.workers.clear();
        if let Some((i, (completed, transferred))) = progress {
            if !transferred.is_empty() {
                j.log("lead", &format!("Переданы файлы из принятых частей {transferred:?} для доработки части {}. Зависимости пересмотрены.", i+1));
                let event = j.history.last_mut().unwrap();
                event["kind"] = json!("handoff");
                event["from_parts"] = json!(transferred);
                event["to_part"] = json!(i + 1);
            }
            j.adaptation.completed = completed;
            j.adaptation.current = j.adaptation.completed.len();
            j.adaptation.failed.retain(|&failed| failed != i);
            if j.adaptation.current < j.adaptation.parts.len() {
                j.stage = Stage::Develop;
            }
        } else {
            j.adaptation.restart();
            j.adaptation.setbacks = 0;
        }
        return Ok(());
    }
    if (apply.is_ok() || decision_error) && plan.renew(j, vec![]) {
        j.recovery = Some(plan);
        return Ok(());
    }
    if let Some(reason) = &plan.paused {
        j.state = "paused".into();
        j.log("lead", reason);
    }
    j.recovery = Some(plan);
    apply.map(|_| ())
}
