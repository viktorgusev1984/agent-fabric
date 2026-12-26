//! An explicit, content-pinned transfer. No credentials, source conversations,
//! runtime bindings, examples, approvals, deployments or memory are portable.
use super::*;

pub fn identity(db: &Connection) -> Result<String> {
    db.execute(
        "INSERT OR IGNORE INTO factory_identity VALUES(1,?)",
        [uuid::Uuid::new_v4().to_string()],
    )?;
    Ok(db.query_row("SELECT factory FROM factory_identity", [], |r| r.get(0))?)
}
pub fn peers(db: &Connection) -> Result<V> {
    let mut stmt=db.prepare("SELECT direction,peer,plan_id,package_hash,created FROM package_transfers ORDER BY rowid DESC")?;
    let transfers=stmt.query_map([],|r|Ok(json!({"direction":r.get::<_,String>(0)?,"factory":r.get::<_,String>(1)?,
        "plan":r.get::<_,String>(2)?,"package":r.get::<_,String>(3)?,"created":r.get::<_,String>(4)?})))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!(transfers))
}
pub fn share(f: &Factory, id: &str, to: &str) -> Result<V> {
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let from = identity(&tx)?;
    ensure!(
        uuid::Uuid::parse_str(to).is_ok() && from != to,
        "Укажите другую фабрику"
    );
    let d = catalog::load(&tx, id)?;
    ensure!(
        catalog::head(&tx, text(&d["name"])?)?.1 == id,
        "Доступна только опубликованная версия"
    );
    let plan = fields(
        &d["plan"],
        &["name", "purpose", "inputs", "steps", "output"],
    );
    provider::check(&plan)?;
    let payload = json!({"schema":1,"from":from,"to":to,"version":id,"name":d["name"],"turns":d["source"]["turns"],"plan":plan});
    let pin = hash(&payload);
    tx.execute(
        "INSERT OR IGNORE INTO package_transfers VALUES('out',?,?,?,?)",
        params![to, id, pin, now()],
    )?;
    tx.commit()?;
    Ok(json!({"package":payload,"sha256":pin}))
}
pub fn receive(f: &Factory, body: V, pin: &str, example: V, client: Option<&str>) -> Result<V> {
    let p = &body["package"];
    ensure!(
        exact(&body, &["package", "sha256"])
            && hash(p) == pin
            && body["sha256"] == pin
            && exact(
                p,
                &["schema", "from", "to", "version", "name", "turns", "plan"]
            )
            && p["schema"] == 1,
        "Пакет не совпадает с разрешённым"
    );
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let local = identity(&tx)?;
    let from = text(&p["from"])?;
    let name = text(&p["name"])?;
    ensure!(
        p["to"] == local
            && from != local
            && uuid::Uuid::parse_str(from).is_ok()
            && name != "weekly-report"
            && re!("^[a-z][a-z0-9-]{0,47}$").is_match(name)
            && list(&p["turns"])?.iter().all(V::is_u64)
            && re!("^[a-f0-9]{64}$").is_match(text(&p["version"])?)
            && exact(
                &p["plan"],
                &["name", "purpose", "inputs", "steps", "output"]
            ),
        "Неверное назначение пакета"
    );
    let mut plan = p["plan"].clone();
    plan["example"] = example;
    provider::check(&plan)?;
    let calls = plan::validate(&plan, &p["turns"])?;
    let runtime = if calls {
        harness::select(Some(client.context("Укажите локальный профиль модели")?))?
    } else {
        ensure!(client.is_none(), "План не использует модель");
        V::Null
    };
    let doc = json!({"schema":1,"name":name,"base":catalog::head(&tx,name)?.0,
      "source":{"format":"package","turns":p["turns"],"skipped":[],"include_replies":false,"fingerprint":pin},
      "generator":"package","runtime":runtime,"plan":plan});
    let id = hash(&doc);
    tx.execute(
        "INSERT OR IGNORE INTO agent_plans VALUES (?,?,?,?)",
        params![id, name, serde_json::to_vec(&doc)?, now()],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO package_transfers VALUES('in',?,?,?,?)",
        params![from, id, pin, now()],
    )?;
    tx.commit()?;
    Ok(json!({"id":id,"name":name,"source":from,"version":p["version"],"package":pin}))
}
