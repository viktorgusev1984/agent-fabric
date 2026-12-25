use super::*;

fn name(b: &V) -> Result<&str> {
    let s = text(&b["name"])?;
    ensure!(
        s != "weekly-report" && re!("^[a-z][a-z0-9-]{0,47}$").is_match(s),
        "Неверное имя агента"
    );
    Ok(s)
}
fn head(db: &Connection, name: &str) -> Result<(i64, String)> {
    Ok(db
        .query_row(
            "SELECT revision,plan_id FROM agent_heads WHERE name=?",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or_default())
}
fn load(db: &Connection, id: &str) -> Result<V> {
    let raw: Vec<u8> = db
        .query_row("SELECT doc FROM agent_plans WHERE id=?", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| absent("План не найден"))?;
    if digest(&raw) != id {
        return Err(conflict("Нарушена целостность плана"));
    }
    Ok(serde_json::from_slice(&raw)?)
}
fn preview(db: &Connection, b: &V) -> Result<V> {
    let name = name(b)?;
    let (fmt, start, messages) = session::read(text(&b["session"])?, b["turns"].as_str())?;
    let replies = b["replies"] == true;
    let (mut selected, mut skipped, mut turns) = (vec![], vec![], vec![]);
    for (i, t) in messages.iter().enumerate() {
        let n = i + start;
        if re!(patterns::ONCE).is_match(&t.owner) {
            skipped.push(n);
            continue;
        }
        let mut seen = HashSet::new();
        let tools = t
            .tools
            .iter()
            .filter(|s| re!("^[A-Za-z0-9_.-]{1,100}$").is_match(s) && seen.insert(*s))
            .collect::<Vec<_>>();
        let mut row = json!({"turn":n,"owner":t.owner,"tools":tools});
        if replies {
            row["assistant"] = json!(t.replies)
        }
        turns.push(n);
        selected.push(row);
    }
    ensure!(
        (1..=100).contains(&selected.len()),
        "Выберите от 1 до 100 постоянных указаний"
    );
    let selected = V::Array(selected);
    ensure!(
        selected.to_string().len() <= 48 * 1024,
        "Выберите до 48 КиБ"
    );
    provider::check(&selected)?;
    let source = json!({"format":fmt,"turns":turns,"skipped":skipped,"include_replies":replies,"fingerprint":hash(&selected)});
    let provider = harness::select(b.get("client").map(text).transpose()?)?;
    let skill = include_str!("../skills/fabric-plan/SKILL.md").trim_end();
    let prompt = if provider["client"].is_string() {
        skill.to_owned()
    } else {
        format!(
            "Plan schema (JSON Schema):\n{}\n{skill}",
            parse(include_str!("plan.schema.json"))?
        )
    };
    let mut review = json!({"name":name,"base":head(db,name)?.0,"source":source,"messages":[{"role":"system","content":prompt},{"role":"user","content":selected.to_string()}],"provider":provider});
    review["generation"] = generation::settings(&review["provider"])?;
    review["fingerprint"] = hash(&review).into();
    Ok(review)
}
fn draft(db: &Connection, b: &V) -> Result<V> {
    let p = preview(db, b)?;
    if b["fingerprint"] != p["fingerprint"] {
        return Err(conflict("Повторите предпросмотр"));
    }
    let send = b["send"] == true;
    ensure!(
        send == b["response"].is_null(),
        "Выберите один источник плана"
    );
    let (plan, calls, attempts) = if send {
        generation::generate(&p)?
    } else {
        let plan = provider::object(text(&b["response"])?)?;
        provider::check(&plan)?;
        let calls = plan::validate(&plan, &p["source"]["turns"])?;
        (plan, calls, 0)
    };
    let model = &p["provider"];
    ensure!(!calls || !model.is_null(), "Шагам llm нужен провайдер");
    let name = name(b)?;
    let doc = json!({"schema":1,"name":name,"base":p["base"],"source":p["source"],"generator":if send{model.clone()}else{json!("harness")},"runtime":if calls{model.clone()}else{V::Null},"plan":plan});
    let pid = hash(&doc);
    let tx = engine::transaction(db)?;
    if p["base"] != head(&tx, name)?.0 {
        return Err(conflict("Изменилась активная версия"));
    }
    tx.execute(
        "INSERT OR IGNORE INTO agent_plans VALUES (?,?,?,?)",
        params![pid, name, serde_json::to_vec(&doc)?, now()],
    )?;
    tx.commit()?;
    let mut result = show(db, &pid)?;
    // Attempts belong to this request, not the content-addressed plan.
    result["attempts"] = attempts.into();
    Ok(result)
}
fn show(db: &Connection, id: &str) -> Result<V> {
    let mut d = load(db, id)?;
    let (revision, active) = head(db, name(&d)?)?;
    let mut stmt=db.prepare("SELECT id,trial,created,elapsed_ms,input_hash,result_hash FROM agent_runs WHERE plan_id=? ORDER BY id DESC LIMIT 10")?;
    let runs = stmt
        .query_map([id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "trial": r.get::<_, bool>(1)?,
                "created": r.get::<_, String>(2)?, "elapsed_ms": r.get::<_, i64>(3)?,
                "input_hash": r.get::<_, String>(4)?, "result_hash": r.get::<_, String>(5)?
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    d["id"] = id.into();
    d["revision"] = revision.into();
    d["active"] = (active == id).into();
    d["runs"] = runs.into();
    let mut stmt = db.prepare(
        "SELECT id,started,status,run_id FROM agent_trials WHERE plan_id=? ORDER BY id DESC LIMIT 10",
    )?;
    let trials = stmt.query_map([id], |r| {
        Ok(json!({
            "id": r.get::<_, i64>(0)?, "started": r.get::<_, String>(1)?,
            "status": r.get::<_, String>(2)?, "run": r.get::<_, Option<i64>>(3)?
        }))
    })?;
    d["trials"] = trials.collect::<rusqlite::Result<Vec<_>>>()?.into();
    Ok(d)
}
fn listing(db: &Connection) -> Result<V> {
    let mut stmt = db.prepare("SELECT id,name,created FROM agent_plans ORDER BY rowid DESC")?;
    let mut rows = stmt.query([])?;
    let mut plans = vec![];
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let name: String = row.get(1)?;
        let (revision, active) = head(db, &name)?;
        plans.push(json!({"id":id,"name":name,"created":row.get::<_,String>(2)?,"title":load(db,&id)?["plan"]["name"],"revision":revision,"active":active==id}));
    }
    Ok(plans.into())
}
fn check_model(d: &V) -> Result<()> {
    if !d["runtime"].is_null()
        && harness::select(Some(d["runtime"]["client"].as_str().unwrap_or("http")))? != d["runtime"]
    {
        return Err(conflict("Изменился провайдер LLM"));
    }
    Ok(())
}
fn execute(db: &Connection, id: &str, b: &V, trial: bool) -> Result<V> {
    if !trial {
        let (rev, active) = head(db, name(b)?)?;
        if active.is_empty() {
            return Err(absent("У агента нет активной версии"));
        }
        if !b["expected"].is_null() && b["expected"] != active {
            return Err(conflict("Активная версия изменилась"));
        }
        let d = load(db, &active)?;
        let mut out = run(db, &active, &d, b, None)?;
        out["revision"] = rev.into();
        return Ok(out);
    }

    // Commit admission before validation or model I/O. A process crash leaves
    // this attempt pending, so a previous approval cannot become valid again.
    let d = load(db, id)?;
    db.execute(
        "INSERT INTO agent_trials(plan_id,started,status) VALUES(?,?,'pending')",
        params![id, now()],
    )?;
    let attempt = db.last_insert_rowid();
    let result = run(db, id, &d, b, Some(attempt));
    if result.is_err() {
        db.execute(
            "UPDATE agent_trials SET status='failed' WHERE id=? AND status='pending'",
            [attempt],
        )?;
    }
    result
}
fn run(db: &Connection, id: &str, d: &V, b: &V, attempt: Option<i64>) -> Result<V> {
    let plan = &d["plan"];
    let calls = plan::validate(plan, &d["source"]["turns"])?;
    ensure!(
        !calls || (b["send"] == true && !d["runtime"].is_null()),
        "Подтвердите отправку данных провайдеру"
    );
    check_model(d)?;
    let trial = attempt.is_some();
    let inputs = if trial && b["inputs"].is_null() {
        &plan["example"]
    } else {
        &b["inputs"]
    };
    let start = std::time::Instant::now();
    let mut out = plan::execute(plan, inputs, &d["runtime"])?;
    let elapsed = start.elapsed().as_millis() as i64;
    let (ih, rh) = (hash(inputs), hash(&out["result"]));
    let tx = engine::transaction(db)?;
    tx.execute("INSERT INTO agent_runs(plan_id,trial,input_hash,result_hash,created,elapsed_ms) VALUES(?,?,?,?,?,?)",params![id,trial,ih,rh,now(),elapsed])?;
    let rid = tx.last_insert_rowid();
    if let Some(attempt) = attempt {
        ensure!(tx.execute(
            "UPDATE agent_trials SET status='succeeded',run_id=? WHERE id=? AND status='pending'",
            params![rid, attempt],
        )? == 1, "Не найдена начатая проба");
        let latest: i64 = tx.query_row(
            "SELECT MAX(id) FROM agent_trials WHERE plan_id=?",
            [id],
            |row| row.get(0),
        )?;
        if latest == attempt {
            out["approval"] = hash(&json!([rid, id, 1, ih, rh])).into();
        }
    }
    tx.commit()?;
    out["id"] = id.into();
    out["run"] = rid.into();
    out["elapsed_ms"] = elapsed.into();
    Ok(out)
}
fn publish(db: &Connection, id: &str, b: &V) -> Result<V> {
    let tx = engine::transaction(db)?;
    let doc = load(&tx, id)?;
    let name = name(&doc)?;
    let (mut rev, active) = head(&tx, name)?;
    // Only plans with no recorded attempts can use a pre-upgrade trial.
    // A pending or failed attempt has a NULL run_id and authorizes nothing.
    let approval = tx
        .query_row(
            "SELECT id,input_hash,result_hash FROM agent_runs
         WHERE plan_id=?1 AND trial=1 AND (
           NOT EXISTS (SELECT 1 FROM agent_trials WHERE plan_id=?1)
           OR id=(SELECT run_id FROM agent_trials WHERE plan_id=?1 ORDER BY id DESC LIMIT 1)
         ) ORDER BY id DESC LIMIT 1",
            [id],
            |r| {
                let trial: i64 = r.get(0)?;
                let input: String = r.get(1)?;
                let result: String = r.get(2)?;
                Ok(hash(&json!([trial, id, 1, input, result])))
            },
        )
        .optional()?;
    if approval.is_none() || approval.as_deref() != b["approval"].as_str() {
        return Err(conflict("Проверьте результат последнего пробного запуска"));
    }
    if active != id {
        if doc["base"] != rev {
            return Err(conflict("Черновик устарел"));
        }
        check_model(&doc)?;
        rev += 1;
        tx.execute(
            "INSERT OR REPLACE INTO agent_heads VALUES(?,?,?)",
            params![name, rev, id],
        )?;
    }
    tx.commit()?;
    Ok(json!({"id":id,"name":name,"revision":rev}))
}
pub fn handle(f: &Factory, action: &str, id: &str, b: &V) -> Result<V> {
    let db = f.db()?;
    match action {
        "list" => listing(&db),
        "show" => show(&db, id),
        "preview" => preview(&db, b),
        "draft" => draft(&db, b),
        "publish" => publish(&db, id, b),
        "invoke" | "trial" => execute(&db, id, b, action == "trial"),
        _ => Err(absent("Команда не найдена")),
    }
}
