//! Keep private work apart from the public run document. A process lock is
//! released by the OS even when the owner cannot run any cleanup code.
use super::*;

pub(super) struct RunLock(fs::File);

impl Drop for RunLock {
    fn drop(&mut self) {
        // A duplicated descriptor can keep the lock alive after this file closes.
        let _ = self.0.unlock();
    }
}

pub(super) fn lock(f: &Factory, id: &str) -> Result<Option<RunLock>> {
    ensure!(uuid::Uuid::parse_str(id).is_ok(), "Неверный ID цели");
    let dir = f.root.join("goal-locks");
    fs::create_dir_all(&dir)?;
    let handle = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(dir.join(id))?;
    match handle.try_lock() {
        Ok(()) => Ok(Some(RunLock(handle))),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

#[cfg(test)]
#[test]
fn dropping_run_lock_releases_it_with_duplicate_descriptor_open() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let id = uuid::Uuid::new_v4().to_string();
    let guard = lock(&f, &id)?.expect("Первый захват должен быть успешным");
    let duplicate = guard.0.try_clone()?;

    assert!(lock(&f, &id)?.is_none());
    // A failed acquisition must not release the current owner's lock.
    assert!(lock(&f, &id)?.is_none());
    drop(guard);
    let next = lock(&f, &id)?.expect("Блокировка должна освободиться сразу после drop");
    drop(duplicate);
    assert!(lock(&f, &id)?.is_none());
    drop(next);
    Ok(())
}

pub(super) fn pending_request(db: &Connection, id: &str) -> Result<V> {
    Ok(serde_json::from_slice(&get(db, id, "request")?)?)
}

pub(super) fn put(db: &Connection, id: &str, kind: &str, data: &[u8]) -> Result<()> {
    db.execute(
        "INSERT INTO goal_work(run_id,kind,payload) VALUES(?,?,?)",
        params![id, kind, data],
    )?;
    Ok(())
}
pub(super) fn get(db: &Connection, id: &str, kind: &str) -> Result<Vec<u8>> {
    Ok(db.query_row(
        "SELECT payload FROM goal_work WHERE run_id=? AND kind=?",
        params![id, kind],
        |row| row.get(0),
    )?)
}
pub(super) fn clear(db: &Connection, id: &str) -> Result<()> {
    db.execute("DELETE FROM goal_work WHERE run_id=?", [id])?;
    Ok(())
}
impl Run<'_> {
    pub(super) fn checkpoint(&mut self, values: &[(&str, &[u8])]) -> Result<()> {
        let tx = engine::transaction(self.db)?;
        for &(key, bytes) in values {
            put(&tx, text(&self.d["id"])?, key, bytes)?;
            self.d["checkpoint"][key] = json!(digest(bytes));
        }
        self.d["reserved"] = V::Null;
        self.d["uncertain"] = V::Null;
        save(&tx, &self.d)?;
        tx.commit()?;
        Ok(())
    }
    pub(super) fn bytes(&self, key: &str) -> Result<Vec<u8>> {
        let raw = get(self.db, text(&self.d["id"])?, key)?;
        ensure!(
            self.d["checkpoint"][key] == digest(&raw),
            "Контрольная точка повреждена"
        );
        Ok(raw)
    }
    pub(super) fn input(&self) -> Result<V> {
        Ok(serde_json::from_slice(&self.bytes("input")?)?)
    }
    pub(super) fn pin_input(&mut self, data: &V) -> Result<()> {
        self.d["input_hash"] = json!(hash(data));
        self.checkpoint(&[("input", &serde_json::to_vec(data)?)])?;
        boundary("input");
        Ok(())
    }

    // Restarting a pure operation continues the same reservation. A model
    // request with no committed response is never dispatched a second time.
    pub(super) fn computation(&mut self, key: &str, op: &str) -> Result<Duration> {
        if self.d["reserved"] == key {
            ensure!(op != "llm", "Нет подтверждённого ответа");
            return self.remaining();
        }
        self.d["reserved"] = json!(key);
        self.reserve(op, "execute", op == "llm", false)
    }
    pub(super) fn step(&mut self, step: &V, args: V, model: &V) -> Result<V> {
        let key = format!("step:{}", text(&step["id"])?);
        if self.d["checkpoint"][&key].is_string() {
            return Ok(serde_json::from_slice(&self.bytes(&key)?)?);
        }
        let op = text(&step["op"])?;
        if op == "llm" {
            if self.d["trigger"].is_object() && self.d["trigger"]["runtime_hash"] != hash(model) {
                return Err(self.fail("no_allowed_action", "Нет разрешения на профиль шага модели"));
            }
            self.consent()?;
            if harness::select(Some(model["client"].as_str().unwrap_or("http")))? != *model {
                return Err(self.fail("no_allowed_action", "Изменился профиль модели плана"));
            }
        }
        let timeout = self.computation(&key, op)?;
        let value = plan::perform(step, args, model, timeout)?;
        self.checkpoint(&[(&key, &serde_json::to_vec(&value)?)])?;
        boundary("step");
        Ok(value)
    }

    pub(super) fn consent(&mut self) -> Result<()> {
        if self.send {
            return Ok(());
        }
        if self.d["send_requested"] == true {
            self.d["status"] = json!("paused");
            self.d["code"] = json!("consent_required");
            self.d["reason"] =
                json!("Чтобы продолжить, подтвердите передачу данных закреплённой модели");
            bail!("Требуется согласие")
        }
        Err(self.fail("no_allowed_action", "Отправка модели запрещена"))
    }

    pub(super) fn complete(&mut self, result: &V, artifact: &[u8]) -> Result<()> {
        self.computation("verify", "verify")?;
        if !self.g.matches(result) {
            return Err(self.fail(
                "verification_failed",
                "Результат не соответствует условию цели",
            ));
        }
        self.d["output_hash"] = json!(digest(artifact));
        self.checkpoint(&[
            ("artifact", artifact),
            ("result", &serde_json::to_vec(result)?),
        ])?;
        boundary("verified");
        self.deliver(artifact)
    }
    pub(super) fn restore_output(&mut self) -> Result<V> {
        let artifact = self.bytes("artifact")?;
        let result = serde_json::from_slice(&self.bytes("result")?)?;
        ensure!(
            self.d["output_hash"] == digest(&artifact) && self.g.matches(&result),
            "Нарушена целостность результата"
        );
        self.deliver(&artifact)?;
        Ok(result)
    }
    fn deliver(&mut self, artifact: &[u8]) -> Result<()> {
        let targets = &self.g.targets;
        let only = self.d["retry_only"].as_str().map(str::to_owned);
        let needed = targets
            .iter()
            .filter(|t| {
                only.as_ref().is_none_or(|id| id == *t)
                    && (self.d["effects"][*t].is_null()
                        || self.d["deliveries"][*t]["status"] == "unconfirmed"
                        || self.d["failed_target"] == **t)
            })
            .count() as u64;
        if spent_count(&self.d, "steps") + needed > self.g.budget.steps {
            return Err(self.fail(
                "budget_exhausted",
                "Не хватает шагов на все обязательные доставки",
            ));
        }
        for target in targets {
            if only.as_ref().is_some_and(|id| id != target) || !self.d["receipts"][target].is_null()
            {
                continue;
            }
            self.remaining()?;
            let permission = format!("deliver:{target}");
            let denied = self.denied()?;
            if denied.contains(&permission) || denied.contains("execute") {
                return Err(self.fail("no_allowed_action", "Доставка запрещена"));
            }
            let file = if self.g.agent == "weekly-report" {
                "report.xlsx"
            } else {
                "result.json"
            };
            let rel = format!("goals/{}/{target}/{file}", text(&self.d["id"])?);

            let effect = json!({"path":rel,"hash":self.d["output_hash"]});
            let pending = !self.d["effects"][target].is_null();
            let retry = self.d["failed_target"] == *target
                || self.d["deliveries"][target]["status"] == "unconfirmed";
            if pending {
                ensure!(
                    self.d["effects"][target] == effect,
                    "Изменилось назначение доставки"
                );
                self.event(json!({"action":"reconcile","target":target}));
            }
            if !pending || retry {
                let action = if retry { "retry_delivery" } else { "deliver" };
                if self.d["failed_target"] == *target {
                    self.d["failed_target"] = V::Null;
                }
                self.d["effects"][target] = effect.clone();
                let delivery = &mut self.d["deliveries"][target];
                delivery["status"] = json!("pending");
                if delivery["attempts"].is_null() {
                    delivery["attempts"] = json!([]);
                }
                delivery["attempts"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"action":action,"at":now()}));
                self.reserve(action, &permission, false, false)?;
                boundary("intent");
            }
            self.remaining()?;
            let result = targets::root(self, target)
                .and_then(|root| publish(&root, &root.join(&rel), artifact, pending));
            let outcome = match result {
                Ok(reconciled) => {
                    boundary("written");
                    self.d["receipts"][target] = effect;
                    if reconciled {
                        "confirmed_existing"
                    } else {
                        "confirmed"
                    }
                }
                Err(_) => "unconfirmed",
            };
            let delivery = &mut self.d["deliveries"][target];
            delivery["status"] = json!(if outcome == "unconfirmed" {
                "unconfirmed"
            } else {
                "confirmed"
            });
            if let Some(last) = delivery["attempts"]
                .as_array_mut()
                .and_then(|a| a.last_mut())
            {
                last["outcome"] = json!(outcome);
                last["finished"] = json!(now());
            }
            self.event(json!({"action":outcome,"target":target}));
            save(self.db, &self.d)?;
            if outcome != "unconfirmed" {
                boundary("receipt");
            }
        }
        self.remaining()?;
        let missing = targets
            .iter()
            .filter(|t| self.d["receipts"][*t].is_null())
            .cloned()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            self.d["status"] = json!("partial");
            self.d["code"] = json!("delivery_unconfirmed");
            self.d["reason"] = json!(format!(
                "Проверьте неподтверждённые доставки в {}",
                missing.join(", ")
            ));
            bail!("Доставка не подтверждена")
        }
        finish(
            &mut self.d,
            "verified",
            "Результат проверен, обязательные действия подтверждены",
        );
        Ok(())
    }
}

// Link a complete file without replacing an existing destination. An existing
// file is a receipt only for a previously recorded intent with identical bytes.
fn publish(root: &Path, path: &Path, bytes: &[u8], pending: bool) -> Result<bool> {
    let parent = path.parent().unwrap();
    let mut dir = root.to_owned();
    for component in parent.strip_prefix(root)?.components() {
        dir.push(component);
        if let Err(e) = fs::create_dir(&dir)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "Неверный каталог доставки"
        );
    }
    let existing = match path.symlink_metadata() {
        Ok(_) => {
            ensure!(pending, "Адрес занят");
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            tmp.write_all(bytes)?;
            tmp.as_file().sync_all()?;
            fs::hard_link(tmp.path(), path)?;
            false
        }
        Err(e) => return Err(e.into()),
    };
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() == bytes.len() as u64 && fs::read(path)? == bytes,
        "Конфликт доставки"
    );
    fs::File::open(parent)?.sync_all()?;
    Ok(existing)
}

pub(super) fn request(spec: &V) -> Result<Goal> {
    let g: Goal =
        serde_json::from_value(spec.clone()).map_err(|_| anyhow!("Проверьте поля цели"))?;
    g.validate()?;
    Ok(g)
}

pub fn start(f: &Factory, b: &V, key: Option<&str>) -> Result<V> {
    let spec = &b["goal"];
    let g = request(spec)?;
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let (d, guard) = admit(f, &tx, &g, b, key, None)?;
    tx.commit()?;
    if guard.is_none() || b["queue"] == true || d["status"] == "stopped" {
        return Ok(d);
    }
    boundary("admitted");
    execute(Run {
        f,
        db: &db,
        g: &g,
        send: b["send"] == true,
        deadline: pipeline::instant(&d["deadline"])?,
        d,
    })
}

// The caller commits the admission together with its event or schedule cursor.
pub(super) fn admit(
    f: &Factory,
    tx: &Connection,
    g: &Goal,
    b: &V,
    key: Option<&str>,
    trigger: Option<&V>,
) -> Result<(V, Option<RunLock>)> {
    let spec = &b["goal"];
    let queue = b["queue"] == true;
    let send = b["send"] == true;
    let fingerprint = hash(&json!([spec, send]));
    let choice = b["choice"].as_str();
    let event = if let Some(key) = key {
        ensure!(
            valid(key, 256)
                && key.bytes().all(|c| c.is_ascii_graphic() && c != b',')
                && b["resume"].is_null(),
            "Недопустимый ключ события"
        );
        let digest = hash(&json!([g.agent, key]));
        if let Some(id) = tx
            .query_row(
                "SELECT run_id FROM goal_events WHERE event_hash=?",
                [&digest],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        {
            let d = read(tx, &id)?;
            if d["fingerprint"] != fingerprint || !b["choice"].is_null() || !b["token"].is_null() {
                return Err(conflict("Ключ события уже связан с другим запросом"));
            }
            return Ok((d, None));
        }
        Some(digest)
    } else {
        None
    };
    let mut d = if let Some(id) = b["resume"].as_str() {
        let mut d = read(tx, id)?;
        if d["code"] == "budget_exhausted"
            && d["fingerprint"] == fingerprint
            && d["pending"]["token"].is_string()
            && d["pending"]["token"] == b["token"]
        {
            return Ok((d, None));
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
        clear(tx, id)?;
        d.as_object_mut().unwrap().remove("pending");
        d["owner_choice"] = b["choice"].clone();
        d
    } else {
        ensure!(choice.is_none() && b["token"].is_null(), "Не указан запуск");
        let active = if g.agent == "weekly-report" {
            json!(engine::active(tx)?)
        } else {
            json!(catalog::head(tx, &g.agent)?.1)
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
            "started":now(),"deadline":deadline,"bindings":sources::pins(f,g,trigger.unwrap_or(&V::Null)),"client_hash":hash(&profile),"budget":g.budget,
            "spent":{"steps":0,"attempts":0,"model_calls":0},"trace":[],"tried":[],"receipts":{}})
    };

    if b["resume"].is_null() {
        d["target_bindings"] = if let Some(origin) = trigger {
            origin["target_bindings"].clone()
        } else {
            targets::pins(f, g)?
        };
        device::pin(f, tx, g, &mut d)?;
        control::pin(tx, g, &mut d)?;
    }
    let id = text(&d["id"])?.to_owned();
    let guard = lock(f, &id)?.ok_or_else(|| conflict("Цель выполняется"))?;
    if let Some(key) = event {
        tx.execute(
            "INSERT INTO goal_events(event_hash,run_id) VALUES(?,?)",
            params![key, id],
        )?;
        d["event_hash"] = json!(key);
    }
    if let Some(origin) = trigger {
        d["trigger"] = origin.clone();
        if origin["profile_hash"].is_string() && d["client_hash"] != origin["profile_hash"] {
            return Err(conflict("Изменился профиль клиента"));
        }
    }
    d["status"] = json!(if queue { "queued" } else { "running" });
    d["code"] = V::Null;
    d["reason"] = V::Null;
    d["send_requested"] = json!(send);
    let deadline = pipeline::instant(&d["deadline"])?;
    let mut r = Run {
        f,
        db: tx,
        g,
        d,
        send,
        deadline,
    };
    // Freeze existing restrictions before the job becomes visible to a worker.
    if r.denied().is_ok() {
        put(tx, &id, "request", &serde_json::to_vec(spec)?)?;
    }
    save(tx, &r.d)?;
    Ok((r.d, Some(guard)))
}

// Only a trigger with a separately approved, pinned client may choose in the background.
pub fn tick(f: &Factory) -> Result<bool> {
    let db = f.db()?;
    triggers::poll(f, &db)?;
    let ids = db
        .prepare("SELECT id FROM goal_runs WHERE status IN ('queued','running') OR id IN (SELECT run_id FROM goal_stops)
          OR (status IN ('waiting','waiting_device','paused','partial') AND json_extract(CAST(doc AS TEXT),'$.deadline') <= ?
              AND (status <> 'partial' OR json_extract(CAST(doc AS TEXT),'$.code') = 'delivery_unconfirmed'))
          ORDER BY rowid")?
        .query_map([Utc::now().to_rfc3339_opts(SecondsFormat::Millis,true)], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        if let Some(_guard) = lock(f, &id)? {
            // Expiring a suspended run also releases its private work.
            let tx = engine::transaction(&db)?;
            let mut d = read(&tx, &id)?;
            if control::stopping(&tx, &id)? {
                control::cancel(&tx, &mut d)?;
                tx.commit()?;
                return Ok(true);
            }
            tx.commit()?;
            if matches!(d["status"].as_str(), Some("running" | "queued")) {
                resume(f, &db, d, false)?;
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub fn recover(f: &Factory, id: &str, send: bool, target: Option<&str>) -> Result<V> {
    let db = f.db()?;
    let _guard = lock(f, id)?.ok_or_else(|| conflict("Цель уже выполняется"))?;
    let tx = engine::transaction(&db)?;
    let mut d = read(&tx, id)?;
    if control::stopping(&tx, id)? {
        control::cancel(&tx, &mut d)?;
        tx.commit()?;
        return Ok(d);
    }
    tx.commit()?;
    if let Some(t) = target
        && (send
            || d["code"] != "delivery_unconfirmed"
            || !d["receipts"][t].is_null()
            || d["effects"][t].is_null())
    {
        return Err(conflict("Нет такой неподтверждённой доставки"));
    }
    if d["code"] == "delivery_unconfirmed" {
        // Persist the selected scope through a crash while recovering.
        d["retry_only"] = json!(target);
    }
    if d["status"] == "succeeded" || (d["status"] == "paused" && !send) {
        return Ok(d);
    }
    if !(matches!(d["status"].as_str(), Some("running" | "queued" | "paused"))
        || d["status"] == "partial" && d["code"] == "delivery_unconfirmed")
    {
        return Err(conflict("Для этой цели продолжение недоступно"));
    }
    if send && d["send_requested"] != true {
        return Err(conflict("Исходная цель не допускает отправку"));
    }
    resume(f, &db, d, send)
}
fn resume(f: &Factory, db: &Connection, mut d: V, send: bool) -> Result<V> {
    let id = text(&d["id"])?.to_owned();
    let load = || -> Result<Goal> {
        let spec: V = serde_json::from_slice(&get(db, &id, "request")?)?;
        ensure!(
            hash(&json!([spec, d["send_requested"]])) == d["fingerprint"],
            "Запрос изменён"
        );
        let g = request(&spec)?;
        ensure!(
            d["agent"] == g.agent && d["version"] == g.version,
            "Версия изменилась"
        );
        Ok(g)
    };
    let Ok(g) = load() else {
        finish(
            &mut d,
            "checkpoint_invalid",
            "Нет проверенной копии задания. Повтор действий заблокирован",
        );
        let tx = engine::transaction(db)?;
        if control::stopping(&tx, &id)? {
            control::cancel(&tx, &mut d)?;
        } else {
            clear(&tx, &id)?;
            save(&tx, &d)?;
        }
        tx.commit()?;
        return Ok(d);
    };
    let deadline = pipeline::instant(&d["deadline"])?;
    let send = send
        || d["trigger"]["profile_hash"].is_string()
        || d["trigger"]["runtime_hash"].is_string();
    let from = d["status"].take();
    d["status"] = json!("running");
    d["code"] = V::Null;
    d["reason"] = V::Null;
    let mut r = Run {
        f,
        db,
        g: &g,
        d,
        send,
        deadline,
    };
    r.event(json!({"action":if from=="queued"{"dequeue"}else{"recover"},"from":from,"at":now()}));
    save(db, &r.d)?;
    execute(r)
}

fn execute(mut r: Run<'_>) -> Result<V> {
    let clock = std::time::Instant::now();
    let before = overview::usage();
    let result = r.drive();
    overview::measure(&mut r.d, clock, before);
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
            .is_some_and(|o| !o.is_empty() && o.len() < r.g.targets.len())
    {
        r.d["status"] = json!("partial");
    }

    let tx = engine::transaction(r.db)?;
    if control::stopping(&tx, text(&r.d["id"])?)? {
        control::cancel(&tx, &mut r.d)?;
        tx.commit()?;
        return Ok(r.d);
    }
    if r.d["status"] == "succeeded"
        && !r.g.targets.is_empty()
        && let Ok(Some(value)) = &result
    {
        triggers::published(r.f, &tx, r.g, &r.d, value)?;
    }
    if r.d["status"] != "paused"
        && r.d["status"] != "waiting_device"
        && r.d["code"] != "delivery_unconfirmed"
        && !(r.d["status"] == "waiting" && r.d["trigger"].is_object())
    {
        clear(&tx, text(&r.d["id"])?)?;
    }
    save(&tx, &r.d)?;
    tx.commit()?;
    if let Ok(Some(value)) = result {
        r.d["result"] = value
    }
    Ok(r.d)
}
