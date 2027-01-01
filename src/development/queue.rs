//! Admission and promotion share the immediate transaction with the job checkpoint.
//! A busy worker, a restart or an MCP process cannot overbook the last slot.
use super::*;

fn available(db: &Connection) -> Result<bool> {
    Ok(db.query_row("SELECT slots > (SELECT count(*) FROM dev_jobs WHERE state='running') FROM dev_capacity WHERE id=1",[],|r|r.get(0))?)
}

pub(super) fn admit(db: &Connection, j: &mut Job) -> Result<()> {
    if j.improvement.is_some() || j.state != "running" {
        return Ok(());
    }
    if j.rev > 0
        && db
            .prepare("SELECT 1 FROM dev_jobs WHERE id=? AND state='running'")?
            .exists([&j.id])?
    {
        return Ok(());
    }
    if !available(db)? || db.prepare("SELECT 1 FROM dev_queue")?.exists([])? {
        j.state = "queued".into();
        j.queued_at
            .get_or_insert_with(|| Utc::now().timestamp_millis());
    }
    Ok(())
}

pub(super) fn leave(j: &mut Job) {
    if j.state != "queued"
        && let Some(since) = j.queued_at.take()
    {
        j.wait_ms += (Utc::now().timestamp_millis() - since).max(0);
    }
}

pub(super) fn promote(db: &Connection) -> Result<()> {
    if !db.prepare_cached("SELECT 1 FROM dev_queue")?.exists([])? || !available(db)? {
        return Ok(());
    }
    let tx = engine::transaction(db)?;
    emergency::allowed(&tx)?;
    let mut changed = false;
    while available(&tx)? {
        let Some(id) = tx
            .query_row("SELECT job FROM dev_queue ORDER BY seq LIMIT 1", [], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        else {
            break;
        };
        let mut j = job(&tx, &id)?;
        ensure!(j.state == "queued", "Неверное состояние очереди");
        j.state = "running".into();
        if j.stage == Stage::Plan && j.iteration == 0 {
            j.admitted_rev = j.rev + 1;
        }
        j.log("system", "Получено место в очереди. Начинаю выполнение.");
        j.save(&tx)?;
        changed = true;
    }
    tx.commit()?;
    if changed {
        CHANGES.send_replace(());
    }
    Ok(())
}

pub(super) fn summary(db: &Connection) -> Result<V> {
    let (slots,rev,running):(usize,u64,usize)=db.query_row("SELECT slots,rev,(SELECT count(*) FROM dev_jobs WHERE state='running') FROM dev_capacity WHERE id=1",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    let pending = db
        .prepare("SELECT job FROM dev_queue ORDER BY seq")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"limit":slots,"max":dispatch::WORKERS,"rev":rev,"running":running,"pending":pending}))
}

pub(crate) fn change(f: &Factory, b: &V) -> Result<V> {
    let limit = b["limit"]
        .as_u64()
        .filter(|n| (1..=dispatch::WORKERS as u64).contains(n))
        .context("Выберите от 1 до 4 задач")?;
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    if tx.execute(
        "UPDATE dev_capacity SET slots=?,rev=rev+1 WHERE id=1 AND rev=?",
        params![limit, b["rev"].as_u64()],
    )? != 1
    {
        return Err(conflict("Обновите настройки очереди"));
    }
    let result = summary(&tx)?;
    tx.commit()?;
    CHANGES.send_replace(());
    Ok(result)
}
