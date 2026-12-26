//! Bounded decisions over approved sources. Keep payloads out of public history.
use super::*;
use serde::Deserialize;
mod control;
pub mod device;
pub mod experience;
pub use control::{review, stop, suggest};
mod recovery;
mod sources;
mod targets;
pub mod triggers;
pub use recovery::{recover, start, tick};

#[cfg(test)]
mod tests;

fn boundary(_point: &str) {
    #[cfg(test)]
    tests::interrupt(_point);
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Goal {
    agent: String,
    version: V,
    objective: String,
    scope: String,
    period: String,
    max_age_seconds: u64,
    mode: String,
    sources: Vec<Source>,
    allowed: Vec<String>,
    client: Option<String>,
    handoff: Option<device::Handoff>,
    safe_choice: Option<String>,
    #[serde(default)]
    retry_choice: bool,
    #[serde(default)]
    review_choice: bool,
    check: V,
    budget: Budget,
    #[serde(default)]
    targets: Vec<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    id: String,
    priority: u8,
    note: String,
    #[serde(default)]
    registered: bool,
    snapshot: Option<Snapshot>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    scope: String,
    period: String,
    captured_at: V,
    complete: bool,
    data: V,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Budget {
    steps: u64,
    attempts: u64,
    seconds: u64,
    model_calls: u64,
    tokens: Option<u64>,
    cost_micros: Option<u64>,
}

fn valid(s: &str, n: usize) -> bool {
    !s.trim().is_empty() && s.len() <= n && !s.contains(char::is_control)
}
fn kind(v: &V) -> &'static str {
    match v {
        V::Object(_) => "object",
        V::Array(_) => "array",
        V::Number(_) => "number",
        V::Bool(_) => "boolean",
        V::String(_) => "text",
        V::Null => "null",
    }
}
impl Goal {
    fn validate(&self) -> Result<()> {
        let mut ids = HashSet::new();
        ensure!(
            valid(&self.objective, 2048)
                && valid(&self.scope, 128)
                && valid(&self.period, 64)
                && re!("^[a-z][a-z0-9-]{0,47}$").is_match(&self.agent)
                && matches!(self.mode.as_str(), "ask" | "auto")
                && (!self.review_choice || self.mode == "ask")
                && self.max_age_seconds <= 31_536_000
                && self.budget.seconds <= 86400
                && self.budget.steps <= 256
                && self.budget.attempts <= 16
                && self.budget.model_calls <= 32
                && (1..=16).contains(&self.sources.len()),
            "Проверьте цель, режим и пределы запуска"
        );
        for s in &self.sources {
            ensure!(
                re!("^[a-z][a-z0-9-]{0,47}$").is_match(&s.id)
                    && ids.insert(&s.id)
                    && !(s.registered && s.snapshot.is_some())
                    && valid(&s.note, 512),
                "Неверное описание источника"
            );
        }
        ensure!(
            self.allowed.iter().all(|id| ids.contains(id))
                && self
                    .safe_choice
                    .as_ref()
                    .is_none_or(|id| self.allowed.contains(id))
                && self
                    .targets
                    .iter()
                    .all(|s| re!("^[a-z][a-z0-9-]{0,47}$").is_match(s))
                && self.targets.len() <= 16
                && self.targets.iter().collect::<HashSet<_>>().len() == self.targets.len(),
            "Неизвестный источник или адресат"
        );
        ensure!(
            exact(&self.check, &["expected"])
                || (self.agent == "weekly-report"
                    && exact(&self.check, &["expected", "rows_hash"])
                    && self.check["rows_hash"]
                        .as_str()
                        .is_some_and(|s| re!("^[a-f0-9]{64}$").is_match(s)))
                || (exact(&self.check, &["fields"])
                    && self.check["fields"]
                        .as_object()
                        .is_some_and(|o| !o.is_empty()
                            && o.values().all(|v| matches!(
                                v.as_str(),
                                Some("number" | "object" | "array" | "boolean" | "text")
                            )))),
            "Задайте независимый эталон expected или обязательные поля fields"
        );
        if self.agent == "weekly-report" {
            pipeline::week(&self.period)?;
        }
        Ok(())
    }
    fn matches(&self, v: &V) -> bool {
        if let Some(fields) = self.check["fields"].as_object() {
            fields.iter().all(|(k, t)| t == kind(&v[k]))
        } else if self.agent == "weekly-report" {
            let expected = &self.check["expected"];
            if pipeline::equal(v, expected) {
                return true;
            }
            // Converting each duration to hours before summing can round
            // one float away from converting the summed duration once.
            let (Some(a), Some(b)) = (v["avg_hours"].as_f64(), expected["avg_hours"].as_f64())
            else {
                return false;
            };
            if a <= 0.0 || b <= 0.0 || a.to_bits().abs_diff(b.to_bits()) != 1 {
                return false;
            }
            let mut adjusted = expected.clone();
            adjusted["avg_hours"] = v["avg_hours"].clone();
            pipeline::equal(v, &adjusted)
        } else {
            v == &self.check["expected"]
        }
    }
}

fn save(db: &Connection, d: &V) -> Result<()> {
    db.execute("INSERT INTO goal_runs(id,status,doc) VALUES(?,?,?) ON CONFLICT(id) DO UPDATE SET status=excluded.status,doc=excluded.doc",
        params![text(&d["id"])?,text(&d["status"])?,serde_json::to_vec(d)?])?;
    Ok(())
}
fn finish(d: &mut V, code: &str, reason: &str) {
    d["status"] = json!(if code == "verified" {
        "succeeded"
    } else {
        "stopped"
    });
    d["code"] = json!(code);
    d["reason"] = json!(reason);
    d["finished"] = json!(now());
    if let Some(items) = d.get_mut("suggestions").and_then(V::as_array_mut) {
        for p in items
            .iter_mut()
            .filter(|p| p["kind"] == "once" && p["status"] == "proposed")
        {
            p["status"] = json!("closed");
        }
    }
}
fn read(db: &Connection, id: &str) -> Result<V> {
    let raw: Vec<u8> = db
        .query_row("SELECT doc FROM goal_runs WHERE id=?", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| absent("Запуск цели не найден"))?;
    let mut d: V = serde_json::from_slice(&raw)?;
    if (d["status"] == "waiting_device"
        || d["status"] == "waiting"
        || d["status"] == "paused"
        || d["code"] == "delivery_unconfirmed")
        && pipeline::instant(&d["deadline"])? <= Utc::now()
    {
        recovery::clear(db, id)?;
        let partial = d["status"] == "partial";
        finish(&mut d, "budget_exhausted", "Срок запуска истёк");
        if partial {
            d["status"] = json!("partial");
        }
        save(db, &d)?;
    }
    Ok(d)
}
pub fn history(f: &Factory, id: Option<&str>) -> Result<V> {
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let result = if let Some(id) = id {
        let mut d = read(&tx, id)?;
        control::describe(&tx, &mut d)?;
        d
    } else {
        let ids = tx
            .prepare("SELECT id FROM goal_runs ORDER BY rowid DESC LIMIT 50")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut runs = vec![];
        for id in ids {
            runs.push(fields(
                &read(&tx, &id)?,
                &[
                    "id", "agent", "version", "started", "status", "code", "reason", "spent",
                    "deadline",
                ],
            ));
        }
        json!(runs)
    };
    tx.commit()?;
    Ok(result)
}
struct Run<'a> {
    f: &'a Factory,
    db: &'a Connection,
    g: &'a Goal,
    d: V,
    send: bool,
    deadline: DateTime<Utc>,
}
impl Run<'_> {
    fn fail(&mut self, code: &str, reason: &str) -> anyhow::Error {
        finish(&mut self.d, code, reason);
        anyhow!("Цель остановлена")
    }
    fn remaining(&mut self) -> Result<Duration> {
        if control::stopping(self.db, text(&self.d["id"])?)? {
            return Err(self.fail("cancelled", "Получен запрос остановки"));
        }
        (self.deadline - Utc::now())
            .to_std()
            .ok()
            .filter(|t| !t.is_zero())
            .ok_or_else(|| self.fail("budget_exhausted", "Истекло время запуска"))
    }
    fn denied(&mut self) -> Result<HashSet<String>> {
        let path = self.f.root.join("goal-deny.json");
        let load = || -> Result<HashSet<String>> {
            match fs::File::open(&path) {
                Ok(file) => Ok(serde_json::from_str(&read_limited(file, 16384)?)?),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashSet::new()),
                Err(e) => Err(e.into()),
            }
        };
        let mut current =
            load().map_err(|_| self.fail("no_allowed_action", "Ограничения недоступны"))?;
        // Never widen an in-flight grant when the operator relaxes a restriction.
        if self.d["restricted"].is_null() {
            let mut initial = vec![];
            for id in &self.g.allowed {
                let key = format!("source:{id}");
                if current.contains(&key) {
                    initial.push(key)
                }
            }
            if let Some(h) = &self.g.handoff {
                let key = format!("device:{}", h.device);
                if current.contains(&key) {
                    initial.push(key);
                }
            }
            if current.contains("model") {
                initial.push("model".into())
            }
            for action in std::iter::once("execute".to_owned())
                .chain(self.g.targets.iter().map(|t| format!("deliver:{t}")))
            {
                if current.contains(&action) {
                    initial.push(action);
                }
            }
            self.d["restricted"] = json!(initial);
        }
        for restriction in list(&self.d["restricted"])? {
            current.insert(text(restriction)?.to_owned());
        }
        Ok(current)
    }
    fn event(&mut self, mut event: V) {
        progress::emit("goal", event["action"].as_str().unwrap_or_default());
        event["at"] = json!(now());
        if let Some(node) = self.d["reserved"].as_str() {
            event["node"] = json!(node);
        }
        if event["action"] == "reject" {
            event["reason_code"] = event["reason"].clone();
        }
        self.d["trace"].as_array_mut().unwrap().push(event);
    }
    // Reserve even failed attempts before dispatch. No implicit retries in providers.
    fn reserve(
        &mut self,
        action: &str,
        permission: &str,
        model: bool,
        attempt: bool,
    ) -> Result<Duration> {
        self.remaining()?;
        let denied = self.denied()?;
        if denied.contains(permission) || (model && (!self.send || denied.contains("model"))) {
            return Err(self.fail("no_allowed_action", "Нет разрешения на действие"));
        }
        let b = &self.g.budget;

        if spent_count(&self.d, "steps") >= b.steps
            || (attempt && spent_count(&self.d, "attempts") >= b.attempts)
            || (model
                && (spent_count(&self.d, "model_calls") >= b.model_calls
                    || b.tokens.is_some()
                    || b.cost_micros.is_some()))
        {
            return Err(self.fail(
                "budget_exhausted",
                "Лимит действия исчерпан или не может быть гарантирован",
            ));
        }
        for (k, charge) in [
            ("steps", true),
            ("model_calls", model),
            ("attempts", attempt),
        ] {
            if charge {
                self.d["spent"][k] = json!(spent_count(&self.d, k) + 1);
            }
        }
        if model {
            self.d["uncertain"] = json!(action);
        }
        if action == "gitlab_page" {
            self.d["live_read"] = json!(true);
        }
        self.event(json!({"action":action,"step":self.d["spent"]["steps"]}));
        save(self.db, &self.d)?;
        boundary(action);
        self.remaining()
    }
    fn choose(&mut self, options: &V) -> Result<Option<(String, String)>> {
        let Some(id) = &self.g.client else {
            return Ok(None);
        };
        if self.d["send_requested"] != true
            || (self.d["trigger"].is_object()
                && self.d["trigger"]["profile_hash"] != self.d["client_hash"])
            || self.denied()?.contains("model")
        {
            return Ok(None);
        }
        self.consent()?;
        let answers = list(options)?
            .iter()
            .map(|o| {
                json!({
                    "choice":o["id"], "observation":o["observation"], "evidence":o["note"]
                })
            })
            .collect::<Vec<_>>();
        let information = json!({"objective":self.g.objective,"options":options,"answers":answers});
        provider::check(&information)?;
        let mut retry_reason = None;
        let a = loop {
            let profile = harness::select(Some(id)).unwrap_or_default();
            if profile.is_null() || hash(&profile) != self.d["client_hash"] {
                return Err(self.fail("no_allowed_action", "Изменился профиль модели"));
            }
            let restrictions = self.denied()?;
            for option in list(options)? {
                let key = text(&option["id"])?;
                if restrictions.contains(&format!("source:{key}"))
                    || !self
                        .g
                        .sources
                        .iter()
                        .any(|s| s.id == key && self.authorized(s))
                {
                    return Err(self.fail("no_allowed_action", "Изменились разрешённые наблюдения"));
                }
            }
            let timeout = self.reserve("choose", "model", true, false)?;
            let budget = &self.g.budget;
            let remaining = json!({"steps":budget.steps-spent_count(&self.d,"steps"),
                "attempts":budget.attempts-spent_count(&self.d,"attempts"),"seconds":timeout.as_secs(),
                "model_calls":budget.model_calls-spent_count(&self.d,"model_calls")});
            let mut skill = include_str!("../skills/fabric-choice/SKILL.md").to_owned();
            if retry_reason == Some("invalid_object") {
                skill.push_str("\nThe previous response was not a single JSON object. No markdown, arrays or explanations. Return one matching answer or the null decision.");
            }
            let messages = json!([{"role":"system","content":skill},
                {"role":"user","content":json!({"goal":information,"remaining":remaining}).to_string()}]);
            let answer = provider::request_timed(&profile, &messages, true, false, timeout);
            self.remaining()?;
            self.d["uncertain"] = V::Null;
            // Only retry a missing response or unparseable JSON. A structured decision
            // always goes through policy exactly once, including invalid references.
            let reason = match answer {
                Ok(raw) => match provider::object(&raw) {
                    Ok(object) => break object,
                    Err(_) => "invalid_object",
                },
                Err(_) => "client_failure",
            };
            // Store only a category. Client diagnostics and rejected output may
            // contain private data and must not enter the trace or the retry.
            if !self.g.retry_choice || retry_reason.is_some() {
                self.event(json!({"action":"choice_failed","reason_code":reason}));
                return Err(self.fail(
                    "verification_failed",
                    "Модель не вернула проверяемое решение",
                ));
            }
            retry_reason = Some(reason);
            self.event(json!({"action":"retry_choice","reason_code":reason}));
            let pause = if reason == "client_failure" { 3 } else { 1 };
            std::thread::sleep(self.remaining()?.min(Duration::from_secs(pause)));
        };
        if !exact(&a, &["choice", "observation", "evidence"]) {
            return Err(self.fail("verification_failed", "Модель изменила формат выбора"));
        }
        if a["choice"].is_null() && a["observation"].is_null() && a["evidence"].is_null() {
            return Ok(None);
        }
        let option = list(options)?
            .iter()
            .find(|o| o["id"] == a["choice"] && o["observation"] == a["observation"])
            .ok_or_else(|| {
                self.fail(
                    "verification_failed",
                    "Вариант и наблюдение не соответствуют друг другу",
                )
            })?;
        let evidence = text(&a["evidence"])?;
        if !valid(evidence, 512) || !text(&option["note"])?.contains(evidence) {
            return Err(self.fail(
                "verification_failed",
                "Основание отсутствует в описании варианта",
            ));
        }
        Ok(Some((
            text(&a["choice"])?.to_owned(),
            format!("Модель выбрала по описанию «{evidence}»"),
        )))
    }
    fn drive(&mut self) -> Result<Option<V>> {
        self.remaining()?;
        if self.d["uncertain"].is_string() || self.d["live_read"] == true {
            return Err(self.fail(
                "outcome_unknown",
                "Вызов прерван без подтверждённого ответа. Автоматический повтор запрещён",
            ));
        }
        let g = self.g;
        if self.d["output_hash"].is_string() {
            return self.restore_output().map(Some);
        }
        if !targets::matches(self.f, g, &self.d["target_bindings"]) {
            return Err(self.fail("no_allowed_action", "Недоступен закреплённый получатель"));
        }
        let weekly = g.agent == "weekly-report";
        let doc = if weekly {
            let m = engine::release(self.db, g.version.as_i64().context("Нет версии")?)?;
            releases::verify(&m)?;
            m
        } else {
            let p = catalog::load(self.db, text(&g.version)?)?;
            ensure!(p["name"] == g.agent, "Другой агент");
            let calls = plan::validate(&p["plan"], &p["source"]["turns"])?;
            if calls && (self.d["send_requested"] != true || p["runtime"].is_null()) {
                return Err(self.fail(
                    "no_allowed_action",
                    "Модель плана недоступна или отправка запрещена",
                ));
            }
            p
        };
        loop {
            self.remaining()?;
            let denied = self.denied()?;
            if denied.contains("execute")
                || g.targets
                    .iter()
                    .any(|t| denied.contains(&format!("deliver:{t}")))
            {
                return Err(self.fail(
                    "no_allowed_action",
                    "Выполнение или обязательная доставка запрещены",
                ));
            }
            if self.d["selected"].is_null() && !self.select(&denied)? {
                return Ok(None);
            }
            let choice = text(&self.d["selected"])?.to_owned();
            let source = g
                .sources
                .iter()
                .find(|s| s.id == choice)
                .context("Нет входа")?;
            if !g.allowed.contains(&choice)
                || denied.contains(&format!("source:{choice}"))
                || !self.authorized(source)
            {
                return Err(self.fail("no_allowed_action", "Нет разрешения на выбранный источник"));
            }
            if self.d["input_hash"].is_null() {
                if let Some(reason) = self.acquire(source, &doc)? {
                    self.event(json!({"action":"reject","reason":reason}));
                    self.d["selected"] = V::Null;
                    self.d["reserved"] = V::Null;
                    save(self.db, &self.d)?;
                    continue;
                }
            }
            let data = self.input()?;
            let (result, artifact) = if weekly {
                let (rows, m) = pipeline::evaluate(&data, doc["exclude_bots"] == true)?;
                if self.d["reserved"] != "verify" {
                    self.computation("workbook", "workbook")?;
                }
                let bytes =
                    workbook::make(&rows, &m, &pipeline::summary(&m)?, text(&doc["header"])?)?;
                (m, bytes)
            } else {
                let Some(mut out) = plan::execute_ready(&doc["plan"], &data, |s, args| {
                    self.ready_step(s, args, &doc["runtime"])
                })?
                else {
                    self.d["status"] = json!("waiting_device");
                    self.d["code"] = json!("device_required");
                    self.d["reason"] = json!("Ожидается результат назначенного устройства");
                    return Ok(None);
                };
                let result = out["result"].take();
                let bytes = serde_json::to_vec(&result)?;
                (result, bytes)
            };
            self.complete(&result, &artifact)?;
            return Ok(Some(result));
        }
    }

    fn select(&mut self, denied: &HashSet<String>) -> Result<bool> {
        let g = self.g;
        let decision = self.d["owner_choice"].take();

        let tried = list(&self.d["tried"])?;
        let available = g
            .sources
            .iter()
            .filter(|s| {
                g.allowed.contains(&s.id)
                    && self.authorized(s)
                    && !denied.contains(&format!("source:{}", s.id))
                    && !tried.iter().any(|v| v == &s.id)
            })
            .collect::<Vec<_>>();
        let Some(priority) = available.iter().map(|s| s.priority).min() else {
            if tried.is_empty() {
                return Err(self.fail("no_allowed_action", "Нет разрешённого источника"));
            }
            return Err(self.fail(
                "verification_failed",
                "Нет проверенного входа после всех доступных попыток",
            ));
        };
        let options = V::Array(
            available
                .iter()
                .filter(|s| s.priority == priority)
                .enumerate()
                .map(
                    |(i, s)| json!({"id":s.id,"note":s.note,"observation":i+1,"priority":priority}),
                )
                .collect(),
        );
        provider::check(&options)?;
        self.event(json!({"options":options,"action":"observe"}));
        if spent_count(&self.d, "steps") >= g.budget.steps
            || spent_count(&self.d, "attempts") >= g.budget.attempts
        {
            return Err(self.fail("budget_exhausted", "Исчерпаны шаги или попытки"));
        }
        let candidates = list(&options)?;
        let alternatives = control::alternatives(&options)?;
        if candidates.len() > 1 && decision.is_null() && self.d["policy_key"].is_string() {
            self.d["question"] = json!({"id":uuid::Uuid::new_v4().to_string(),"options":options});
        }
        self.d["verified_question"] = V::Null;
        let (choice, reason, by) = if let Some(id) = decision.as_str() {
            if id == "!stop" {
                return Err(self.fail("owner_declined", "Владелец отказался"));
            }
            (id.to_owned(), "Разовый выбор владельца".to_owned(), "owner")
        } else if candidates.len() == 1 {
            (
                text(&options[0]["id"])?.to_owned(),
                format!("Единственный вариант приоритета {priority}"),
                "rule",
            )
        } else if !g.review_choice
            && self.d["policy"]["options"] == alternatives
            && let Some(id) = self.d["policy"]["choice"].as_str()
        {
            (
                id.to_owned(),
                format!("Правило владельца, версия {}", self.d["policy"]["revision"]),
                "policy",
            )
        } else if !g.review_choice
            && let Some((id, why)) = self.choose(&options)?
        {
            (id, why, "model")
        } else if g.mode == "auto" {
            let Some(id) = &g.safe_choice else {
                return Err(self.fail(
                    "no_allowed_action",
                    "Не удалось однозначно выбрать безопасное действие",
                ));
            };
            (
                id.clone(),
                "Безопасный вариант владельца".to_owned(),
                "safe",
            )
        } else {
            self.d["status"] = json!("waiting");
            self.d["code"] = json!("owner_choice");
            self.d["reason"] = json!(
                "Выберите вход для проверки и выполнения плана до указанного срока или откажитесь"
            );
            self.d["pending"] = json!({"options":options,"targets":g.targets,"token":uuid::Uuid::new_v4().to_string()});
            return Ok(false);
        };
        let Some(option) = candidates.iter().find(|o| o["id"] == choice) else {
            return Err(self.fail("no_allowed_action", "Выбранный вариант недоступен"));
        };
        self.event(json!({"action":"decide","by":by,"choice":choice,"reason":reason,"observation":option["observation"]}));
        if candidates.len() > 1 && self.d["question"]["options"] == options {
            self.d["verified_question"] = self.d["question"]["id"].clone();
        }
        if by == "owner"
            && let Some(items) = self.d["suggestions"].as_array_mut()
        {
            for p in items
                .iter_mut()
                .filter(|p| p["kind"] == "once" && p["status"] == "proposed")
            {
                p["status"] = json!(if p["choice"] == choice {
                    "accepted"
                } else {
                    "declined"
                });
            }
        }
        self.d["tried"].as_array_mut().unwrap().push(json!(choice));

        self.d["selected"] = json!(choice);
        self.reserve("read", &format!("source:{choice}"), false, true)?;
        boundary("selected");
        Ok(true)
    }
    fn acquire(&mut self, source: &Source, doc: &V) -> Result<Option<&'static str>> {
        let g = self.g;
        let weekly = g.agent == "weekly-report";
        let fetched;
        let s = if source.registered {
            let read = self.fetch(source);
            self.d["live_read"] = V::Null;
            match read {
                Ok(snapshot) => {
                    fetched = snapshot;
                    &fetched
                }
                Err(e) if self.d["status"] == "stopped" => return Err(e),
                Err(_) => return Ok(Some("unavailable_or_invalid")),
            }
        } else if let Some(snapshot) = &source.snapshot {
            snapshot
        } else {
            return Ok(Some("unavailable"));
        };
        let fresh = pipeline::instant(&s.captured_at).is_ok_and(|at| {
            let age = Utc::now() - at;
            age >= chrono::Duration::zero()
                && age <= chrono::Duration::seconds(g.max_age_seconds as i64)
        });
        let rejected = if s.scope != g.scope {
            "scope"
        } else if s.period != g.period || (weekly && s.data["period"] != g.period) {
            "period"
        } else if !s.complete {
            "incomplete"
        } else if !fresh {
            "freshness"
        } else {
            ""
        };

        if !rejected.is_empty() {
            return Ok(Some(rejected));
        }
        if weekly {
            self.computation("evaluate", "evaluate")?;
            let Ok((rows, metrics)) = pipeline::evaluate(&s.data, doc["exclude_bots"] == true)
            else {
                return Ok(Some("invalid_snapshot"));
            };
            // Compare the ordered, filtered MR rows, independently of pagination,
            // object order, input encoding or the XLSX archive's timestamps.
            let rows_hash = digest(serde_json::to_vec(&rows)?);
            if let Some(expected) = g.check.get("rows_hash")
                && expected != &rows_hash
            {
                return Ok(Some("rows_mismatch"));
            }
            self.d["report"] = json!({"source":source.id, "format":s.data["source"],
                "period":s.period, "rows_hash":rows_hash,
                "metrics":metrics});
        } else if plan::check_inputs(&doc["plan"], &s.data).is_err() {
            return Ok(Some("invalid_inputs"));
        }
        self.pin_input(&s.data)?;
        Ok(None)
    }
}
fn spent_count(d: &V, key: &str) -> u64 {
    d["spent"][key].as_u64().unwrap()
}
