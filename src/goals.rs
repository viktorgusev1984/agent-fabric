//! Bounded decisions over approved sources. Never persist payloads or prompts.
use super::*;
use serde::Deserialize;
mod sources;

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
    safe_choice: Option<String>,
    #[serde(default)]
    retry_choice: bool,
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
                    .all(|s| matches!(s.as_str(), "workspace" | "archive"))
                && self.targets.iter().collect::<HashSet<_>>().len() == self.targets.len(),
            "Неизвестный источник или адресат"
        );
        ensure!(
            exact(&self.check, &["expected"])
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
            pipeline::equal(v, &self.check["expected"])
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
}
fn read(db: &Connection, id: &str) -> Result<V> {
    let raw: Vec<u8> = db
        .query_row("SELECT doc FROM goal_runs WHERE id=?", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| absent("Запуск цели не найден"))?;
    let mut d: V = serde_json::from_slice(&raw)?;
    if d["status"] == "waiting" && pipeline::instant(&d["deadline"])? <= Utc::now() {
        finish(&mut d, "budget_exhausted", "Срок ответа истёк");
        save(db, &d)?;
    }
    Ok(d)
}
pub fn history(f: &Factory, id: Option<&str>) -> Result<V> {
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let result = if let Some(id) = id {
        read(&tx, id)?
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
            if current.contains("model") {
                initial.push("model".into())
            }
            self.d["restricted"] = json!(initial);
        }
        for restriction in list(&self.d["restricted"])? {
            current.insert(text(restriction)?.to_owned());
        }
        Ok(current)
    }
    fn event(&mut self, event: V) {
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
        self.event(json!({"action":action,"step":self.d["spent"]["steps"]}));
        save(self.db, &self.d)?;
        self.remaining()
    }
    fn choose(&mut self, options: &V) -> Result<Option<(String, String)>> {
        let Some(id) = &self.g.client else {
            return Ok(None);
        };
        if !self.send || self.denied()?.contains("model") {
            return Ok(None);
        }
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
        let mut retry = self.g.retry_choice;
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
            let messages = json!([{"role":"system","content":include_str!("../skills/fabric-choice/SKILL.md")},
                {"role":"user","content":json!({"goal":information,"remaining":remaining}).to_string()}]);
            let answer = provider::request_timed(&profile, &messages, true, false, timeout);
            self.remaining()?;
            // Only retry a missing response or unparseable JSON. A structured decision
            // always goes through policy exactly once, including invalid references.
            match answer.and_then(|raw| provider::object(&raw)) {
                Ok(object) => break object,
                Err(_) if retry => {
                    retry = false;
                    self.event(json!({"action":"retry_choice","reason":"missing_response"}));
                    std::thread::sleep(self.remaining()?.min(Duration::from_secs(1)));
                }
                Err(_) => {
                    return Err(self.fail(
                        "verification_failed",
                        "Модель не вернула проверяемое решение",
                    ));
                }
            }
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
    fn complete(&mut self, data: &V, result: &V, artifact: &[u8]) -> Result<()> {
        let g = self.g;
        let weekly = g.agent == "weekly-report";
        self.reserve("verify", "execute", false, false)?;
        if !g.matches(result) {
            return Err(self.fail(
                "verification_failed",
                "Результат не соответствует условию цели",
            ));
        }
        self.d["output_hash"] = json!(digest(artifact));
        self.d["input_hash"] = json!(hash(data));
        if spent_count(&self.d, "steps") + g.targets.len() as u64 > g.budget.steps {
            return Err(self.fail(
                "budget_exhausted",
                "Не хватает шагов на все обязательные доставки",
            ));
        }
        for target in &g.targets {
            self.reserve("deliver", &format!("deliver:{target}"), false, false)?;
            let file = if weekly { "report.xlsx" } else { "result.json" };
            let rel = format!("goals/{}/{target}/{file}", text(&self.d["id"])?);
            let path = self.f.root.join(&rel);
            fs::create_dir_all(path.parent().unwrap())?;
            let mut out = fs::File::create_new(&path)?;
            out.write_all(artifact)?;
            out.sync_all()?;
            ensure!(fs::read(&path)? == artifact, "Доставка не подтверждена");
            self.d["receipts"][target] = json!({"path":rel,"hash":self.d["output_hash"]});
            save(self.db, &self.d)?;
        }
        self.remaining()?;
        finish(
            &mut self.d,
            "verified",
            "Результат проверен, обязательные действия подтверждены",
        );
        Ok(())
    }
    fn drive(&mut self, mut owner: Option<&str>) -> Result<Option<V>> {
        let g = self.g;
        let weekly = g.agent == "weekly-report";
        let doc = if weekly {
            let m = engine::release(self.db, g.version.as_i64().context("Нет версии")?)?;
            releases::verify(&m)?;
            m
        } else {
            let p = catalog::load(self.db, text(&g.version)?)?;
            ensure!(p["name"] == g.agent, "Другой агент");
            let calls = plan::validate(&p["plan"], &p["source"]["turns"])?;
            if calls
                && (!self.send
                    || p["runtime"].is_null()
                    || harness::select(Some(p["runtime"]["client"].as_str().unwrap_or("http")))?
                        != p["runtime"])
            {
                return Err(self.fail(
                    "no_allowed_action",
                    "Модель плана недоступна или отправка запрещена",
                ));
            }
            p
        };
        // A transition consumes a previously untried source, or leaves the loop.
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
            let options = V::Array(available.iter()
                .filter(|s| s.priority == priority)
                .enumerate()
                .map(|(i,s)| json!({"id":s.id,"note":s.note,"observation":i+1,"priority":priority}))
                .collect());
            provider::check(&options)?;
            self.event(json!({"options":options,"action":"observe"}));
            if spent_count(&self.d, "steps") >= g.budget.steps
                || spent_count(&self.d, "attempts") >= g.budget.attempts
            {
                return Err(self.fail("budget_exhausted", "Исчерпаны шаги или попытки"));
            }
            let candidates = list(&options)?;
            let (choice, reason, by) = if let Some(id) = owner.take() {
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
            } else if let Some((id, why)) = self.choose(&options)? {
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
                return Ok(None);
            };
            let Some(option) = candidates.iter().find(|o| o["id"] == choice) else {
                return Err(self.fail("no_allowed_action", "Выбранный вариант недоступен"));
            };
            self.event(json!({"action":"decide","by":by,"choice":choice,"reason":reason,"observation":option["observation"]}));
            self.reserve("read", &format!("source:{choice}"), false, true)?;
            self.d["tried"].as_array_mut().unwrap().push(json!(choice));
            let source = available
                .iter()
                .find(|s| s.id == choice)
                .context("Нет входа")?;
            let fetched;
            let s = if source.registered {
                match self.fetch(source) {
                    Ok(snapshot) => {
                        fetched = snapshot;
                        &fetched
                    }
                    Err(e) if self.d["status"] == "stopped" => return Err(e),
                    Err(_) => {
                        self.event(json!({"action":"reject","reason":"unavailable_or_invalid"}));
                        continue;
                    }
                }
            } else if let Some(snapshot) = &source.snapshot {
                snapshot
            } else {
                self.event(json!({"action":"reject","reason":"unavailable"}));
                continue;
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
                self.event(json!({"action":"reject","reason":rejected}));
                continue;
            }
            let (result, artifact) = if weekly {
                self.reserve("evaluate", "execute", false, false)?;
                let Ok((rows, m)) = pipeline::evaluate(&s.data, doc["exclude_bots"] == true) else {
                    self.event(json!({"action":"reject","reason":"invalid_snapshot"}));
                    continue;
                };
                self.reserve("workbook", "execute", false, false)?;
                let bytes =
                    workbook::make(&rows, &m, &pipeline::summary(&m)?, text(&doc["header"])?)?;
                (m, bytes)
            } else {
                if plan::check_inputs(&doc["plan"], &s.data).is_err() {
                    self.event(json!({"action":"reject","reason":"invalid_inputs"}));
                    continue;
                }
                let mut out =
                    plan::execute_guarded(&doc["plan"], &s.data, &doc["runtime"], |op| {
                        self.reserve(op, "execute", op == "llm", false)
                    })?;
                let result = out["result"].take();
                let bytes = serde_json::to_vec(&result)?;
                (result, bytes)
            };
            self.complete(&s.data, &result, &artifact)?;
            return Ok(Some(result));
        }
    }
}
fn spent_count(d: &V, key: &str) -> u64 {
    d["spent"][key].as_u64().unwrap()
}

pub fn start(f: &Factory, b: &V) -> Result<V> {
    let spec = &b["goal"];
    let g: Goal =
        serde_json::from_value(spec.clone()).map_err(|_| anyhow!("Проверьте поля цели"))?;
    g.validate()?;
    let send = b["send"] == true;
    let fingerprint = hash(&json!([spec, send]));
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let choice = b["choice"].as_str();
    let mut d = if let Some(id) = b["resume"].as_str() {
        let mut d = read(&tx, id)?;
        if d["code"] == "budget_exhausted"
            && d["fingerprint"] == fingerprint
            && d["pending"]["token"].is_string()
            && d["pending"]["token"] == b["token"]
        {
            tx.commit()?;
            return Ok(d);
        }
        if d["status"] != "waiting"
            || d["fingerprint"] != fingerprint
            || b["token"] != d["pending"]["token"]
            || !(choice == Some("!stop")
                || list(&d["pending"]["options"])?
                    .iter()
                    .any(|o| o["id"] == b["choice"]))
        {
            return Err(conflict("Запрос изменён, недействителен или уже обработан"));
        }
        d.as_object_mut().unwrap().remove("pending");
        d
    } else {
        ensure!(choice.is_none() && b["token"].is_null(), "Не указан запуск");
        let active = if g.agent == "weekly-report" {
            json!(engine::active(&tx)?)
        } else {
            json!(catalog::head(&tx, &g.agent)?.1)
        };
        if active != g.version || active == "" {
            return Err(conflict("Укажите действующую версию агента"));
        }
        let profile = if send && let Some(id) = &g.client {
            harness::select(Some(id)).unwrap_or_default()
        } else {
            V::Null
        };
        let deadline = (Utc::now() + chrono::Duration::seconds(g.budget.seconds as i64))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        json!({"id":uuid::Uuid::new_v4().to_string(),"agent":g.agent,"version":g.version,"fingerprint":fingerprint,
            "started":now(),"deadline":deadline,"bindings":sources::pins(f,&g),"client_hash":hash(&profile),"budget":g.budget,
            "spent":{"steps":0,"attempts":0,"model_calls":0},"trace":[],"tried":[],"receipts":{}})
    };
    d["status"] = json!("running");
    d["code"] = V::Null;
    d["reason"] = V::Null;
    let deadline = pipeline::instant(&d["deadline"])?;
    save(&tx, &d)?;
    tx.commit()?;
    let mut r = Run {
        f,
        db: &db,
        g: &g,
        d,
        send,
        deadline,
    };
    let result = r.drive(choice);
    if result.is_err() && r.d["status"] == "running" && r.remaining().is_ok() {
        let reason = match list(&r.d["trace"])?
            .last()
            .and_then(|e| e["action"].as_str())
        {
            Some("choose") => "Ответ модели не подтверждён доступными наблюдениями",
            Some("deliver") => "Не удалось подтвердить доставку",
            Some("workbook") => "Не удалось проверить Excel",
            _ => "Не удалось проверить данные или выполнить план",
        };
        finish(&mut r.d, "verification_failed", reason);
    }
    if r.d["status"] == "stopped"
        && r.d["receipts"]
            .as_object()
            .is_some_and(|o| !o.is_empty() && o.len() < g.targets.len())
    {
        r.d["status"] = json!("partial");
    }
    save(&db, &r.d)?;
    if let Ok(Some(value)) = result {
        r.d["result"] = value;
    }
    Ok(r.d)
}
