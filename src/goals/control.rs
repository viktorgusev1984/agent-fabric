//! Owner actions and non-authorizing suggestions for a single goal.
use super::*;

pub(super) fn stopping(db: &Connection, id: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM goal_stops WHERE run_id=?")?
        .exists([id])?)
}

// Under the write transaction preserve every receipt and outstanding intent.
// A cancelled goal must never retry a delivery, even after a process restart.
pub(super) fn cancel(db: &Connection, d: &mut V) -> Result<()> {
    let id = text(&d["id"])?;
    let (at, actor): (String, String) = db.query_row(
        "SELECT requested,actor FROM goal_stops WHERE run_id=?",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    recovery::clear(db, id)?;
    db.execute("DELETE FROM goal_stops WHERE run_id=?", [id])?;
    d.as_object_mut().unwrap().remove("pending");
    d["owner_choice"] = V::Null;
    d["trace"]
        .as_array_mut()
        .unwrap()
        .push(json!({"action":"cancel","by":actor,"at":at}));
    finish(
        d,
        "cancelled",
        "Остановлено по запросу. Новые действия запрещены",
    );
    if d["effects"].as_object().is_some_and(|o| !o.is_empty()) {
        d["status"] = json!("partial");
        d["reason"] = json!("Остановлено. Проверьте уже начатые доставки по журналу и квитанциям");
    }
    save(db, d)
}

pub fn stop(f: &Factory, id: &str, actor: &str) -> Result<V> {
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let mut d = read(&tx, id)?;
    if d["code"] == "cancelled" {
        return Ok(d);
    }
    if !matches!(
        d["status"].as_str(),
        Some("queued" | "waiting" | "running" | "paused" | "waiting_device")
    ) && d["code"] != "delivery_unconfirmed"
    {
        return Err(conflict("Запуск уже завершён"));
    }
    tx.execute(
        "INSERT OR IGNORE INTO goal_stops VALUES(?,?,?)",
        params![id, now(), actor],
    )?;
    let guard = recovery::lock(f, id)?;
    if guard.is_some() || d["status"] == "waiting" {
        cancel(&tx, &mut d)?;
    } else {
        d["stop_requested"] = json!(true);
    }
    tx.commit()?;
    Ok(d)
}

fn current(db: &Connection, key: &str) -> Result<V> {
    let raw: Option<Vec<u8>> = db
        .query_row(
            "SELECT doc FROM goal_rules WHERE context=? ORDER BY revision DESC LIMIT 1",
            [key],
            |r| r.get(0),
        )
        .optional()?;
    match raw {
        Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
        None => Ok(json!({"revision":0,"choice":null})),
    }
}

// Snapshot bytes, period and expected values change on each invocation.
// A preference can only break the same tie, never grant new permissions.
pub(super) fn pin(db: &Connection, g: &Goal, d: &mut V) -> Result<()> {
    let sources = g
        .sources
        .iter()
        .filter(|s| g.allowed.contains(&s.id))
        .map(|s| (&s.id, json!([s.priority, s.registered, s.note])))
        .collect::<BTreeMap<_, _>>();
    let key = hash(&json!([
        g.agent,
        g.version,
        g.scope,
        g.objective,
        sources,
        g.targets,
        g.client,
        g.safe_choice,
        g.check["fields"],
        g.max_age_seconds
    ]));
    let key = if d["target_bindings"]
        .as_object()
        .is_some_and(|o| !o.is_empty())
    {
        hash(&json!([key, d["target_bindings"]]))
    } else {
        key
    };
    let key = if d["device"].is_object() {
        hash(&json!([key, d["device"]]))
    } else {
        key
    };
    d["policy"] = current(db, &key)?;
    d["policy_key"] = json!(key);
    d["scope"] = json!(g.scope);
    d["targets"] = json!(g.targets);
    d["mode"] = json!(g.mode);
    Ok(())
}

pub(super) fn describe(db: &Connection, d: &mut V) -> Result<()> {
    if stopping(db, text(&d["id"])?)? {
        d["stop_requested"] = json!(true);
    }
    if let Some(key) = d["policy_key"].as_str() {
        let active = current(db, key)?;
        if active["revision"] != 0 {
            d["current_policy"] = active;
        }
    }
    Ok(())
}

pub(super) fn alternatives(options: &V) -> Result<V> {
    let mut ids = list(options)?
        .iter()
        .map(|o| text(&o["id"]))
        .collect::<Result<Vec<_>>>()?;
    ids.sort_unstable();
    Ok(json!(ids))
}

// A public question ID distinguishes repeated owner prompts. It is not the
// single-use authorization token and it is never accepted as one.
pub fn suggest(f: &Factory, id: &str, b: &V, actor: &str) -> Result<V> {
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let mut d = read(&tx, id)?;
    let q = &d["question"];
    let choice = text(&b["choice"])?;
    let kind = text(&b["kind"])?;
    if !matches!(kind, "once" | "always")
        || stopping(&tx, id)?
        || !q["id"].is_string()
        || q["id"] != b["question"]
        || !list(&q["options"])?.iter().any(|o| o["id"] == choice)
        || !(d["status"] == "waiting"
            || (kind == "always"
                && (d["status"] == "succeeded" || d["code"] == "no_allowed_action")))
    {
        return Err(conflict(
            "Нужен актуальный вопрос и один из предложенных вариантов",
        ));
    }
    let proposal = json!({"id":uuid::Uuid::new_v4().to_string(),"kind":kind,"question":q["id"],"choice":choice,
        "options":alternatives(&q["options"])?,"before":d["policy"]["choice"],"base":d["policy"]["revision"],
        "by":actor,"created":now(),"status":"proposed"});
    if d["suggestions"].is_null() {
        d["suggestions"] = json!([]);
    }
    let items = d["suggestions"].as_array_mut().unwrap();
    if let Some(old) = items
        .iter()
        .find(|p| p["question"] == b["question"] && p["kind"] == kind && p["choice"] == choice)
    {
        return Ok(old.clone());
    }
    items.push(proposal.clone());
    save(&tx, &d)?;
    tx.commit()?;
    Ok(proposal)
}

pub fn review(f: &Factory, id: &str, b: &V) -> Result<V> {
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let mut d = read(&tx, id)?;
    if matches!(
        d["status"].as_str(),
        Some("running" | "queued" | "paused" | "partial")
    ) {
        return Err(conflict("Дождитесь завершения запуска"));
    }
    let key = text(&d["policy_key"])?;
    let prev = current(&tx, key)?;
    let action = text(&b["action"])?;
    let index = list(&d["suggestions"])?
        .iter()
        .position(|p| p["id"] == b["proposal"] && p["kind"] == "always")
        .ok_or_else(|| conflict("Нет такого предложения правила"))?;
    let p = &d["suggestions"][index];
    let mut next = json!({"revision":prev["revision"].as_i64().unwrap()+1,"at":now(),"run":id,"proposal":p["id"],"action":action});
    let status = match action {
        "reject" if p["status"] == "proposed" => "rejected",
        "approve" if p["status"] == "proposed" && p["base"] == prev["revision"] => {
            let active = if d["agent"] == "weekly-report" {
                json!(engine::active(&tx)?)
            } else {
                json!(catalog::head(&tx, text(&d["agent"])?)?.1)
            };
            let proof = read(&tx, b["proof"].as_str().unwrap_or(id))?;
            if active != d["version"]
                || proof["policy_key"] != d["policy_key"]
                || proof["status"] != "succeeded"
                || proof["code"] != "verified"
                || proof["selected"] != p["choice"]
                || proof["policy"]["revision"] != p["base"]
                || proof["question"]["id"].is_null()
                || alternatives(&proof["question"]["options"])? != p["options"]
                || proof["verified_question"] != proof["question"]["id"]
            {
                return Err(conflict(
                    "Нужен проверенный запуск той же версии с этим выбором и набором вариантов",
                ));
            }
            next["choice"] = p["choice"].clone();
            next["options"] = p["options"].clone();
            next["proof"] = proof["id"].clone();
            "approved"
        }
        "rollback"
            if p["status"] == "approved"
                && prev["proposal"] == p["id"]
                && prev["action"] == "approve" =>
        {
            next["choice"] = d["policy"]["choice"].clone();
            next["options"] = d["policy"]["options"].clone();
            "rolled_back"
        }
        _ => {
            return Err(conflict(
                "Предложение уже рассмотрено или правило изменилось",
            ));
        }
    };
    if status != "rejected" {
        tx.execute(
            "INSERT INTO goal_rules VALUES(?,?,?)",
            params![key, next["revision"].as_i64(), serde_json::to_vec(&next)?],
        )?;
        d["suggestions"][index]["revision"] = next["revision"].clone();
        if status == "approved" {
            d["suggestions"][index]["proof"] = next["proof"].clone();
        }
    }
    d["suggestions"][index]["status"] = json!(status);
    d["suggestions"][index]["reviewed"] = json!(now());
    save(&tx, &d)?;
    describe(&tx, &mut d)?;
    tx.commit()?;
    Ok(d)
}
