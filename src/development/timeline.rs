//! Replay checkpoints share the job's revision, transaction and access policy.
//! Refer to existing messages by prefix length. Never copy prompts, patches or logs.
use super::*;

pub(super) const WINDOW: usize = 512;

// A failed read can reference a filtered project-relative path in the task replay.
// An answered model request can still fail acceptance later.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Operation {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default)]
    pub(super) time: Option<String>,
    #[serde(default)]
    pub(super) stage: Option<Stage>,
    #[serde(default)]
    pub(super) rework: bool,
    #[serde(default)]
    pub(super) iteration: Option<usize>,
    #[serde(default)]
    cpu_us: Option<u64>,
    #[serde(flatten)]
    breakdown: overview::TokenBreakdown,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    partial_tokens: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) session: Option<activity::Session>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip)]
    pub(super) memory: Option<String>,
    pub(super) role: String,
    name: String,
    elapsed_us: u64,
    tokens: Option<u64>,
    cost_micros: Option<u64>,
    pub(super) ok: bool,
}

impl Operation {
    /// One invocation, including incomplete calls. Missing usage stays unknown.
    pub(super) fn writer_progress(&self) -> Option<V> {
        let session = self.session.as_ref()?;
        let mut reads = 0;
        let mut writes = 0;
        let mut failed_writes = 0;
        for tool in &session.tools {
            match (tool.name.as_str(), tool.ok) {
                ("read_file" | "grep_search" | "glob", Some(true)) => reads += 1,
                ("edit" | "write_file", Some(true)) => writes += 1,
                ("edit" | "write_file", Some(false)) => failed_writes += 1,
                _ => {}
            }
        }
        Some(json!({
            "turns":session.turns, "reads_and_searches":reads, "writes":writes,
            "failed_writes":failed_writes, "usage":self.breakdown,
            "partial":self.partial_tokens.unwrap_or(false)
        }))
    }

    pub(super) fn failed_check(&mut self, stage: Stage) {
        self.ok = false;
        self.error = Some(match stage {
            Stage::Develop => "Проверка черновика не пройдена",
            Stage::Plan => "Входная проверка не пройдена",
            _ => "Проверка проекта не пройдена",
        }.into());
    }

    pub(super) fn last_tool_error(&self) -> Option<&activity::Incident> {
        self.session.as_ref()?.incidents.iter().rev()
            .find(|incident| matches!(incident, activity::Incident::ToolError { .. }))
    }

    pub(super) fn analytics_value(&self) -> V {
        let mut item = json!(self);
        if let Some(events) = item.pointer_mut("/session/incidents").and_then(V::as_array_mut) {
            for event in events {
                if let Some(object) = event.as_object_mut() {
                    object.remove("file");
                }
            }
        }
        item
    }
}

// Never persist arbitrary stderr, exception details, model responses or tool arguments.
pub(super) fn diagnostic(name: &str, error: &anyhow::Error) -> String {
    if let Some(reason) = error.downcast_ref::<developer::ReviewError>() {
        return reason.to_string();
    }
    if let Some(reason) = error.downcast_ref::<harness::developer::UnassignedTool>() {
        return reason.to_string();
    }
    if let Some(reason) = error.downcast_ref::<harness::ClientDiagnostic>() {
        return reason.to_string();
    }
    if let Some(limit) = error.downcast_ref::<harness::developer::SessionLimit>() {
        return limit.to_string();
    }
    let message = error.to_string();
    let reason = match message.as_str() {
        emergency::STOPPED | emergency::INTERRUPTED => "Аварийная остановка владельцем",
        "Остановлено владельцем"
        | "Nessy завершил сеанс с ошибкой"
        | "Nessy отклонил доступ к инструменту"
        | "Незавершённый сеанс Nessy"
        | "Нарушена последовательность событий сеанса Nessy"
        | "Набор инструментов Nessy не совпадает с назначением"
        | "Планировщик не вернул краткий план с обоснованием"
        | "Разработчик не прочитал файлы назначения"
        | "Недопустимый запрос проверки черновика"
        | "Проверка черновика не пройдена"
        | "Инструмент вне назначения"
        | "Изменена зависимость только для чтения"
        | "Файл вне назначения"
        | "Каталог вне назначения"
        | "Нужно краткое описание правки"
        | "Исполнитель не смог продолжить после двух рекомендаций"
        | "Удалён файл назначения"
        | "Невалидный JSON модели"
        | "Нет правок. Ожидался JSON с подтверждением готовности или запросом файлов"
        | "Нет правок или явного подтверждения готовности"
        | "Неверный формат решения руководителя"
        | "Недопустимое увеличение лимита сеанса"
        | "При исчерпании лимита нужна рекомендация или увеличение лимита"
        | "Недопустимый этап возврата"
        | "Нужен краткий ответ руководителя"
        | "Вопрос руководителю нужно задать отдельно от правок"
        | "Пустой ответ руководителя по доработке"
        | "Ответ руководителя по доработке превысил 4096 байт"
        | "Модель должна вернуть объект JSON"
        | "Клиент не подтвердил назначенный сеанс Nessy"
        | "Неполный поток клиента или вызов инструментов"
        | "Клиент завершился с ошибкой"
        | "Не удалось запустить клиент"
        | "Слишком большой ответ" => return message,
        s if s.starts_with("Нет прогресса генерации (") => {
            "Тайм-аут генерации"
        }
        s if s.starts_with("Нет первого вывода клиента (") => {
            "Тайм-аут ожидания ответа клиента"
        }
        _ => match name {
            "model" => "Не удалось получить или проверить ответ модели",
            "diff" => "Сбой проверки изменений",
            "check" => "Сбой проверки проекта",
            "github" => "Ошибка обращения к GitHub",
            "budget" => "Операция не допущена по лимитам задачи",
            _ => "Сбой операции",
        },
    };
    reason.into()
}

// The calling thread only. Child processes and provider GPU are not observable.
#[cfg(target_os = "linux")]
fn thread_cpu() -> Option<u64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: ts is writable and clock_gettime retains no pointer.
    (unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) } == 0)
        .then(|| ts.tv_sec as u64 * 1_000_000 + ts.tv_nsec as u64 / 1000)
}
#[cfg(not(target_os = "linux"))]
fn thread_cpu() -> Option<u64> {
    None
}

pub(super) fn measure<T>(
    role: &str,
    name: &str,
    run: impl FnOnce() -> Result<T>,
) -> (Result<T>, Operation) {
    // Provider counters are thread-local. Read them on the calling thread.
    if name == "model" {
        overview::usage();
    }
    let cpu = thread_cpu();
    let started = std::time::Instant::now();
    let result = run();
    let elapsed_us = started.elapsed().as_micros() as u64;
    let cpu_us = thread_cpu()
        .zip(cpu)
        .and_then(|(end, start)| end.checked_sub(start));
    let mut breakdown = if name == "model" {
        overview::take_breakdown()
    } else {
        Default::default()
    };
    let mut stats = json!({"model_calls":1});
    if name == "model" {
        overview::measure(&mut stats, started, None);
    }
    let (id, session, observed) = (name == "model")
        .then(activity::measurement)
        .flatten()
        .unwrap_or_else(|| (uuid::Uuid::new_v4().simple().to_string(), None, None));
    // Never combine a provider total with stream counters. On interruption
    // only the measured prefix is known, including when a retry costs extra.
    let mut tokens = stats["usage"]["tokens"].as_u64();
    let mut partial_tokens = None;
    if tokens.is_none() && breakdown == Default::default()
        && let Some(usage) = observed
    {
        let (measured, total) = usage.observed();
        breakdown = measured;
        tokens = Some(total);
        partial_tokens = Some(true);
    }
    let op = Operation {
        id: Some(id),
        time: Some(now()),
        stage: None,
        rework: false,
        iteration: None,
        cpu_us,
        breakdown,
        partial_tokens,
        session,
        error: result.as_ref().err().map(|e| diagnostic(name, e)),
        memory: None,
        role: role.to_owned(),
        name: name.to_owned(),
        elapsed_us,
        tokens,
        cost_micros: stats["usage"]["cost_micros"].as_u64(),
        ok: result.is_ok(),
    };
    (result, op)
}

#[derive(Serialize, Deserialize)]
pub(super) struct Frame {
    pub(super) seq: u64,
    pub(super) time: String,
    pub(super) from: Option<Stage>,
    pub(super) stage: Stage,
    state: String,
    pub(super) iteration: usize,
    pub(super) kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rework_to: Vec<String>,
    history_len: usize,
    pr: Option<u64>,
    parts: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    depends_on: Vec<Vec<usize>>,
    completed: Vec<usize>,
    running: Vec<usize>,
    failed: Vec<usize>,
    workers: BTreeMap<String, V>,
    #[serde(default)]
    pub(super) operations: Vec<Operation>,
}

impl Job {
    pub(super) fn checkpoint(&self) -> Option<Frame> {
        let last = self.timeline.back();
        let a = &self.adaptation;
        let new_logs = &self.history[last.map_or(0, |e| e.history_len).min(self.history.len())..];
        let from = last.map(|e| e.stage);
        let kind = if last.is_none() {
            if self.rev == 0 { "start" } else { "snapshot" }
        } else if new_logs.iter().any(|e| e["kind"] == "rework") {
            "rework"
        } else if new_logs.iter().any(|e| e["kind"] == "redirect") {
            "redirect"
        } else if new_logs.iter().any(|e| e["kind"] == "consultation") {
            "consultation"
        } else if new_logs.iter().any(|e| e["kind"] == "retry") {
            "retry"
        } else if new_logs.iter().any(|e| e["kind"] == "handoff") {
            "handoff"
        } else if new_logs.iter().any(|e| e["kind"] == "experience") {
            "experience"
        } else if last.is_some_and(|e| e.state != self.state) {
            "state"
        } else if from != Some(self.stage) {
            "stage"
        } else if last.is_some_and(|e| {
            e.workers != self.workers
                || e.parts != a.parts.len()
                || e.depends_on != a.depends_on
                || e.running != a.running
                || e.failed != a.failed
                || e.completed != a.completed
        }) {
            "workers"
        } else if self.pending_operations.iter().any(|op| op.name != "github")
            || !new_logs.is_empty()
            || last.is_some_and(|e| e.iteration != self.iteration || e.pr != self.pr)
        {
            "activity"
        } else {
            // A poll of an unchanged PR is not another step.
            return None;
        };
        Some(Frame {
            seq: self.rev + 1,
            time: now(),
            from,
            stage: self.stage,
            state: self.state.clone(),
            iteration: self.iteration,
            kind: kind.into(),
            rework_to: if kind == "rework"
                && matches!(from, Some(Stage::Check | Stage::Test | Stage::Critic))
                && self.stage == Stage::Develop
                && self.state == "running"
            {
                vec!["lead".into()]
            } else {
                vec![]
            },
            history_len: self.history.len(),
            pr: self.pr,
            parts: a.parts.len(),
            depends_on: a.depends_on.clone(),
            completed: a.completed.clone(),
            running: a.running.clone(),
            failed: a.failed.clone(),
            workers: self.workers.clone(),
            operations: self.pending_operations.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostics_only_store_known_reasons_and_accept_legacy_operations() -> Result<()> {
        let (_, stopped) = measure("lead", "model", || -> Result<()> {
            bail!("Остановлено владельцем")
        });
        assert_eq!(json!(stopped)["error"], "Остановлено владельцем");
        let (_, op) = measure("tester", "model", || -> Result<()> {
            bail!("Невалидный JSON модели")
        });
        assert_eq!(json!(op)["error"], "Невалидный JSON модели");
        let (_, op) = measure("developer", "model", || -> Result<()> {
            bail!("secret tool output")
        });
        let mut saved = json!(op);
        assert!(!saved.to_string().contains("secret"));
        saved.as_object_mut().unwrap().remove("error");
        assert!(serde_json::from_value::<Operation>(saved)?.error.is_none());
        Ok(())
    }

    #[test]
    fn only_the_task_timeline_retains_a_failed_read_path() -> Result<()> {
        let (_, mut op) = measure("tester", "model", || Ok(()));
        op.session = Some(activity::Session {
            visited: vec![],
            model: None,
            resumed: false,
            turns: 2,
            usage_by_turn: vec![],
            retries: 0,
            tools: vec![],
            setup: specialists::Setup::standard("tester"),
            incidents: vec![activity::Incident::ToolError {
                time: now(),
                turn: 1,
                tool: "read_file".into(),
                reason: Some("Файл не найден".into()),
                file: Some("src/other.rs".into()),
            }],
        });
        let usage = op.analytics_value();
        assert!(!usage.to_string().contains("other.rs"));
        assert_eq!(usage["session"]["incidents"][0]["reason"], "Файл не найден");
        assert_eq!(json!(op)["session"]["incidents"][0]["file"], "src/other.rs");
        Ok(())
    }

    #[test]
    fn operation_usage_is_local_and_missing_cost_is_unknown() {
        let (_, op) = measure("tester", "model", || {
            overview::reported(Some(23), Some(7));
            Ok("private output")
        });
        assert_eq!((op.tokens, op.cost_micros), (Some(23), Some(7)));
        assert!(!serde_json::to_string(&op).unwrap().contains("private"));
        let (_, next) = measure("critic", "model", || Ok(()));
        assert_eq!((next.tokens, next.cost_micros), (None, None));
    }

    #[test]
    fn review_returns_to_lead_even_with_retained_parts() -> Result<()> {
        let mut j: Job = serde_json::from_value(json!({
            "id":"a","team":"t","state":"running","stage":"test","tree":"","base":"",
            "head":"","merged":"","feedback":"","tests":"","rev":8,"iteration":2,"retries":0,
            "after":0,"messages":[],"requirements":[],"files":[],"history":[],"pr":null
        }))?;
        j.timeline.push_back(j.checkpoint().unwrap());
        j.adaptation.parts = vec![vec!["a".into()], vec!["b".into()], vec!["c".into()]];
        j.adaptation.depends_on = vec![vec![], vec![], vec![2]];
        j.rework("tester", "fix");
        let targets = |j: &Job| j.checkpoint().unwrap().rework_to;
        assert_eq!(targets(&j), ["lead"]);
        assert!(j.adaptation.awaiting_lead);
        j.adaptation.setbacks = 3;
        assert_eq!(targets(&j), ["lead"]);
        j.adaptation.completed = vec![0];
        j.adaptation.current = 1;
        assert_eq!(targets(&j), ["lead"]);
        j.state = "paused".into();
        assert!(targets(&j).is_empty());
        Ok(())
    }

    #[test]
    fn legacy_snapshot_unchanged_poll_conflict_and_window() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE dev_jobs(id TEXT PRIMARY KEY,team TEXT,rev INTEGER,state TEXT,doc BLOB);",
        )?;
        let mut j: Job = serde_json::from_value(json!({
            "id":"a","team":"t","state":"running","stage":"check","tree":"","base":"",
            "head":"","merged":"","feedback":"","tests":"","rev":8,"iteration":2,"retries":0,
            "after":0,"messages":["private"],"requirements":[],"files":[],"history":[],"pr":null
        }))?;
        assert!(j.timeline.is_empty());
        assert!(j.save(&db).is_err());
        assert!(j.timeline.is_empty());
        assert_eq!(j.rev, 8);
        db.execute("INSERT INTO dev_jobs(id,rev) VALUES('a',8)", [])?;
        j.save(&db)?;
        j.save(&db)?;
        assert_eq!(j.timeline.len(), 1);
        assert_eq!(j.timeline[0].kind, "snapshot");
        assert_eq!(j.timeline[0].seq, 9);
        j.rework("tester", "private feedback");
        j.save(&db)?;
        assert_eq!(j.timeline[1].kind, "rework");
        assert_eq!(j.timeline[1].from, Some(Stage::Check));
        assert_eq!(j.timeline[1].rework_to, ["lead"]);
        assert!(!serde_json::to_string(&j.timeline)?.contains("private"));
        while j.timeline.len() < WINDOW {
            j.iteration += 1;
            j.rev += 1;
            j.timeline.push_back(j.checkpoint().unwrap());
        }
        let first = j.timeline[0].seq;
        j.iteration += 1;
        assert!(j.save(&db).is_err());
        assert_eq!(j.timeline[0].seq, first);
        db.execute("UPDATE dev_jobs SET rev=?", [j.rev])?;
        j.save(&db)?;
        assert_eq!(j.timeline.len(), WINDOW);
        assert!(j.timeline[0].seq > first);
        Ok(())
    }
}
