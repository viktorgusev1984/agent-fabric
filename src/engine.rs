use super::*;
use releases::{candidate, check_units, clean, verify};
use rusqlite::{Transaction, TransactionBehavior};

#[derive(Clone)]
pub struct Factory {
    pub root: PathBuf,
    pub(crate) jobs: development::dispatch::Index,
}
pub fn active(db: &Connection) -> Result<i64> {
    Ok(db.query_row("SELECT version FROM current", [], |r| r.get(0))?)
}
pub fn release(db: &Connection, v: i64) -> Result<V> {
    let (raw, signature): (Vec<u8>, String) = db
        .query_row(
            "SELECT manifest,signature FROM releases WHERE version=?",
            [v],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or_else(|| absent("Выпуск не найден"))?;
    if digest(&raw) != signature {
        return Err(conflict("Нарушена целостность выпуска"));
    }
    Ok(serde_json::from_slice(&raw)?)
}
fn publish(db: &Connection, m: &V, reason: &str) -> Result<i64> {
    verify(m)?;
    let raw = serde_json::to_vec(m)?;
    let signature = digest(&raw);
    db.execute(
        "INSERT OR IGNORE INTO releases(signature,manifest,created,reason) VALUES(?,?,?,?)",
        params![signature, raw, now(), reason],
    )?;
    let v = db.query_row(
        "SELECT version FROM releases WHERE signature=?",
        [signature],
        |r| r.get(0),
    )?;
    db.execute("INSERT OR REPLACE INTO current VALUES(1,?)", [v])?;
    Ok(v)
}
pub fn load(db: &Connection, id: &str) -> Result<V> {
    let raw: Vec<u8> = db
        .query_row("SELECT doc FROM runs WHERE id=?", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| absent("Запуск не найден"))?;
    Ok(serde_json::from_slice(&raw)?)
}
fn put(db: &Connection, r: &V) -> Result<()> {
    db.execute(
        "UPDATE runs SET doc=?,status=? WHERE id=?",
        params![serde_json::to_vec(r)?, text(&r["status"])?, text(&r["id"])?],
    )?;
    Ok(())
}
fn snapshot(db: &Connection, r: &V) -> Result<V> {
    let raw: Vec<u8> = db.query_row(
        "SELECT raw FROM runs WHERE id=?",
        [text(&r["id"])?],
        |row| row.get(0),
    )?;
    if digest(&raw) != r["input_hash"] {
        return Err(conflict("Изменился закреплённый вход"));
    }
    Ok(serde_json::from_slice(&raw)?)
}
fn content(db: &Connection, r: &V) -> Result<Vec<u8>> {
    let raw: Option<Vec<u8>> = db.query_row(
        "SELECT output FROM runs WHERE id=?",
        [text(&r["id"])?],
        |row| row.get(0),
    )?;
    raw.filter(|v| digest(v) == r["output_hash"])
        .ok_or_else(|| conflict("Нет подтверждённой копии отчёта"))
}
fn event(r: &mut V, step: &str, msg: &str, status: &str) {
    let at = now();
    r["step"] = step.into();
    r["updated_at"] = json!(at);
    r["status"] = status.into();
    r["events"]
        .as_array_mut()
        .unwrap()
        .push(json!({"step":step,"at":at,"message":msg}));
}
fn stop(r: &mut V, msg: &str, status: &str) {
    r["error"] = msg.into();
    r["deadline"] = V::Null;
    event(r, "F", msg, status);
}
fn write_once(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent)?;
    if !path.try_exists()? {
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(data)?;
        tmp.as_file().sync_all()?;
        if let Err(e) = fs::hard_link(tmp.path(), path)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
    }
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() == data.len() as u64 && fs::read(path)? == data,
        "Конфликт содержимого. Файл не заменён"
    );
    Ok(())
}
pub fn transaction(db: &Connection) -> Result<Transaction<'_>> {
    Ok(Transaction::new_unchecked(
        db,
        TransactionBehavior::Immediate,
    )?)
}
fn documents(db: &Connection, sql: &str) -> Result<Vec<V>> {
    let mut stmt = db.prepare(sql)?;
    stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))?
        .map(|row| Ok(serde_json::from_slice(&row?)?))
        .collect()
}

impl Factory {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        let f = Self { root, jobs: Default::default() };
        let db = f.db()?;
        db.execute_batch(include_str!("schema.sql"))?;
        let tx = transaction(&db)?;
        if tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? == 0 {
            tx.execute_batch(include_str!("checks.sql"))?;
        }
        if !tx.prepare("SELECT 1 FROM current")?.exists([])? {
            publish(
                &tx,
                &candidate(true, "Длительность, ч")?,
                "Контрольная задача владельца",
            )?;
        }
        tx.commit()?;
        Ok(f)
    }
    pub fn db(&self) -> Result<Connection> {
        let conn = Connection::open(self.root.join("fabric.db"))?;
        conn.busy_timeout(Duration::from_secs(15))?;
        Ok(conn)
    }
    pub fn state(&self) -> Result<V> {
        let db = self.db()?;
        let tx = db.unchecked_transaction()?;
        let mut releases = vec![];
        let mut stmt =
            tx.prepare("SELECT version,reason,created FROM releases ORDER BY version DESC")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let v = row.get::<_, i64>(0)?;
            let mut m = release(&tx, v)?;
            m["version"] = v.into();
            m["reason"] = row.get::<_, String>(1)?.into();
            m["created_at"] = row.get::<_, String>(2)?.into();
            releases.push(m);
        }
        Ok(
            json!({"active":active(&tx)?,"releases":releases,"runs":documents(&tx,"SELECT doc FROM runs ORDER BY rowid DESC")?}),
        )
    }
    pub fn revise(&self, base: i64, m: &V, reason: &str) -> Result<i64> {
        let db = self.db()?;
        let tx = transaction(&db)?;
        if active(&tx)? != base {
            return Err(conflict("Активный выпуск изменился"));
        }
        // Changing the active release via build also crosses the runtime boundary.
        if verify(&release(&tx, base)?).is_err() {
            ensure!(
                !tx.prepare("SELECT 1 FROM runs WHERE status in ('waiting','running','queued')")?
                    .exists([])?,
                "Завершите старые запуски перед миграцией"
            );
        }
        let v = publish(&tx, m, reason)?;
        tx.commit()?;
        Ok(v)
    }
    pub fn migrate(&self) -> Result<i64> {
        let db = self.db()?;
        let base = active(&db)?;
        let old = release(&db, base)?;
        if verify(&old).is_ok() {
            return Ok(base);
        }
        let m = candidate(
            old["exclude_bots"].as_bool().context("Нет правила")?,
            text(&old["header"])?,
        )?;
        for k in [
            "agent",
            "contract",
            "trace",
            "header",
            "description",
            "graph",
        ] {
            ensure!(m[k] == old[k], "Несовместимый выпуск")
        }
        self.revise(base, &m, "Повторная проверка правил на встроенных эталонах")
    }
    pub fn capture(&self, id: &str) -> Result<V> {
        let db = self.db()?;
        let r = load(&db, id)?;
        if r["status"] != "done" {
            return Err(conflict("Нужен завершённый запуск"));
        }
        let m = release(&db, r["version"].as_i64().unwrap())?;
        verify(&m)?;
        content(&db, &r)?;
        let mut t = fields(&m, &["agent", "contract", "trace"]);
        t["owner"] = fields(&m, &["header", "exclude_bots"]);
        t["expected"] = r["metrics"].clone();
        Ok(t)
    }
    pub fn report(&self, id: &str) -> Result<Vec<u8>> {
        let db = self.db()?;
        content(&db, &load(&db, id)?)
    }
    pub fn enqueue(
        &self,
        p: &V,
        mode: &str,
        header: Option<&str>,
        key: Option<&str>,
        base: Option<i64>,
    ) -> Result<String> {
        self.submit(p, mode, header, key, base, None)
    }
    pub fn replay(&self, id: &str) -> Result<String> {
        self.submit(&V::Null, "ask", None, None, None, Some(id))
    }
    fn submit(
        &self,
        p: &V,
        mode: &str,
        header: Option<&str>,
        key: Option<&str>,
        base: Option<i64>,
        parent: Option<&str>,
    ) -> Result<String> {
        ensure!(matches!(mode, "ask" | "auto"), "Неизвестный режим");
        let db = self.db()?;
        let tx = transaction(&db)?;
        let current = active(&tx)?;
        if base.is_some_and(|b| b != current) {
            return Err(conflict("Выпуск изменился"));
        }
        let (old, input);
        let (p, v, header, mode) = if let Some(id) = parent {
            old = load(&tx, id)?;
            input = snapshot(&tx, &old)?;
            (
                &input,
                old["version"].as_i64().unwrap(),
                old["header"].as_str(),
                text(&old["mode"])?,
            )
        } else {
            (p, current, header, mode)
        };
        ensure!(
            matches!(p["source"].as_str(), Some("s3" | "gitlab"))
                && text(&p["period"])?.len() <= 12,
            "Выберите пакет gitlab или s3 с периодом"
        );
        let raw = serde_json::to_vec(p)?;
        ensure!(raw.len() <= LIMIT, "Пакет превышает 12 МиБ");
        let input_hash = digest(&raw);
        let request = hash(&json!([input_hash, header, mode]));
        if let Some(key) = key {
            ensure!(
                (1..=128).contains(&key.chars().count()),
                "Неверная длина ключа события"
            );
            if let Some((id, h)) = tx
                .query_row(
                    "SELECT id,request_hash FROM runs WHERE event_key=?",
                    [key],
                    |r| Ok((r.get(0)?, r.get::<_, String>(1)?)),
                )
                .optional()?
            {
                if h != request {
                    return Err(conflict("Ключ события уже занят другим запросом"));
                }
                return Ok(id);
            }
        }
        let m = release(&tx, v)?;
        verify(&m)?;
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let label = clean(header.unwrap_or(text(&m["header"])?))?;
        let mut r = json!({
            "id": id, "version": v, "parent": parent, "mode": mode, "header": label,
            "input_hash": input_hash, "output_hash": null, "size": null, "created_at": now(),
            "source": p["source"], "period": p["period"], "metrics": null, "summary": null,
            "error": null, "deadline": null, "deliveries": [], "events": [], "decision": null
        });
        event(&mut r, "T", "Закреплены вход и выпуск", "queued");
        tx.execute(
            "INSERT INTO runs(id,status,doc,raw,event_key,request_hash) VALUES(?,'queued',?,?,?,?)",
            params![id, serde_json::to_vec(&r)?, raw, key, request],
        )?;
        tx.commit()?;
        Ok(id)
    }
    pub fn decide(&self, id: &str, action: &str) -> Result<V> {
        ensure!(
            matches!(action, "stop" | "once" | "always"),
            "Неизвестное действие"
        );
        let db = self.db()?;
        let tx = transaction(&db)?;
        let mut r = load(&tx, id)?;
        if r["decision"]["action"] == action {
            return Ok(r["decision"].clone());
        }
        if r["status"] != "waiting" {
            return Err(conflict("Нет ожидающего решения"));
        }
        if text(&r["deadline"])? <= now().as_str() {
            stop(&mut r, "Срок решения истёк", "stopped");
            put(&tx, &r)?;
            tx.commit()?;
            return Err(conflict("Срок решения истёк"));
        }
        let v = r["version"].as_i64().unwrap();
        let mut d = fields(&r, &["input_hash", "version", "header"]);
        d["at"] = now().into();
        d["action"] = action.into();
        if action == "stop" {
            stop(&mut r, "Владелец остановил выпуск отчёта", "stopped")
        } else {
            let m = release(&tx, v)?;
            verify(&m)?;
            snapshot(&tx, &r)?;
            let header = text(&r["header"])?;
            check_units(header)?;
            if action == "always" {
                if active(&tx)? != v {
                    return Err(conflict(
                        "Выпуск изменился. Доступно только разовое разрешение",
                    ));
                }
                d["published"] = publish(
                    &tx,
                    &candidate(m["exclude_bots"] == true, header)?,
                    &format!("Владелец подтвердил колонку в {id}"),
                )?
                .into();
            }
            r["deadline"] = V::Null;
            event(&mut r, "X", "Владелец разрешил эту колонку", "queued");
        }
        r["decision"] = d.clone();
        put(&tx, &r)?;
        tx.commit()?;
        Ok(d)
    }
    pub fn retry(&self, id: &str) -> Result<()> {
        let db = self.db()?;
        let tx = transaction(&db)?;
        let mut r = load(&tx, id)?;
        if r["status"] != "partial" {
            return Err(conflict("Нет незавершённых доставок"));
        }
        content(&tx, &r)?;
        r["error"] = V::Null;
        event(
            &mut r,
            "S",
            "Повтор только незавершённых доставок",
            "queued",
        );
        put(&tx, &r)?;
        tx.commit()?;
        Ok(())
    }
    pub fn worker(&self) -> Result<Worker> {
        let lock = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.root.join("worker.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(conflict("Исполнитель уже запущен")),
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        let db = self.db()?;
        let tx = transaction(&db)?;
        verify(&release(&tx, active(&tx)?)?)
            .context("Для запуска исполнителя обновите выпуск командой migrate")?;
        for mut r in documents(&tx, "SELECT doc FROM runs WHERE status='running'")? {
            let step = r["step"].clone();
            event(
                &mut r,
                text(&step)?,
                "Восстановление с последней контрольной точки",
                "queued",
            );
            put(&tx, &r)?;
        }
        tx.commit()?;
        Ok(Worker {
            _lock: lock,
            db,
            f: self.clone(),
        })
    }
    pub fn process(&self, id: &str, wait: bool) -> Result<V> {
        let start = std::time::Instant::now();
        loop {
            match self.worker() {
                Ok(w) => w.drain()?,
                Err(e) if e.downcast_ref::<Status>().is_some_and(|s| s.0 == 409) => {}
                Err(e) => return Err(e),
            }
            let r = load(&self.db()?, id)?;
            if !wait
                || start.elapsed() >= Duration::from_secs(90)
                || !matches!(r["status"].as_str(), Some("running" | "queued"))
            {
                return Ok(r);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}

pub struct Worker {
    _lock: fs::File,
    db: Connection,
    f: Factory,
}
impl Worker {
    pub fn drain(&self) -> Result<()> {
        while self.tick()? {}
        Ok(())
    }
    pub fn tick(&self) -> Result<bool> {
        let tx = transaction(&self.db)?;
        for mut w in documents(&tx, "SELECT doc FROM runs WHERE status='waiting'")? {
            if text(&w["deadline"])? <= now().as_str() {
                stop(&mut w, "Срок решения истёк", "stopped");
                put(&tx, &w)?;
            }
        }
        let Some(mut r) = documents(
            &tx,
            "SELECT doc FROM runs WHERE status='queued' ORDER BY rowid LIMIT 1",
        )?
        .pop() else {
            tx.commit()?;
            return Ok(false);
        };
        r["status"] = "running".into();
        put(&tx, &r)?;
        tx.commit()?;
        if let Err(e) = self.build(&mut r).and_then(|_| {
            if r["status"] == "running" {
                self.deliver(&mut r)
            } else {
                Ok(())
            }
        }) {
            let msg = format!("Шаг {}. {e}", text(&r["step"])?);
            stop(&mut r, &msg, "failed");
            put(&self.db, &r)?;
        }
        Ok(true)
    }
    fn build(&self, r: &mut V) -> Result<()> {
        if !r["output_hash"].is_null() {
            return Ok(());
        }
        let id = text(&r["id"])?.to_owned();
        let db = &self.db;
        let m = release(db, r["version"].as_i64().unwrap())?;
        verify(&m)?;
        let p = snapshot(db, r)?;
        let saved: Option<Vec<u8>> =
            db.query_row("SELECT checkpoint FROM runs WHERE id=?", [&id], |r| {
                r.get(0)
            })?;
        let rows: Vec<pipeline::Row> = if let Some(raw) = saved {
            serde_json::from_slice(&raw)?
        } else {
            event(r, "V", "Проверка схемы и полноты входа", "running");
            put(db, r)?;
            let (rows, metrics) = pipeline::evaluate(&p, m["exclude_bots"] == true)?;
            event(
                r,
                "D",
                &format!("После отбора осталось {} MR", rows.len()),
                "running",
            );
            r["summary"] = pipeline::summary(&metrics)?.into();
            r["metrics"] = metrics;
            event(
                r,
                if rows.is_empty() { "E" } else { "L" },
                "Локальное резюме по агрегатам",
                "running",
            );
            event(r, "X", "Проверка колонки до записи", "running");
            if r["header"] != m["header"] {
                check_units(text(&r["header"])?)?;
                if r["mode"] == "auto" {
                    stop(
                        r,
                        "Незнакомая колонка. Автономный режим запрещает запись",
                        "stopped",
                    )
                } else {
                    r["deadline"] = (Utc::now() + chrono::Duration::hours(24))
                        .to_rfc3339_opts(SecondsFormat::Millis, false)
                        .into();
                    event(
                        r,
                        "X",
                        "Требуется подтверждение календарных часов",
                        "waiting",
                    );
                }
            }
            let tx = transaction(db)?;
            tx.execute(
                "UPDATE runs SET checkpoint=? WHERE id=?",
                params![serde_json::to_vec(&rows)?, id],
            )?;
            put(&tx, r)?;
            tx.commit()?;
            if r["status"] != "running" {
                return Ok(());
            }
            rows
        };
        check_units(text(&r["header"])?)?;
        if r["header"] != m["header"] {
            let d = &r["decision"];
            ensure!(
                matches!(d["action"].as_str(), Some("once" | "always"))
                    && ["input_hash", "version", "header"]
                        .iter()
                        .all(|&k| d[k] == r[k]),
                "Нет действующего подтверждения"
            );
        }
        event(r, "J", "Сборка и проверка XLSX", "running");
        let bytes = workbook::make(
            &rows,
            &r["metrics"],
            text(&r["summary"])?,
            text(&r["header"])?,
        )?;
        r["output_hash"] = digest(&bytes).into();
        r["size"] = bytes.len().into();
        event(r, "S", "Сохранён проверенный отчёт", "running");
        let tx = transaction(db)?;
        tx.execute(
            "UPDATE runs SET output=?,checkpoint=NULL WHERE id=?",
            params![bytes, id],
        )?;
        put(&tx, r)?;
        tx.commit()?;
        Ok(())
    }
    fn deliver(&self, r: &mut V) -> Result<()> {
        let data = content(&self.db, r)?;
        let id = text(&r["id"])?.to_owned();
        ensure!(re!("^[a-f0-9]{12}$").is_match(&id), "Неверный ID запуска");
        for target in ["workspace", "archive"] {
            let receipts = r["deliveries"].as_array_mut().unwrap();
            let pos = receipts.iter().position(|v| v["target"] == target);
            if pos.is_some_and(|i| receipts[i]["status"] == "done") {
                continue;
            }
            let err = write_once(
                &self.f.root.join(target).join(&id).join("weekly.xlsx"),
                &data,
            )
            .err()
            .map(|_| "Не удалось подтвердить запись");
            let receipt = json!({"target":target,"status":if err.is_some(){"failed"}else{"done"},"error":err,"at":now()});
            if let Some(i) = pos {
                receipts[i] = receipt
            } else {
                receipts.push(receipt)
            }
            event(
                r,
                "S",
                &format!("{target} • {}", err.unwrap_or("контрольная сумма совпала")),
                "running",
            );
            put(&self.db, r)?;
        }
        if list(&r["deliveries"])?
            .iter()
            .all(|v| v["status"] == "done")
        {
            event(r, "A", "Обе копии подтверждены", "done")
        } else {
            r["error"] = "Часть доставок не подтверждена".into();
            event(r, "S", "Часть доставок не подтверждена", "partial")
        }
        put(&self.db, r)
    }
}
