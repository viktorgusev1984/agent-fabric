//! Read-only analysis of a job. Reports are derived data, never agent input.
use super::*;

fn analyze(j: &Job, incident: bool, at: i64) -> V {
    let mut reversed = 0;
    let mut missing = 0;
    let mut consultations = BTreeMap::<String, usize>::new();
    let mut declined = BTreeMap::<String, std::collections::BTreeSet<&str>>::new();
    for (i, event) in j.history.iter().enumerate() {
        if event["kind"] == "consultation"
            && let Some(role) = event["recipient"].as_str()
        {
            *consultations.entry(role.to_string()).or_default() += 1;
        }
        if event["kind"] != "rework" {
            continue;
        }
        let f = &event["finding"];
        let (Some(tree), Some(criteria)) = (f["tree"].as_str(), f["criteria"].as_array()) else {
            missing += 1;
            continue;
        };
        if criteria.is_empty() {
            missing += 1;
            continue;
        }
        for c in criteria {
            if let Some(text) = c["text"].as_str() {
                declined.entry(text.to_owned()).or_default().insert(tree);
            }
        }
        // A later approval of the same version by the same reviewer deserves
        // investigation. It is not proof of a false alarm.
        if j.history[i + 1..].iter().any(|next| {
            let r = &next["review"];
            r.is_object()
                && next["role"] == event["role"]
                && r["tree"] == tree
                && r["base"] == f["base"]
                && criteria.iter().all(|c| {
                    let Some(n) = c["number"].as_u64().and_then(|n| n.checked_sub(1)) else {
                        return false;
                    };
                    r["criteria"][n as usize] == c["text"] && r["verdicts"][n as usize] == true
                })
        }) {
            reversed += 1
        }
    }
    consultations.retain(|_, count| *count >= 2);
    let recurring = declined
        .values()
        .filter(|versions| versions.len() > 1)
        .count();
    json!({"revision":j.rev,"at":at,"incident":incident,"missing":missing,
        "reversed":reversed,"questions":consultations,"recurring":recurring,
        "incomplete":j.profile.incomplete})
}

pub(super) fn write(db: &Connection, j: &Job, at: i64) -> Result<()> {
    let incident:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM dev_observations WHERE job=? AND json_extract(CAST(doc AS TEXT),'$.outcome')='incident')",[&j.id],|r|r.get(0))?;
    let bytes = serde_json::to_vec(&analyze(j, incident, at))?;
    // A concurrent update supersedes the older snapshot.
    db.execute("INSERT INTO dev_tune(job,rev,checked,doc) SELECT id,rev,?3,?4 FROM dev_jobs WHERE id=?1 AND rev=?2
                ON CONFLICT(job) DO UPDATE SET rev=excluded.rev,checked=excluded.checked,doc=excluded.doc
                WHERE excluded.rev>dev_tune.rev OR (excluded.rev=dev_tune.rev AND excluded.checked>dev_tune.checked)",
        params![j.id,j.rev,at,bytes])?;
    Ok(())
}

pub(super) fn show(db: &Connection, j: &Job, view: &mut V) -> Result<()> {
    let result: Option<Vec<u8>> = db
        .query_row(
            "SELECT doc FROM dev_tune WHERE job=? AND rev=?",
            params![j.id, j.rev],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(bytes) = result {
        view["tuning"] = serde_json::from_slice(&bytes)?
    }
    Ok(())
}

fn scan(db: &Connection, at: i64) -> Result<()> {
    let ids=db.prepare("SELECT j.id FROM dev_jobs j LEFT JOIN dev_tune t ON j.id=t.job
        WHERE j.state IN ('merged','paused','stopped') AND (t.job IS NULL OR t.rev<>j.rev OR t.checked<=?1)
        ORDER BY t.checked, j.rowid DESC LIMIT 25")?
        .query_map([at-86400],|row|row.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        let j = job(db, &id)?;
        if j.state != "running" {
            write(db, &j, at)?
        }
    }
    Ok(())
}

pub(super) fn start(f: Factory) {
    std::thread::spawn(move || {
        loop {
            if let Err(e) = f.db().and_then(|db| scan(&db, Utc::now().timestamp())) {
                eprintln!("Разбор возвратов — {e}");
            }
            std::thread::sleep(Duration::from_secs(300));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_diagnosis_keeps_versions_and_flags_disagreement_without_touching_job() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        db.execute("INSERT INTO dev_teams(id,doc) VALUES('t',x'7b7d')", [])?;
        let criteria = json!([{"number":1,"text":"limit"}]);
        let job = json!({"id":"j","team":"t","state":"paused","stage":"test","rev":2,
        "tree":"other","base":"","head":"","merged":"","feedback":"","tests":"","iteration":2,
        "retries":0,"after":0,"messages":[],"requirements":[],"files":[],"pr":null,"history":[
        {"kind":"rework"},
        {"role":"critic","kind":"rework","finding":{"tree":"a","base":"b","criteria":criteria}},
        {"role":"tester","review":{"base":"b","tree":"a","criteria":["limit"],"verdicts":[true]}},
        {"role":"critic","review":{"base":"b","tree":"a","criteria":["other"],"verdicts":[true]}},
        {"role":"critic","kind":"rework","finding":{"tree":"c","base":"b","criteria":criteria}},
        {"role":"critic","review":{"base":"b","tree":"c","criteria":["limit"],"verdicts":[true]}},
        {"kind":"consultation","recipient":"developer"},{"kind":"consultation","recipient":"developer"}]});
        let original = serde_json::to_vec(&job)?;
        db.execute(
            "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES('j','t',2,'paused',?)",
            [&original],
        )?;
        let mut j: Job = serde_json::from_value(job)?;
        let mut view = json!({});
        scan(&db, 100000)?;
        scan(&db, 100001)?;
        show(&db, &j, &mut view)?;
        let report = &view["tuning"];
        assert_eq!(report["at"], 100000);
        assert_eq!(report["reversed"], 1);
        assert_eq!(report["missing"], 1);
        assert_eq!(report["recurring"], 1);
        assert_eq!(report["questions"]["developer"], 2);
        scan(&db, 186400)?;
        show(&db, &j, &mut view)?;
        assert_eq!(view["tuning"]["at"], 186400);
        j.rev += 1;
        let mut newer = json!({});
        show(&db, &j, &mut newer)?;
        assert!(newer["tuning"].is_null());
        let saved: Vec<u8> =
            db.query_row("SELECT doc FROM dev_jobs WHERE id='j'", [], |r| r.get(0))?;
        assert_eq!(saved, original);
        Ok(())
    }
}
