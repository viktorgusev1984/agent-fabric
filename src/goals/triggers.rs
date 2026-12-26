//! Durable owner-defined subscriptions. No artifact decides where or how to run.
use super::*;
mod schedule;
#[cfg(test)]
mod tests;

pub(super) fn poll(f: &Factory, db: &Connection) -> Result<()> {
    schedule::poll(f, db, Utc::now())
}

fn active(db: &Connection, g: &Goal) -> Result<bool> {
    Ok(if g.agent == "weekly-report" {
        g.version == engine::active(db)?
    } else {
        let id = catalog::head(db, &g.agent)?.1;
        !id.is_empty() && g.version == id
    })
}

fn load(db: &Connection, id: &str) -> Result<V> {
    let bytes: Vec<u8> = db
        .query_row("SELECT doc FROM goal_triggers WHERE id=?", [id], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or_else(|| absent("Триггер не найден"))?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn summary(doc: &V) -> V {
    let mut info = fields(
        doc,
        &[
            "id",
            "created",
            "paused",
            "schedule",
            "artifact",
            "next_at",
            "next_date",
            "allow_choice",
            "allow_steps",
        ],
    );
    for key in ["agent", "version", "mode", "client", "targets"] {
        info[key] = doc["goal"][key].clone();
    }
    info
}

pub fn show(f: &Factory, id: Option<&str>) -> Result<V> {
    let db = f.db()?;
    let tx = db.unchecked_transaction()?;
    if let Some(id) = id {
        let mut info = summary(&load(&tx, id)?);
        let mut events = vec![];
        let mut stmt = tx.prepare(
            "SELECT doc FROM trigger_events WHERE trigger_id=? ORDER BY rowid DESC LIMIT 100",
        )?;
        for bytes in stmt.query_map([id], |r| r.get::<_, Vec<u8>>(0))? {
            let mut item: V = serde_json::from_slice(&bytes?)?;
            if let Some(run) = item["run"].as_str() {
                let state: String =
                    tx.query_row("SELECT status FROM goal_runs WHERE id=?", [run], |r| {
                        r.get(0)
                    })?;
                item["status"] = json!(state);
            }
            events.push(item);
        }
        info["events"] = json!(events);
        return Ok(info);
    }
    let mut stmt = tx.prepare("SELECT doc FROM goal_triggers ORDER BY rowid DESC")?;
    let mut docs = vec![];
    for bytes in stmt.query_map([], |r| r.get::<_, Vec<u8>>(0))? {
        docs.push(summary(&serde_json::from_slice(&bytes?)?));
    }
    Ok(json!(docs))
}

fn name_ok(id: &str) -> bool {
    re!("^[a-z][a-z0-9-]{0,47}$").is_match(id)
}

pub fn create(f: &Factory, spec: &V, allow_choice: bool, allow_steps: Option<&str>) -> Result<V> {
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let id = text(&spec["id"])?;
    ensure!(
        name_ok(id)
            && (exact(spec, &["id", "goal", "schedule"])
                || exact(spec, &["id", "goal", "artifact"])),
        "Укажите имя, цель и ровно один тип триггера"
    );
    let g = recovery::request(&spec["goal"])?;
    ensure!(
        g.handoff.is_none(),
        "Передачу устройства запускает владелец вручную"
    );
    if !active(&tx, &g)? {
        return Err(conflict("Укажите действующую версию агента"));
    }
    let mut doc = spec.clone();
    doc["target_bindings"] = targets::pins(f, &g)?;
    let runtime = if g.agent != "weekly-report" {
        let p = catalog::load(&tx, text(&g.version)?)?;
        plan::validate(&p["plan"], &p["source"]["turns"])?.then(|| p["runtime"].clone())
    } else {
        None
    };
    if let Some(model) = runtime {
        let client = model["client"].as_str().unwrap_or("http");
        ensure!(
            allow_steps == Some(client)
                && !model.is_null()
                && g.budget.model_calls > 0
                && harness::select(Some(client))? == model,
            "Для шагов модели нужны разрешение на профиль опубликованного плана и бюджет"
        );
        doc["allow_steps"] = json!(client);
        doc["runtime_hash"] = json!(hash(&model));
    } else {
        ensure!(allow_steps.is_none(), "В плане нет шагов модели");
    }
    doc["created"] = json!(now());
    doc["paused"] = json!(false);
    doc["allow_choice"] = json!(allow_choice);
    if allow_choice {
        let client = g
            .client
            .as_deref()
            .context("Укажите профиль выбора источника")?;
        ensure!(
            client != "http" && g.budget.model_calls > 0,
            "Для фонового выбора нужен профиль CLI и бюджет"
        );
        doc["profile_hash"] = json!(hash(&harness::select(Some(client))?));
    }
    if spec.get("artifact").is_some() {
        let a = &spec["artifact"];
        let name = text(&a["name"])?;
        ensure!(
            exact(a, &["name", "source"])
                && name_ok(name.strip_prefix("goal:").unwrap_or(name))
                && g.sources.iter().any(|s| a["source"] == s.id
                    && s.snapshot.is_none()
                    && !s.registered
                    && g.allowed.contains(&s.id)),
            "Укажите поток и разрешённый свободный вход для его снимков"
        );
    } else {
        schedule::init(&mut doc, Utc::now())?;
    }
    let next = doc
        .get("next_at")
        .map(pipeline::instant)
        .transpose()?
        .map(|dt| dt.timestamp());
    if tx.execute(
        "INSERT OR IGNORE INTO goal_triggers(id,stream,next_at,doc) VALUES(?,?,?,?)",
        params![
            id,
            doc["artifact"]["name"].as_str(),
            next,
            serde_json::to_vec(&doc)?
        ],
    )? == 0
    {
        return Err(conflict("Имя триггера уже занято"));
    }
    tx.commit()?;
    Ok(summary(&doc))
}

pub fn pause(f: &Factory, id: &str, paused: bool) -> Result<V> {
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let mut doc = load(&tx, id)?;
    // A resume after downtime must never replay slots from the disabled interval.
    if doc["paused"] != paused {
        doc["paused"] = json!(true);
        if doc["schedule"].is_object() {
            schedule::advance(f, &tx, &mut doc, Utc::now())?;
        }
        doc["paused"] = json!(paused);
        tx.execute(
            "UPDATE goal_triggers SET doc=? WHERE id=?",
            params![serde_json::to_vec(&doc)?, id],
        )?;
    }
    tx.commit()?;
    Ok(summary(&doc))
}

pub fn answer(f: &Factory, id: &str, b: &V) -> Result<V> {
    let d = history(f, Some(id))?;
    if d["status"] != "waiting" || !d["trigger"].is_object() || d["pending"]["token"] != b["token"]
    {
        return Err(conflict("Нет действующего вопроса триггера"));
    }
    let goal = recovery::pending_request(&f.db()?, id)?;
    start(
        f,
        &json!({"resume":id,"goal":goal,"token":b["token"],"choice":b["choice"],"send":d["send_requested"]}),
        None,
    )
}

// Both time and data events use the same admission path as a manual goal.
// Skips consume their event identity even if the trigger is later resumed.
fn dispatch(
    f: &Factory,
    db: &Connection,
    doc: &V,
    goal: V,
    mut event: V,
    reason: Option<&str>,
) -> Result<V> {
    let id = text(&doc["id"])?;
    event["trigger"] = json!(id);
    event["at"] = json!(now());
    event["period"] = goal["period"].clone();
    let g = recovery::request(&goal);
    let mut skip = if doc["paused"] == true {
        Some("paused")
    } else {
        reason
    };
    if skip.is_none() {
        if let Ok(g) = g {
            if !active(db, &g)? {
                skip = Some("version_changed");
            } else if !targets::matches(f, &g, &doc["target_bindings"]) {
                skip = Some("target_changed");
            } else if (doc["allow_choice"] == true
                && !harness::select(g.client.as_deref())
                    .is_ok_and(|p| doc["profile_hash"] == hash(&p)))
                || doc["allow_steps"].as_str().is_some_and(|id| {
                    !harness::select(Some(id)).is_ok_and(|p| doc["runtime_hash"] == hash(&p))
                })
            {
                skip = Some("client_changed");
            } else {
                let mut origin = event.clone();
                origin["target_bindings"] = doc["target_bindings"].clone();
                origin["profile_hash"] = doc["profile_hash"].clone();
                origin["runtime_hash"] = doc["runtime_hash"].clone();
                let send = doc["allow_choice"] == true || doc["allow_steps"].is_string();
                let b = json!({"goal":goal,"send":send,"queue":true});
                let (d, _) = recovery::admit(f, db, &g, &b, None, Some(&origin))?;
                event["run"] = d["id"].clone();
            }
        } else {
            skip = Some("invalid_goal");
        }
    }
    if let Some(code) = skip {
        event["skip"] = json!(code);
    }
    db.execute(
        "INSERT INTO trigger_events VALUES(?,?,?)",
        params![id, text(&event["event"])?, serde_json::to_vec(&event)?],
    )?;
    Ok(event)
}

pub fn publish(f: &Factory, b: &V) -> Result<V> {
    ensure!(
        exact(b, &["name", "version", "snapshot"])
            && name_ok(text(&b["name"])?)
            && valid(text(&b["version"])?, 128),
        "Укажите имя артефакта, версию и снимок"
    );
    let s: Snapshot = serde_json::from_value(b["snapshot"].clone()).context("Неверный снимок")?;
    ensure!(
        valid(&s.period, 64)
            && valid(&s.scope, 128)
            && s.complete
            && pipeline::instant(&s.captured_at)? <= Utc::now(),
        "Нужен полный снимок с областью, периодом и временем"
    );
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let receipt = notify(f, &tx, b, &[])?;
    tx.commit()?;
    Ok(receipt)
}

// A completed delivery produces one logical version, independent of the number of copies.
pub(super) fn published(f: &Factory, db: &Connection, g: &Goal, d: &V, result: &V) -> Result<()> {
    let name = format!("goal:{}", g.agent);
    if !db
        .prepare("SELECT 1 FROM goal_triggers WHERE stream=?")?
        .exists([&name])?
    {
        return Ok(());
    }
    let mut chain = d["trigger"]["chain"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    chain.push(json!(g.agent));
    notify(
        f,
        db,
        &json!({"name":name,"version":d["id"],"snapshot":{
        "period":g.period,"scope":g.scope,"captured_at":d["finished"],"complete":true,"data":result}}),
        &chain,
    )?;
    Ok(())
}

fn notify(f: &Factory, db: &Connection, b: &V, chain: &[V]) -> Result<V> {
    let name = text(&b["name"])?;
    let version = text(&b["version"])?;
    let fingerprint = hash(b);
    if let Some((old, raw)) = db
        .query_row(
            "SELECT fingerprint,receipt FROM artifact_versions WHERE stream=? AND version=?",
            params![name, version],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )
        .optional()?
    {
        if old != fingerprint {
            return Err(conflict(
                "Версия артефакта уже зарегистрирована с другими данными",
            ));
        }
        return Ok(serde_json::from_slice(&raw)?);
    }
    let mut events = vec![];
    let mut stmt = db.prepare("SELECT doc FROM goal_triggers WHERE stream=? ORDER BY id")?;
    for bytes in stmt.query_map([name], |r| r.get::<_, Vec<u8>>(0))? {
        let doc: V = serde_json::from_slice(&bytes?)?;
        let mut goal = doc["goal"].clone();
        let snapshot = &b["snapshot"];
        let reason = if chain.contains(&goal["agent"]) {
            Some("cycle")
        } else if snapshot["scope"] != goal["scope"] {
            Some("scope")
        } else {
            None
        };
        goal["period"] = snapshot["period"].clone();
        let source = goal["sources"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|s| s["id"] == doc["artifact"]["source"])
            .context("Нет входа подписки")?;
        source["snapshot"] = snapshot.clone();
        let event = json!({"event":format!("artifact:{version}"),"kind":"artifact","name":name,
            "version":version,"fingerprint":fingerprint,"chain":chain});
        events.push(dispatch(f, db, &doc, goal, event, reason)?);
    }
    let receipt = json!({"name":name,"version":version,"events":events});
    db.execute(
        "INSERT INTO artifact_versions VALUES(?,?,?,?)",
        params![name, version, fingerprint, serde_json::to_vec(&receipt)?],
    )?;
    Ok(receipt)
}
