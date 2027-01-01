//! One scheduler per Studio (worker.lock). The MCP client only configures the adapter.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    team: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    prefix: String,
    prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix_check: Option<String>,
}
impl Route {
    fn binding(&self) -> String {
        hash(&json!(["jira", self.team, self.project]))
    }
}
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    routes: Vec<Route>,
    transitions: BTreeMap<String, String>,
    poll_seconds: u64,
    max_open: usize,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            routes: vec![],
            transitions: BTreeMap::new(),
            poll_seconds: 300,
            max_open: 10,
        }
    }
}
impl Settings {
    fn validate(&mut self, db: &Connection) -> Result<()> {
        ensure!(
            (30..=86400).contains(&self.poll_seconds) && (1..=100).contains(&self.max_open),
            "Интервал 30–86400 с, открытых задач 1–100"
        );
        ensure!(
            (1..=20).contains(&self.routes.len()),
            "Нужно от 1 до 20 маршрутов"
        );
        for (event, target) in &self.transitions {
            ensure!(
                matches!(
                    event.as_str(),
                    "queued"
                        | "started"
                        | "resumed"
                        | "development"
                        | "checking"
                        | "testing"
                        | "review"
                        | "rework"
                        | "pr_opened"
                        | "paused"
                        | "merged"
                        | "stopped"
                ) && !target.trim().is_empty()
                    && target.trim() == target
                    && target.len() <= 160
                    && !target.contains(char::is_control),
                "Проверьте событие и статус Jira"
            );
            if event != "merged" {
                ensure!(
                    !self
                        .transitions
                        .get("merged")
                        .is_some_and(|s| s.to_lowercase() == target.to_lowercase()),
                    "Статус слияния доступен только для merged"
                );
            }
        }
        let registry = projects::registry()?;
        for route in &mut self.routes {
            ensure!(
                re!(r"^[A-Z][A-Z0-9_]{0,63}$").is_match(&route.prefix)
                    && !route.prompt.trim().is_empty()
                    && route.prompt.len() <= 4096,
                "Нужны ключ проекта Jira и правило отбора до 4 КиБ"
            );
            let t = team(db, &route.team)?;
            let (id, p) =
                projects::select(&t, registry.as_ref(), route.project.as_deref(), policy)?;
            ensure!(
                registry.is_some() || projects::owner(db, &p)?.as_ref() == Some(&t.id),
                "Выберите основную фабрику проекта"
            );
            route.project = id;
            if let Some(check) = &route.fix_check {
                p.fix_checks
                    .get(check)
                    .context("Неизвестная проверка исправления")?
                    .verify_runner()?;
            }
        }
        Ok(())
    }
}

pub(in crate::development) fn configure(f: &Factory, b: &V) -> Result<V> {
    outbound::check(b)?;
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let enabled = b["enabled"].as_bool().context("Укажите enabled")?;
    let (rev, raw): (u64, String) =
        tx.query_row("SELECT rev,config FROM dev_adapter", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if b["rev"] != rev {
        return Err(conflict("Настройки изменились. Обновите factory_list"));
    }
    let mut config: V = serde_json::from_str(&raw)?;
    for key in ["routes", "transitions", "poll_seconds", "max_open"] {
        if let Some(v) = b.get(key) {
            config[key] = v.clone();
        }
    }
    let mut cfg: Settings =
        serde_json::from_value(config).context("Проверьте поля маршрута Jira")?;
    if enabled || b.as_object().unwrap().len() > 2 {
        cfg.validate(&tx)?;
    }
    if enabled {
        emergency::allowed(&tx)?;
        agent::profile()?;
    }
    tx.execute("UPDATE dev_adapter SET enabled=?,rev=rev+1,config=?,phase=NULL,due=0,error=NULL,failures=0",
        params![enabled,serde_json::to_string(&cfg)?])?;
    if enabled {
        tx.execute("UPDATE dev_events SET retry_at=0,attempts=0,error=NULL WHERE delivered=0 AND job IN (SELECT job FROM dev_routed)",[])?;
    }
    let result = summary(&tx)?;
    tx.commit()?;
    CHANGES.send_replace(());
    Ok(result)
}

fn open(db: &Connection) -> Result<usize> {
    Ok(db.query_row("SELECT count(*) FROM dev_routed JOIN dev_origins USING(job) WHERE state NOT IN ('merged','stopped')",[],|r|r.get(0))?)
}
fn current(db: &Connection, rev: u64) -> Result<()> {
    ensure!(
        db.prepare("SELECT 1 FROM dev_adapter WHERE enabled=1 AND rev=?")?
            .exists([rev])?,
        "Настройки адаптера изменились"
    );
    emergency::check_generation(db, emergency::generation().context("Нет сеанса Студии")?)
}
pub(super) fn admit(db: &Connection, rev: u64) -> Result<()> {
    current(db, rev)?;
    let max: usize = db.query_row(
        "SELECT json_extract(config,'$.max_open') FROM dev_adapter",
        [],
        |r| r.get(0),
    )?;
    ensure!(open(db)? < max, "Достигнут лимит открытых задач Jira");
    Ok(())
}

pub(super) fn summary(db: &Connection) -> Result<V> {
    let mut info=db.query_row("SELECT rev,enabled,config,phase,checked,due,error,failures FROM dev_adapter",[],|r|
        Ok(json!({"id":"jira","kind":"jira","rev":r.get::<_,u64>(0)?,"enabled":r.get::<_,bool>(1)?,
        "config":r.get::<_,String>(2)?,"phase":r.get::<_,Option<String>>(3)?,"checked":r.get::<_,Option<String>>(4)?,
        "due":r.get::<_,i64>(5)?,"error":r.get::<_,Option<String>>(6)?,"failures":r.get::<_,usize>(7)?})))?;
    let settings: Settings = serde_json::from_str(text(&info["config"])?)?;
    info.as_object_mut().unwrap().remove("config");
    info.as_object_mut()
        .unwrap()
        .extend(serde_json::to_value(settings)?.as_object().unwrap().clone());
    info["open"] = json!(open(db)?);
    let (pending, failed): (usize, usize) = db.query_row(
        "SELECT count(DISTINCT job),count(DISTINCT CASE WHEN error IS NOT NULL THEN job END)
        FROM dev_events JOIN dev_routed USING(job) WHERE delivered=0",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    info["pending"] = json!(pending);
    info["failed"] = json!(failed);
    info["recent"]=V::Array(db.prepare("SELECT e.job,o.external,e.kind,e.created,d.status,d.verified,e.delivered,e.error,e.attempts
        FROM dev_events e JOIN dev_routed d USING(job) JOIN dev_origins o USING(job) ORDER BY e.id DESC LIMIT 40")?
        .query_map([],|r|Ok(json!({"job":r.get::<_,String>(0)?,"external":r.get::<_,String>(1)?,"event":r.get::<_,String>(2)?,
        "created":r.get::<_,String>(3)?,"status":r.get::<_,Option<String>>(4)?,"verified":r.get::<_,Option<String>>(5)?,
        "pending":!r.get::<_,bool>(6)?,"error":r.get::<_,Option<String>>(7)?,"attempts":r.get::<_,usize>(8)?})))?
        .collect::<rusqlite::Result<_>>()?);
    Ok(info)
}

fn collect(f: &Factory, db: &Connection, rev: u64, cfg: &Settings, limit: usize) -> Result<()> {
    let rules:Vec<_>=cfg.routes.iter().enumerate().map(|(index,r)| json!({"route":index,"prefix":r.prefix,"prompt":r.prompt,"fixes":r.fix_check.is_some()})).collect();
    let known = db
        .prepare(
            "SELECT external FROM dev_origins WHERE adapter='jira' ORDER BY rowid DESC LIMIT 100",
        )?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let issues = agent::search(&json!({"routes":rules,"limit":limit,"exclude":known}))?;
    ensure!(issues.len() <= limit, "Агент превысил размер выборки");
    let mut batch = vec![];
    for issue in issues {
        let r = cfg.routes.get(issue.route).context("Неизвестный маршрут")?;
        ensure!(
            issue
                .key
                .split_once('-')
                .is_some_and(|(p, _)| p == r.prefix),
            "Задача вне проекта"
        );
        let mut args = json!({"team":r.team,"external":issue.key,"message":issue.message,"category":issue.category});
        if let Some(project) = &r.project {
            args["project"] = json!(project);
        }
        if issue.category == "fix" {
            args["fix_check"] = json!(r.fix_check.as_ref().context("Нет согласованной проверки")?);
        }
        message(&args)?;
        batch.push(args);
    }
    for args in batch {
        if db
            .prepare("SELECT 1 FROM dev_origins WHERE adapter='jira' AND external=?")?
            .exists([text(&args["external"])?])?
        {
            continue;
        }
        jira::enqueue(f, &args, Some(rev))?;
    }
    Ok(())
}

// Snapshot the latest requested destination. Acknowledgment covers only these IDs.
// Newer events, including those received during a slow MCP call, stay pending.
struct Move {
    job: String,
    key: String,
    through: i64,
    target: Option<String>,
}
fn next_move(db: &Connection, cfg: &Settings) -> Result<Option<Move>> {
    let mut rows=db.prepare("SELECT d.job,o.external,d.binding FROM dev_events e JOIN dev_routed d USING(job) JOIN dev_origins o USING(job)
        WHERE e.delivered=0 AND e.attempts<3 AND e.retry_at<=unixepoch()
        AND NOT EXISTS(SELECT 1 FROM dev_events p WHERE p.job=e.job AND p.delivered=0 AND p.id<e.id) ORDER BY e.id")?;
    for row in rows.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (job, key, binding) = row?;
        if !cfg.routes.iter().any(|r| {
            key.split_once('-').is_some_and(|(p, _)| p == r.prefix) && r.binding() == binding
        }) {
            continue;
        }
        let mut through = 0;
        let mut target = None;
        for event in db
            .prepare("SELECT id,kind FROM dev_events WHERE job=? AND delivered=0 ORDER BY id")?
            .query_map([&job], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
        {
            let (id, kind) = event?;
            through = id;
            if let Some(status) = cfg.transitions.get(&kind) {
                target = Some(status.clone());
            }
        }
        return Ok(Some(Move {
            job,
            key,
            through,
            target,
        }));
    }
    Ok(None)
}
fn finish_move(db: &Connection, m: &Move, error: Option<&str>) -> Result<()> {
    if error.is_none() {
        db.execute("UPDATE dev_events SET delivered=1,error=NULL,retry_at=0 WHERE job=? AND id<=? AND delivered=0",params![m.job,m.through])?;
        if let Some(status) = &m.target {
            db.execute(
                "UPDATE dev_routed SET status=?,verified=? WHERE job=?",
                params![status, now(), m.job],
            )?;
        }
    } else {
        db.execute("UPDATE dev_events SET attempts=attempts+1,retry_at=unixepoch()+60,error=? WHERE job=? AND id<=? AND delivered=0",params![error,m.job,m.through])?;
    }
    Ok(())
}
fn tick(f: &Factory) -> Result<()> {
    let db = f.db()?;
    let Some((rev, raw, due, failures)) = db
        .query_row(
            "SELECT rev,config,due<=unixepoch(),failures FROM dev_adapter WHERE enabled=1",
            [],
            |r| {
                Ok((
                    r.get::<_, u64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, usize>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(());
    };
    let Ok(generation) = emergency::allowed(&db) else {
        return Ok(());
    };
    let _scope = emergency::enter(f, generation);
    let cfg: Settings = serde_json::from_str(&raw)?;
    let tx = engine::transaction(&db)?;
    current(&tx, rev)?;
    let m = next_move(&tx, &cfg)?;
    let limit = cfg.max_open.saturating_sub(open(&tx)?).min(10);
    if let Some(m) = &m {
        if m.target.is_none() {
            finish_move(&tx, m, None)?;
            tx.commit()?;
            CHANGES.send_replace(());
            return Ok(());
        }
        tx.execute(
            "UPDATE dev_adapter SET phase=?",
            [format!("Сверка {}", m.key)],
        )?;
    } else if due && failures < 3 && limit > 0 {
        tx.execute(
            "UPDATE dev_adapter SET phase='Поиск задач',due=unixepoch()+?",
            [cfg.poll_seconds],
        )?;
    } else {
        return Ok(());
    }
    tx.commit()?;
    CHANGES.send_replace(());
    let result = emergency::with_adapter(rev, || {
        current(&db, rev)?;
        if let Some(m) = &m {
            agent::reconcile(&m.key, m.target.as_deref().unwrap())
        } else {
            collect(f, &db, rev, &cfg, limit)
        }
    });
    let tx = engine::transaction(&db)?;
    current(&tx, rev)?;
    if let Some(m) = &m {
        finish_move(&tx, m, result.err().map(|e| e.to_string()).as_deref())?;
    } else {
        let error = result.err().map(|e| e.to_string());
        tx.execute(
            "UPDATE dev_adapter SET checked=?,due=unixepoch()+?,error=?,failures=?",
            params![
                now(),
                cfg.poll_seconds,
                error,
                if error.is_none() { 0 } else { failures + 1 }
            ],
        )?;
    }
    tx.execute("UPDATE dev_adapter SET phase=NULL", [])?;
    tx.commit()?;
    CHANGES.send_replace(());
    Ok(())
}
pub(in crate::development) fn start(f: Factory) {
    std::thread::spawn(move || {
        if let Ok(db) = f.db() {
            let _ = db.execute("UPDATE dev_adapter SET phase=NULL", []);
        }
        loop {
            if tick(&f).is_err() {
                if let Ok(db) = f.db() {
                    let _ = db.execute("UPDATE dev_adapter SET phase=NULL", []);
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

#[test]
fn moves_survive_restart_preserve_new_events_and_stop_retrying() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let db = f.db()?;
    db.execute("INSERT INTO dev_teams VALUES('t',x'00')", [])?;
    let mut cfg: Settings = serde_json::from_value(
        json!({"routes":[{"team":"t","prefix":"DEMO","prompt":"ready"}],
        "transitions":{"started":"Doing","testing":"Testing","merged":"Done"}}),
    )?;
    let mut j = super::tests::make("A")?;
    j.origin = Some(Origin {
        adapter: "jira".into(),
        external: "DEMO-1".into(),
        binding: cfg.routes[0].binding(),
        studio: Some(1),
    });
    super::tests::submit(&db, &mut j)?;
    let first = next_move(&db, &cfg)?.unwrap();
    assert_eq!(first.target.as_deref(), Some("Doing"));
    j.stage = Stage::Test;
    j.save(&db)?;
    finish_move(&db, &first, None)?;
    drop(db);
    drop(f);
    let f = Factory::open(dir.path().into())?;
    let db = f.db()?;
    cfg.routes[0].team = "other".into();
    assert!(next_move(&db, &cfg)?.is_none());
    cfg.routes[0].team = "t".into();
    for _ in 0..3 {
        let m = next_move(&db, &cfg)?.unwrap();
        assert_eq!(m.target.as_deref(), Some("Testing"));
        finish_move(&db, &m, Some("Не подтверждено"))?;
        assert!(next_move(&db, &cfg)?.is_none());
        db.execute("UPDATE dev_events SET retry_at=0", [])?;
    }
    assert!(next_move(&db, &cfg)?.is_none());
    assert_eq!(summary(&db)?["failed"], 1);
    assert_eq!(summary(&db)?["recent"][0]["status"], "Doing");
    Ok(())
}
