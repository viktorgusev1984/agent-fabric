use super::*;

fn name(b: &V) -> Result<&str> {
    let s = text(&b["name"])?;
    ensure!(
        s != "weekly-report" && re!("^[a-z][a-z0-9-]{0,47}$").is_match(s),
        "Неверное имя агента"
    );
    Ok(s)
}
pub(crate) fn head(db: &Connection, name: &str) -> Result<(i64, String)> {
    Ok(db
        .query_row(
            "SELECT revision,plan_id FROM agent_heads WHERE name=?",
            [name],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or_default())
}
pub(crate) fn load(db: &Connection, id: &str) -> Result<V> {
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
    let (fmt, start, messages, excluded) =
        session::inspect(text(&b["session"])?, b["turns"].as_str())?;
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
    if let Some(guidance) = b["guidance"].as_str() {
        ensure!(
            !guidance.trim().is_empty() && guidance.len() <= 8192,
            "Уточнение должно занимать до 8 КиБ"
        );
        let n =
            messages.len() + excluded["outside_range"].as_u64().unwrap_or_default() as usize + 1;
        ensure!(
            !re!(patterns::ONCE).is_match(guidance),
            "Добавьте только постоянные указания"
        );
        selected.push(json!({"turn":n,"owner":guidance,"tools":[]}));
        turns.push(n);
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
    ensure!(
        (b["team"] != true && b["prepare"] != true) || b["native"] == true,
        "Подготовка проекта и Teams требуют нативного запуска"
    );
    if b["native"] == true {
        ensure!(
            b["mcp"] != true && b["autonomous"] != true,
            "Выберите один режим исполнения"
        );
        let cap = native::binding(
            &provider,
            &selected,
            b["team"] == true,
            name,
            b["prepare"] == true,
        )?;
        review["messages"][0]["content"] = format!("{}{}", autonomous::PROMPT, cap["mcp"]).into();
        review["autonomous"] = cap;
    }
    if b["mcp"] == true {
        let grants = tools::bindings(&selected)?;
        review["messages"][0]["content"] =
            format!("{}{}", tools::PROMPT, tools::contracts(&grants)).into();
        review["tools"] = grants;
    }
    if b["autonomous"] == true {
        review["autonomous"] = autonomous::binding(&provider)?;
        review["messages"][0]["content"] = format!(
            "{}{}",
            autonomous::PROMPT,
            tools::contracts(&review["tools"])
        )
        .into();
    }
    if b["native"] == true || b["audit"] == true || b["mcp"] == true || b["autonomous"] == true {
        ensure!(!provider.is_null(), "Для сверки с диалогом выберите модель");
        review["audit"] = json!(true);
    }
    review["excluded"] = excluded;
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
        let plan = generation::compile(plan)?;
        let calls = plan::validate_bound(&plan, &p["source"]["turns"], &p)?;
        (plan, calls, 0)
    };
    let model = &p["provider"];
    ensure!(!calls || !model.is_null(), "Шагам llm нужен провайдер");
    let name = name(b)?;
    let mut doc = json!({"schema":1,"name":name,"base":p["base"],"source":p["source"],"generator":if send{model.clone()}else{json!("harness")},"runtime":if calls{model.clone()}else{V::Null},"plan":plan});
    if p["autonomous"].is_object() {
        doc["autonomous"] = p["autonomous"].clone();
    }
    if p["tools"].is_object() {
        doc["tools"] = p["tools"].clone();
    }
    if p["audit"] == true {
        doc["grounding"] = json!({"reviewer":model,"targets":grounding::audit(&p,&plan)?});
    }
    let pid = hash(&doc);
    let tx = engine::transaction(db)?;
    if p["base"] != head(&tx, name)?.0 {
        return Err(conflict("Изменилась активная версия"));
    }
    tx.execute(
        "INSERT OR IGNORE INTO agent_plans VALUES (?,?,?,?)",
        params![pid, name, serde_json::to_vec(&doc)?, now()],
    )?;
    native::install(&tx, &pid, &doc)?;
    tx.commit()?;
    let mut result = show(db, &pid)?;
    // Attempts belong to this request, not the content-addressed plan.
    result["attempts"] = attempts.into();
    Ok(result)
}
fn show(db: &Connection, id: &str) -> Result<V> {
    let mut d = load(db, id)?;
    let (revision, active) = head(db, name(&d)?)?;
    let mut stmt=db.prepare("SELECT id,trial,created,elapsed_ms,input_hash,result_hash,(SELECT doc FROM agent_usage WHERE run_id=agent_runs.id) FROM agent_runs WHERE plan_id=? ORDER BY id DESC LIMIT 10")?;
    let runs = stmt
        .query_map([id], |r| {
            Ok(json!({
                "id": r.get::<_, i64>(0)?, "trial": r.get::<_, bool>(1)?,
                "created": r.get::<_, String>(2)?, "elapsed_ms": r.get::<_, i64>(3)?,
                "input_hash": r.get::<_, String>(4)?, "result_hash": r.get::<_, String>(5)?, "usage":overview::read_usage(r,6)?
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    d["id"] = id.into();
    d["revision"] = revision.into();
    d["active"] = (active == id).into();
    d["runs"] = runs.into();
    let mut stmt = db.prepare(
        "SELECT t.id,started,status,run_id,suite_hash,case_count,failures
         FROM agent_trials t LEFT JOIN agent_checks ON attempt=t.id
         WHERE plan_id=? ORDER BY t.id DESC LIMIT 10",
    )?;
    let trials = stmt.query_map([id], |r| {
        Ok(json!({
            "id": r.get::<_, i64>(0)?, "started": r.get::<_, String>(1)?,
            "status": r.get::<_, String>(2)?, "run": r.get::<_, Option<i64>>(3)?,
            "suite":r.get::<_,Option<String>>(4)?, "cases":r.get::<_,Option<i64>>(5)?,
            "failures":r.get::<_,Option<i64>>(6)?
        }))
    })?;
    d["trials"] = trials.collect::<rusqlite::Result<Vec<_>>>()?.into();
    let mut stmt = db.prepare(
        "SELECT revision,plan_id,created,rollback,suite_hash
      FROM agent_activations LEFT JOIN agent_checks USING(attempt) WHERE name=? ORDER BY revision DESC",
    )?;
    let history=stmt.query_map([name(&d)?],|r|Ok(json!({
        "revision":r.get::<_,i64>(0)?,"id":r.get::<_,String>(1)?,"created":r.get::<_,Option<String>>(2)?,
        "rollback":r.get::<_,bool>(3)?,"suite":r.get::<_,Option<String>>(4)?
    })))?;
    d["history"] = history.collect::<rusqlite::Result<Vec<_>>>()?.into();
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
pub(crate) fn check_model(db: &Connection, d: &V) -> Result<()> {
    tools::check(&d["tools"])?;
    if native::enabled(d) {
        native::check(db, d)?;
    } else if d["autonomous"].is_object() {
        ensure!(
            autonomous::binding(&d["runtime"])? == d["autonomous"],
            "Изменились программа или бюджет CLI"
        );
    }
    if !d["runtime"].is_null()
        && harness::select(Some(d["runtime"]["client"].as_str().unwrap_or("http")))? != d["runtime"]
    {
        return Err(conflict("Изменился провайдер LLM"));
    }
    Ok(())
}
pub(crate) fn ready(db: &Connection, d: &V, b: &V) -> Result<()> {
    let calls = plan::validate_bound(&d["plan"], &d["source"]["turns"], d)?;
    ensure!(
        (!d["tools"].is_object() && !native::enabled(d)) || b["allow_tools"] == true,
        "Подтвердите вызовы разрешённых инструментов MCP или проекта CLI"
    );
    ensure!(
        !calls || (b["send"] == true && !d["runtime"].is_null()),
        "Подтвердите отправку данных провайдеру"
    );
    check_model(db, d)
}

fn begin(db: &Connection, id: &str) -> Result<i64> {
    db.execute(
        "INSERT INTO agent_trials(plan_id,started,status) VALUES(?,?,'pending')",
        params![id, now()],
    )?;
    Ok(db.last_insert_rowid())
}
fn complete(db: &Connection, attempt: i64, run: Option<i64>) -> Result<()> {
    let status = if run.is_some() { "succeeded" } else { "failed" };
    ensure!(
        db.execute(
            "UPDATE agent_trials SET status=?,run_id=? WHERE id=? AND status='pending'",
            params![status, run, attempt]
        )? == 1,
        "Проба уже завершена"
    );
    Ok(())
}
fn record(
    db: &Connection,
    id: &str,
    trial: bool,
    input: &V,
    result: &V,
    elapsed: i64,
) -> Result<i64> {
    db.execute("INSERT INTO agent_runs(plan_id,trial,input_hash,result_hash,created,elapsed_ms) VALUES(?,?,?,?,?,?)",
        params![id,trial,hash(input),hash(result),now(),elapsed])?;
    Ok(db.last_insert_rowid())
}

fn measure_execution(
    doc: &V,
    cases: usize,
    semantic: bool,
    work: impl FnOnce() -> Result<V>,
) -> Result<(V, V)> {
    let calls = list(&doc["plan"]["steps"])?
        .iter()
        .filter(|s| s["op"] == "llm")
        .count();
    let calls = (calls + usize::from(semantic)) * cases;
    let mut stats = json!({"model_calls":calls});
    let start = std::time::Instant::now();
    let before = overview::usage();
    let out = work()?;
    let decisions = |v: &V| {
        v["model_calls"].as_u64().map_or_else(
            || v["actions"].as_array().map_or(0, Vec::len),
            |n| n as usize,
        )
    };
    let calls = calls
        + decisions(&out)
        + out["cases"]
            .as_array()
            .into_iter()
            .flatten()
            .map(decisions)
            .sum::<usize>();
    stats["model_calls"] = json!(calls);
    overview::measure(&mut stats, start, before);
    let mut usage = stats["usage"].take();
    usage["model_calls"] = json!(calls);
    Ok((out, usage))
}

fn save_usage(db: &Connection, attempt: Option<i64>, run: Option<i64>, usage: &V) -> Result<()> {
    db.execute(
        "INSERT INTO agent_usage(attempt,run_id,doc) VALUES(?,?,?)",
        params![attempt, run, usage.to_string()],
    )?;
    Ok(())
}

fn execute(db: &Connection, id: &str, b: &V, trial: bool) -> Result<V> {
    let (rev, active) = if trial {
        (0, id.to_owned())
    } else {
        head(db, name(b)?)?
    };
    if active.is_empty() {
        return Err(absent("У агента нет активной версии"));
    }
    if !trial && !b["expected"].is_null() && b["expected"] != active {
        return Err(conflict("Активная версия изменилась"));
    }
    let d = load(db, &active)?;
    let attempt = trial.then(|| begin(db, id)).transpose()?;
    let result = (|| {
        ready(db, &d, b)?;
        let inputs = if trial && b["inputs"].is_null() {
            &d["plan"]["example"]
        } else {
            &b["inputs"]
        };
        let review = semantic::Review::from_request(&d, b)?;
        let (mut out, usage) = measure_execution(&d, 1, review.is_some(), || {
            tools::run(&d, inputs, review.as_ref())
        })?;
        let elapsed = usage["active_us"].as_i64().unwrap_or_default() / 1000;
        let tx = engine::transaction(db)?;
        let run = record(&tx, &active, trial, inputs, &out["result"], elapsed)?;
        save_usage(&tx, attempt, Some(run), &usage)?;
        out["usage"] = usage;
        if let Some(a) = attempt {
            complete(&tx, a, Some(run))?;
        } else {
            out["revision"] = rev.into();
        }
        tx.commit()?;
        out["id"] = json!(active);
        out["run"] = run.into();
        out["elapsed_ms"] = elapsed.into();
        Ok(out)
    })();
    if result.is_err()
        && let Some(a) = attempt
    {
        complete(db, a, None)?;
    }
    result
}

fn latest(db: &Connection, id: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT COALESCE(MAX(id),0) FROM agent_trials WHERE plan_id=?",
        [id],
        |r| r.get(0),
    )?)
}

// Only a full, successful check at the current tip of the trial log can authorize release.
fn proof(db: &Connection, id: &str) -> Result<V> {
    let attempt = latest(db, id)?;
    let row = db
        .query_row(
            "SELECT c.base,c.suite_hash,c.report_hash,c.review,t.run_id
        FROM agent_checks c JOIN agent_trials t ON t.id=c.attempt
        JOIN agent_runs r ON r.id=t.run_id AND r.plan_id=t.plan_id
        WHERE c.attempt=? AND t.status='succeeded' AND c.failures=0 AND c.case_count>0
        AND r.input_hash=c.suite_hash AND r.result_hash=c.report_hash AND r.trial=1",
            [attempt],
            |r| {
                Ok(
                    json!({"base":r.get::<_,i64>(0)?,"suite":r.get::<_,String>(1)?,
            "report":r.get::<_,String>(2)?,"review":r.get::<_,bool>(3)?,"run":r.get::<_,i64>(4)?,
            "id":id,"attempt":attempt}),
                )
            },
        )
        .optional()?;
    row.ok_or_else(|| {
        conflict("Нужен успешный результат последнего пробного запуска с независимыми проверками")
    })
}

fn verify_once(db: &Connection, id: &str, d: &V, b: &V, attempt: i64) -> Result<V> {
    let suite = &b["suite"];
    ready(db, d, b)?;
    checks::validate(&d["plan"], suite)?;
    let base = head(db, name(d)?)?.0;
    let review = semantic::Review::from_request(d, b)?;
    let (mut report, usage) =
        measure_execution(d, list(&suite["cases"])?.len(), review.is_some(), || {
            checks::evaluate(d, suite, review.as_ref())
        })?;
    let elapsed = usage["active_us"].as_i64().unwrap_or_default() / 1000;
    let tx = engine::transaction(db)?;
    let passed = report["passed"] == true;
    let run = passed
        .then(|| record(&tx, id, true, suite, &report, elapsed))
        .transpose()?;
    complete(&tx, attempt, run)?;
    save_usage(&tx, Some(attempt), run, &usage)?;
    tx.execute(
        "INSERT INTO agent_checks(attempt,base,suite_hash,report_hash,case_count,failures,review)
         VALUES(?,?,?,?,?,?,?)",
        params![
            attempt,
            base,
            hash(suite),
            hash(&report),
            list(&report["cases"])?.len(),
            report["failures"].as_i64(),
            report["review"].as_bool()
        ],
    )?;
    let current = latest(&tx, id)? == attempt && head(&tx, name(d)?)?.0 == base;
    if current && passed {
        report["approval"] = hash(&proof(&tx, id)?).into();
    }
    tx.commit()?;
    report["id"] = json!(id);
    report["suite"] = hash(suite).into();
    report["run"] = json!(run);
    report["elapsed_ms"] = elapsed.into();
    report["usage"] = usage;
    report["current"] = current.into();
    Ok(report)
}

fn verify(db: &Connection, id: &str, b: &V) -> Result<V> {
    let mut doc = load(db, id)?;
    let mut pid = id.to_owned();
    let mut previous = Vec::new();
    let mut attempt = begin(db, id)?;
    let budget = b.get("repairs").map_or(Some(0), V::as_u64);
    if budget != Some(0) && doc.get("grounding").is_some() {
        complete(db, attempt, None)?;
        bail!("Изменение проверенного плана требует новой сверки с исходным диалогом");
    }
    if !matches!(budget, Some(0..=2))
        || (budget != Some(0) && (b["send"] != true || !doc["generator"].is_object()))
    {
        complete(db, attempt, None)?;
        bail!("Для исправлений нужен сгенерированный план, согласие на отправку и лимит 0–2");
    }
    loop {
        let mut report = match verify_once(db, &pid, &doc, b, attempt) {
            Ok(r) => r,
            Err(e) => {
                complete(db, attempt, None)?;
                return Err(e);
            }
        };
        if report["passed"] == true
            || report["current"] != true
            || list(&report["cases"])?.iter().any(|c| {
                matches!(
                    c["semantic"]["verdict"].as_str(),
                    Some("unavailable" | "invalid" | "uncertain")
                )
            })
            || previous.len() as u64 >= budget.unwrap()
        {
            report["previous"] = previous.into();
            return Ok(report);
        }
        // Never mutate the reviewed plan or substitute a new suite during correction.
        let candidate = (|| -> Result<(String, i64)> {
            ensure!(
                head(db, name(&doc)?)?.0 == doc["base"],
                "Можно исправлять только актуальный черновик"
            );
            progress::emit("repair", &(previous.len() + 1).to_string());
            let fixed = checks::repair(&doc, &report)?;
            checks::validate(&fixed, &b["suite"])?;
            doc["plan"] = fixed;
            doc["parent"] = json!(pid);
            doc["repair_of"] = json!(attempt);
            let next = hash(&doc);
            let tx = engine::transaction(db)?;
            ensure!(
                latest(&tx, &pid)? == attempt && head(&tx, name(&doc)?)?.0 == doc["base"],
                "Проверка устарела"
            );
            tx.execute(
                "INSERT INTO agent_plans VALUES (?,?,?,?)",
                params![next, name(&doc)?, serde_json::to_vec(&doc)?, now()],
            )?;
            let a = begin(&tx, &next)?;
            tx.commit()?;
            Ok((next, a))
        })();
        match candidate {
            Ok(next) => {
                previous.push(report);
                (pid, attempt) = next;
            }
            Err(e) => {
                report["repair_error"] = e.to_string().into();
                report["previous"] = previous.into();
                return Ok(report);
            }
        }
    }
}

fn activate(db: &Connection, id: &str, b: &V, rollback: bool) -> Result<V> {
    let tx = engine::transaction(db)?;
    let doc = load(&tx, id)?;
    let name = name(&doc)?;
    let (mut rev, active) = head(&tx, name)?;
    let checked = proof(&tx, id)?;
    if b["approval"] != hash(&checked) || (checked["review"] == true && b["review"] != true) {
        return Err(conflict(
            "Подтвердите актуальный результат проверки и ручную оценку текста",
        ));
    }
    if rollback {
        if b["base"] != rev || active == id || checked["base"] != rev {
            return Err(conflict("Активная версия изменилась"));
        }
        let allowed=tx.prepare("SELECT 1 FROM agent_activations a JOIN agent_checks c USING(attempt)
            WHERE a.name=?1 AND revision=?2 AND a.plan_id=?3 AND c.suite_hash=?4
            AND EXISTS(SELECT 1 FROM agent_activations WHERE name=?1 AND plan_id=?5 AND revision<?2)")?
            .exists(params![name,rev,active,text(&checked["suite"])?,id])?;
        if !allowed
            || checks::inputs(&load(&tx, &active)?["plan"])? != checks::inputs(&doc["plan"])?
        {
            return Err(conflict(
                "Для отката нужна ранее активная версия, совместимые входы и контрольный набор текущего выпуска",
            ));
        }
    } else if active != id && (doc["base"] != rev || checked["base"] != rev) {
        return Err(conflict("Черновик устарел"));
    }
    if active != id {
        if !rollback {
            lab::admit(&tx, id, &checked)?;
        }
        check_model(&tx, &doc)?;
        rev += 1;
        tx.execute("INSERT INTO agent_activations(name,revision,plan_id,attempt,created,rollback) VALUES(?,?,?,?,?,?)",
            params![name,rev,id,checked["attempt"].as_i64(),now(),rollback])?;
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
        "publish" | "rollback" => activate(&db, id, b, action == "rollback"),
        "verify" => verify(&db, id, b),
        "invoke" | "trial" => execute(&db, id, b, action == "trial"),
        _ => Err(absent("Команда не найдена")),
    }
}
