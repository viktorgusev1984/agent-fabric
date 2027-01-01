//! Studio schedules the existing native MCP agent. No Jira credentials or REST client here.
//! A job and its durable, ordered lifecycle events are committed together.
use super::*;
mod agent;
mod jira;
mod studio;
pub(super) use studio::{configure, start};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    adapters: Vec<Adapter>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Adapter {
    id: String,
    team: String,
    project: Option<String>,
    max_open: Option<usize>,
    kind: Kind,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Agent,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Origin {
    adapter: String,
    external: String,
    pub(super) binding: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    studio: Option<u64>,
}

impl Origin {
    pub(super) fn public(&self) -> V {
        json!({"adapter":self.adapter,"external":self.external})
    }
    pub(super) fn existing(&self, db: &Connection) -> Result<Option<String>> {
        Ok(db
            .query_row(
                "SELECT job FROM dev_origins WHERE adapter=? AND external=?",
                params![self.adapter, self.external],
                |r| r.get(0),
            )
            .optional()?)
    }
}

fn config(f: &Factory) -> Result<Vec<Adapter>> {
    let file = match fs::File::open(f.root.join("intake.json")) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let config: Config = serde_json::from_str(&read_limited(file, 256 * 1024)?)?;
    let mut ids = HashSet::new();
    for a in &config.adapters {
        ensure!(
            re!(r"^[a-zA-Z0-9_-]{1,64}$").is_match(&a.id)
                && ids.insert(&a.id)
                && !a.team.is_empty()
                && (1..=1000).contains(&a.capacity()),
            "Проверьте id, team и max_open"
        );
        ensure!(a.id != "jira", "Имя jira закреплено за агентом Студии");
    }
    Ok(config.adapters)
}

impl Adapter {
    fn capacity(&self) -> usize {
        self.max_open.unwrap_or(20)
    }
    fn binding(&self) -> String {
        hash(&json!([self.kind, self.team, self.project, V::Null]))
    }
    fn origin(&self, external: &str) -> Origin {
        Origin {
            adapter: self.id.clone(),
            external: external.into(),
            binding: self.binding(),
            studio: None,
        }
    }
}

fn full(db: &Connection, a: &Adapter) -> Result<bool> {
    Ok(db.query_row(
        "SELECT count(*) FROM dev_origins WHERE adapter=? AND state NOT IN ('merged','stopped')",
        [&a.id],
        |r| r.get::<_, usize>(0),
    )? >= a.capacity())
}

pub(super) fn check(f: &Factory, db: &Connection, o: &Origin) -> Result<()> {
    if o.adapter == "jira" {
        if let Some(rev) = o.studio {
            studio::admit(db, rev)?;
        }
        return Ok(());
    }
    let a = config(f)?
        .into_iter()
        .find(|a| a.id == o.adapter && a.binding() == o.binding)
        .context("Изменилась привязка адаптера")?;
    ensure!(!full(db, &a)?, "Достигнут лимит открытых задач источника");
    Ok(())
}

pub(super) fn enqueue(f: &Factory, b: &V) -> Result<V> {
    if b["adapter"] == "jira" {
        return jira::enqueue(f, b, None);
    }
    ensure!(
        ["team", "project"].iter().all(|k| b.get(k).is_none()),
        "Маршрут этого источника закреплён владельцем"
    );
    let a = config(f)?
        .into_iter()
        .find(|a| a.id == b["adapter"])
        .context("Не настроен источник для агента")?;
    let key = text(&b["external"])?;
    ensure!(
        re!(r"^[a-zA-Z0-9][a-zA-Z0-9_./:-]{0,159}$").is_match(key),
        "Нужен стабильный ключ задачи"
    );
    let mut args = b.clone();
    args["team"] = json!(a.team);
    if let Some(project) = &a.project {
        args["project"] = json!(project);
    }
    command_from(f, "start", &args, Some(a.origin(key)))
}

pub(super) fn record(db: &Connection, j: &Job) -> Result<()> {
    let Some(o) = &j.origin else { return Ok(()) };
    let stage = serde_json::to_value(j.stage)?;
    let stage = text(&stage)?;
    let mut started = false;
    let emit = |kind: &str| -> Result<()> {
        db.execute(
            "INSERT INTO dev_events(job,rev,kind,created,pr) VALUES(?,?,?,?,?)",
            params![j.id, j.rev, kind, now(), j.pr],
        )?;
        Ok(())
    };
    if j.rev == 1 {
        db.execute(
            "INSERT INTO dev_origins(adapter,external,job,state,stage,started) VALUES(?,?,?,?,?,0)",
            params![o.adapter, o.external, j.id, j.state, stage],
        )?;
        if o.studio.is_some() {
            db.execute(
                "INSERT INTO dev_routed(job,binding) VALUES(?,?)",
                params![j.id, o.binding],
            )?;
        }
    }
    let (old, prior, pr, was_started): (String, String, Option<u64>, bool) = db.query_row(
        "SELECT state,stage,pr,started FROM dev_origins WHERE job=?",
        [&j.id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    if j.rev != 1 && j.state == old && prior == stage && pr == j.pr {
        return Ok(());
    }
    if j.pr.is_some() && pr != j.pr {
        emit("pr_opened")?
    }
    if old != j.state || j.rev == 1 {
        match j.state.as_str() {
            "running" => {
                started = true;
                emit(if was_started { "resumed" } else { "started" })?
            }
            "queued" | "stopped" | "merged" => emit(&j.state)?,
            "paused" => emit("paused")?,
            _ => (),
        }
    }
    if prior != stage && j.state == "running" {
        match j.stage {
            Stage::Plan => emit("rework")?,
            Stage::Develop
                if matches!(
                    prior.as_str(),
                    "check" | "test" | "critic" | "merge" | "publish"
                ) =>
            {
                emit("rework")?
            }
            Stage::Develop => emit("development")?,
            Stage::Check => emit("checking")?,
            Stage::Test => emit("testing")?,
            Stage::Critic => emit("review")?,
            _ => (),
        }
    }
    db.execute(
        "UPDATE dev_origins SET state=?,stage=?,pr=?,started=? WHERE job=?",
        params![j.state, stage, j.pr, was_started || started, j.id],
    )?;
    Ok(())
}

// Generic connectors keep their own cursor. Reading never acknowledges Jira deliveries.
pub(super) fn events(f: &Factory, b: &V) -> Result<V> {
    let id = text(&b["adapter"])?;
    ensure!(
        id == "jira" || config(f)?.iter().any(|a| a.id == id),
        "Нет такого адаптера"
    );
    let after = match b.get("after") {
        Some(v) => v
            .as_i64()
            .filter(|n| *n >= 0)
            .context("Неверный номер события")?,
        None => 0,
    };
    let db = f.db()?;
    let rows=db.prepare(
        "SELECT e.id,o.external,e.job,e.kind,e.created,e.rev,e.pr
         FROM dev_events e JOIN dev_origins o ON o.job=e.job
         WHERE o.adapter=? AND e.id>? ORDER BY e.id LIMIT 100")?
      .query_map(params![id,after],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"external":r.get::<_,String>(1)?,"job":r.get::<_,String>(2)?,"event":r.get::<_,String>(3)?,"created":r.get::<_,String>(4)?,"rev":r.get::<_,u64>(5)?,"pr":r.get::<_,Option<u64>>(6)?})))?
      .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(json!({"events":rows}))
}

pub(super) fn summary(f: &Factory, db: &Connection) -> Result<V> {
    let mut result = vec![studio::summary(db)?];
    match config(f) {
        Ok(adapters) => {
            for a in adapters {
                result.push(json!({"id":a.id,"kind":a.kind,"team":a.team,"project":a.project,"max_open":a.capacity()}));
            }
        }
        Err(_) => result.push(
            json!({"id":"intake.json","error":"Проверьте настройки дополнительных источников"}),
        ),
    }
    Ok(V::Array(result))
}

#[cfg(test)]
mod tests;
