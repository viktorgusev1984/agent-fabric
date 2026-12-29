//! Owner-supplied evidence after merge. No deploy credentials or commands.
use super::*;

pub(super) fn latest(db: &Connection, id: &str) -> Result<Option<V>> {
    let row: Option<Vec<u8>> = db
        .query_row(
            "SELECT doc FROM dev_observations WHERE job=? ORDER BY rowid DESC LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    row.map(|bytes| {
        let v: V = serde_json::from_slice(&bytes)?;
        Ok(json!({"environment":v["environment"],"outcome":v["outcome"]}))
    })
    .transpose()
}

pub(super) fn show(db: &Connection, j: &Job, view: &mut V) -> Result<()> {
    if j.improvement.is_some() {
        return Ok(());
    }
    let source: Option<String> = db
        .query_row(
            "SELECT job FROM dev_observations WHERE followup=? LIMIT 1",
            [&j.id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = source {
        view["reported_from"] = json!(id);
    }
    if j.state == "merged" {
        let mut stmt = db
            .prepare("SELECT doc FROM dev_observations WHERE job=? ORDER BY rowid DESC LIMIT 50")?;
        let mut rows = stmt.query([&j.id])?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            events.push(serde_json::from_slice::<V>(&row.get::<_, Vec<u8>>(0)?)?);
        }
        if let Some(last) = events.first() {
            view["observation"] =
                json!({"environment":last["environment"],"outcome":last["outcome"]});
            view["observations"] = json!(events);
        }
    }
    Ok(())
}

fn field<'a>(b: &'a V, name: &str, max: usize) -> Result<&'a str> {
    let value = text(&b[name])?;
    ensure!(
        !value.is_empty()
            && value.len() <= max
            && value.trim() == value
            && !value.chars().any(char::is_control),
        "Проверьте поле {name}"
    );
    Ok(value)
}

fn issue(
    f: &Factory,
    db: &Connection,
    j: &Job,
    environment: &str,
    note: &str,
) -> Result<Option<String>> {
    // A follow-up cannot produce its own chain of automatic follow-ups.
    if db
        .prepare("SELECT 1 FROM dev_observations WHERE followup=?")?
        .exists([&j.id])?
    {
        return Ok(None);
    }
    let t = team(db, &j.team)?;
    // A changed project binding must not send an incident to another team.
    let Ok(policy) = projects::resolve(&t, j) else {
        return Ok(None);
    };
    if projects::registry()?.is_none() && projects::owner(db, &policy)?.as_ref() != Some(&t.id) {
        return Ok(None);
    }
    let request = format!(
        "Разобрать инцидент в {environment} после PR #{} ({}). Сообщение владельца — {note}",
        j.pr.unwrap_or_default(),
        j.merged
    );
    let mut child = Job::pinned(f, &t, &policy, j.project.clone(), request.clone())?;
    learning::pin(f, db, &mut child)?;
    project_memory::pin(f, db, &mut child)?;
    child.state = "paused".into();
    child.log("owner", &request);
    child.log("lead", "Нужен разбор владельца. Подтвердите постановку перед запуском. Действия в среде не разрешены.");
    child.save(db)?;
    Ok(Some(child.id))
}

pub(super) fn record(f: &Factory, b: &V) -> Result<V> {
    outbound::check(b)?;
    let id = text(&b["job"])?;
    let event = field(b, "event", 120)?;
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let mut payload = b.clone();
    payload.as_object_mut().unwrap().remove("rev");
    let digest = hash(&payload);
    let prior: Option<(String, Vec<u8>)> = tx
        .query_row(
            "SELECT digest,doc FROM dev_observations WHERE event=?",
            [event],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    // Check duplicates before the revision. A lost response leaves the caller
    // with an old revision even though both records have already committed.
    if let Some((saved, bytes)) = prior {
        if saved != digest {
            return Err(conflict("Ключ события уже занят другим сообщением"));
        }
        return Ok(serde_json::from_slice(&bytes)?);
    }
    let mut j = job(&tx, id)?;
    if b["rev"] != j.rev {
        return Err(conflict("Обновите состояние задачи"));
    }
    ensure!(
        j.state == "merged" && j.improvement.is_none() && j.pr.is_some() && !j.merged.is_empty(),
        "Нужна квитанция о слиянии задачи"
    );
    let environment = field(b, "environment", 80)?;
    let version = field(b, "version", 100)?;
    let result = field(b, "result", 24)?;
    field(b, "receipt", 256)?;
    let confirmed = matches!(result, "healthy" | "incident");
    ensure!(
        confirmed || matches!(result, "deployed" | "feedback"),
        "Неизвестный вид наблюдения"
    );
    if confirmed {
        let from = DateTime::parse_from_rfc3339(field(b, "from", 60)?)?;
        let until = DateTime::parse_from_rfc3339(field(b, "until", 60)?)?;
        ensure!(
            from < until && until <= Utc::now(),
            "Нужно завершённое окно наблюдения"
        );
    } else {
        ensure!(
            b.get("from").is_none() && b.get("until").is_none(),
            "Окно нужно только для наблюдения"
        );
    }
    let note = if b.get("note").is_some() || matches!(result, "incident" | "feedback") {
        field(b, "note", 1200)?
    } else {
        ""
    };
    let mut outcome = if version != j.merged || result == "feedback" {
        "review"
    } else {
        result
    };
    let mut followup = None;
    if outcome == "incident" {
        followup = issue(f, &tx, &j, environment, note)?;
        if followup.is_none() {
            outcome = "review";
        }
    }
    payload["id"] = json!(id);
    payload["outcome"] = json!(outcome);
    payload["followup"] = json!(followup);
    payload["recorded"] = json!(Utc::now().to_rfc3339());
    payload["merged"] = json!(j.merged);
    payload["pr"] = json!(j.pr);
    tx.execute(
        "INSERT INTO dev_observations(event,job,digest,followup,doc) VALUES(?,?,?,?,?)",
        params![event, id, digest, followup, serde_json::to_vec(&payload)?],
    )?;
    // Invalidate Studio's revision cache without manufacturing another turn,
    // a merge or a new entry in project memory.
    j.persist(&tx)?;
    if outcome == "incident" {
        tuning::write(&tx, &j, Utc::now().timestamp())?;
    }
    tx.commit()?;
    CHANGES.send_replace(());
    Ok(payload)
}
