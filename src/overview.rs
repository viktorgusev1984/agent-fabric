//! Read models for the owner. Never copy payloads, approval tokens or credentials.
use super::*;

pub fn usage() -> Option<(i64, i64)> {
    let mut raw = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the complete structure on success.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, raw.as_mut_ptr()) } != 0 {
        return None;
    }
    let r = unsafe { raw.assume_init() };
    let micros = |t: libc::timeval| t.tv_sec * 1_000_000 + i64::from(t.tv_usec);
    Some((micros(r.ru_utime) + micros(r.ru_stime), r.ru_maxrss))
}

pub fn measure(d: &mut V, start: std::time::Instant, before: Option<(i64, i64)>) {
    let elapsed = start.elapsed().as_micros() as u64;
    let stats = &mut d["usage"];
    stats["active_us"] = json!(stats["active_us"].as_u64().unwrap_or_default() + elapsed);
    if let (Some((first, _)), Some((last, peak))) = (before, usage()) {
        stats["process_cpu_us"] =
            json!(stats["process_cpu_us"].as_i64().unwrap_or_default() + (last - first).max(0));
        let bytes = if cfg!(target_os = "macos") {
            peak
        } else {
            peak * 1024
        };
        stats["process_peak_bytes"] = json!(
            stats["process_peak_bytes"]
                .as_i64()
                .unwrap_or_default()
                .max(bytes)
        );
    }
    for k in ["tokens", "cost_micros", "gpu_us"] {
        stats[k] = V::Null;
    }
    stats["scope"] = json!("executor_process");
}

fn version(db: &Connection, name: &str, id: V) -> Result<V> {
    let weekly = name == "weekly-report";
    let mut v = json!({"agent":name,"version":id});
    if weekly {
        let n = id.as_i64().context("Нет выпуска")?;
        let m = engine::release(db, n)?;
        v["active"] = json!(engine::active(db)? == n);
        v["description"] = m["description"].clone();
        v["schema"] = m["contract"].clone();
        v["tests"] = m["checks"].clone();
        v["components"] = m["runtime"]["components"].clone();
        v["limitations"] = json!(["ISO week UTC", "calendar hours", "XLSX"]);
        v["steps"] = json!([
            {"id":"normalize","op":"mr_rows/v1","sources":["gitlab","s3"]},
            {"id":"evaluate","op":"metrics","sources":["normalize"]},
            {"id":"workbook","op":"xlsx","sources":["normalize","evaluate"]}
        ]);
    } else {
        let key = text(&id)?;
        let p = catalog::load(db, key)?;
        v["active"] = json!(catalog::head(db, name)?.1 == key);
        v["description"] = p["plan"]["purpose"].clone();
        v["schema"] = p["plan"]["inputs"].clone();
        v["output"] = p["plan"]["output"].clone();
        v["limitations"] =
            json!({"model_required":!p["runtime"].is_null(),"max_steps":16,"max_model_calls":4});
        v["steps"] = json!(
            list(&p["plan"]["steps"])?
                .iter()
                .map(|s| fields(s, &["id", "op", "sources", "field", "compare", "returns"]))
                .collect::<Vec<_>>()
        );
        let mut stmt=db.prepare("SELECT t.status,c.suite_hash,c.case_count,c.failures,r.elapsed_ms,c.report_hash
          FROM agent_trials t JOIN agent_checks c ON c.attempt=t.id LEFT JOIN agent_runs r ON r.id=t.run_id
          WHERE t.plan_id=? ORDER BY t.id DESC")?;
        v["tests"]=json!(stmt.query_map([key],|r|Ok(json!({"status":r.get::<_,String>(0)?,"suite":r.get::<_,String>(1)?,
            "cases":r.get::<_,i64>(2)?,"failures":r.get::<_,i64>(3)?,"elapsed_ms":r.get::<_,Option<i64>>(4)?,"report":r.get::<_,String>(5)?})))?.collect::<rusqlite::Result<Vec<_>>>()?);
    }
    Ok(v)
}

pub fn map(f: &Factory, filter: Option<&str>) -> Result<V> {
    let db = f.db()?;
    let tx = db.unchecked_transaction()?;
    let mut versions = vec![];
    for n in tx
        .prepare("SELECT version FROM releases ORDER BY version DESC")?
        .query_map([], |r| r.get::<_, i64>(0))?
    {
        versions.push(version(&tx, "weekly-report", json!(n?))?);
    }
    let mut consumers = BTreeMap::<String, Vec<V>>::new();
    for row in tx
        .prepare("SELECT name,id FROM agent_plans ORDER BY rowid DESC")?
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
    {
        let (name, id) = row?;
        versions.push(version(&tx, &name, json!(id))?);
    }
    for v in &versions {
        for step in list(&v["steps"])? {
            let ids = consumers.entry(text(&step["op"])?.to_owned()).or_default();
            if !ids.contains(&v["version"]) {
                ids.push(v["version"].clone());
            }
        }
    }
    let mut runs = vec![];
    let mut stmt=tx.prepare("SELECT doc FROM goal_runs WHERE ?1 IS NULL OR id=?1 OR json_extract(CAST(doc AS TEXT),'$.output_hash')=?1 ORDER BY rowid DESC LIMIT 100")?;
    for bytes in stmt.query_map([filter], |r| r.get::<_, Vec<u8>>(0))? {
        let d: V = serde_json::from_slice(&bytes?)?;
        let mut item = fields(
            &d,
            &[
                "id",
                "agent",
                "version",
                "scope",
                "status",
                "code",
                "started",
                "deadline",
                "finished",
                "usage",
                "spent",
                "selected",
                "input_hash",
                "output_hash",
                "report",
                "receipts",
                "checkpoint",
                "targets",
                "trigger",
                "device",
                "bindings",
                "target_bindings",
            ],
        );
        item["path"] = json!(
            list(&d["trace"])?
                .iter()
                .map(|e| fields(
                    e,
                    &[
                        "step",
                        "action",
                        "node",
                        "choice",
                        "by",
                        "target",
                        "at",
                        "reason_code"
                    ]
                ))
                .collect::<Vec<_>>()
        );
        runs.push(item);
    }
    Ok(
        json!({"transfers":exchange::peers(&tx)?,"versions":versions,"consumers":consumers,"runs":runs,
        "transitions":[["observe","decide","available"],["observe","waiting","ambiguous"],["waiting","decide","owner"],
        ["decide","read","permitted"],["read","observe","rejected"],["read","compute","valid"],["compute","verify","output"],
        ["verify","deliver","passed"],["deliver","partial","unconfirmed"],["partial","deliver","retry"],
        ["deliver","succeeded","receipts"],["verify","succeeded","no targets"],["*","stopped","denial, error or limit"]]}),
    )
}
