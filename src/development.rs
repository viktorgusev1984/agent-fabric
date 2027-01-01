//! Prompt-built development teams. Only the server worker can publish changes.
use super::*;
use serde::{Deserialize, Serialize};
pub(crate) mod activity;
mod adaptation;
mod advisory;
mod admission;
pub(crate) mod analytics;
mod budget;
mod consultation;
mod context_guard;
mod cycle;
mod delivery;
mod developer;
pub(crate) mod emergency;
mod evaluator;
pub(crate) mod dispatch;
pub(crate) mod doctor;
pub(crate) mod learning;
mod learning_eval;
mod learning_rules;
mod learning_scope;
mod maintenance;
pub(crate) use maintenance::control as diagnostics;
mod maintenance_boundary;
mod maintenance_evidence;
mod maintenance_idle;
mod observation;
mod orchestration;
mod planner;
pub(crate) mod queue;
mod intake;
pub(crate) mod project_memory;
mod projects;
mod recovery_plan;
mod repair;
mod regression;
mod return_budget;
pub(crate) mod specialists;
pub(crate) mod specification;
mod task_graph;
mod task_rework;
mod task_scheduler;
mod templates;
mod temporary_workers;
mod timeline;
mod tuning;
mod workspace;

// SSE wakes clients and optionally streams turns. SQLite remains authoritative.
pub(super) static CHANGES: std::sync::LazyLock<tokio::sync::watch::Sender<()>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::channel(()).0);
use workspace::Workspace;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    repository: String,
    base: String,
    paths: Vec<String>,
    check: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    check_inputs: Vec<String>,
    #[serde(default)]
    git_auth: bool,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merge: Option<admission::MergePolicy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    protected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_iterations: Option<usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fix_checks: BTreeMap<String, regression::Suite>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    budget: Option<budget::Limits>,
}
impl Policy {
    // Explicit, exclusive root grant, part of the job policy fingerprint.
    pub(super) fn whole_project(&self) -> bool {
        self.paths == ["*"]
    }

    // Older single-project files use exclude for arbitrary content markers,
    // including absolute prefixes. Keep all markers for safe() and the binding.
    // Only relative paths can participate in index path comparisons.
    fn path_rules(&self) -> Self {
        let mut rules = self.clone();
        rules
            .exclude
            .retain(|s| workspace::valid(s.trim_end_matches('/')));
        rules
    }
}
fn policy() -> Result<Policy> {
    let file = std::env::var_os("FABRIC_DEVELOPMENT_FILE")
        .context("Настройте FABRIC_DEVELOPMENT_FILE для работы с GitHub")?;
    let p: Policy = serde_json::from_value(parse(&read_limited(fs::File::open(file)?, 65536)?)?)?;
    validate_policy(&p.path_rules())?;
    Ok(p)
}
fn validate_policy(p: &Policy) -> Result<()> {
    p.merge_policy().validate()?;
    if let Some(budget) = p.budget {
        budget.validate()?;
    }
    ensure!(
        p.check_inputs.len() <= 32 && p.check_inputs.iter().all(|path| Path::new(path).is_absolute()),
        "Для зависимостей проверки нужны абсолютные пути, не более 32"
    );
    for (id, suite) in &p.fix_checks {
        suite.validate(id)?;
    }
    ensure!(
        p.max_iterations.is_none_or(|n| (1..=10000).contains(&n)),
        "Выберите лимит от 1 до 10000 итераций"
    );
    ensure!(
        p.protected.iter().all(|s| projects::valid_rule(s)),
        "Некорректный защищённый путь"
    );
    ensure!(
        re!(r"^[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9][A-Za-z0-9_.-]+$").is_match(&p.repository)
            && re!(r"^[a-zA-Z0-9][a-zA-Z0-9_-]*$").is_match(&p.base)
            && !p.paths.is_empty()
            && (p.whole_project() || p.paths.iter().all(|s| projects::valid_rule(s)))
            && p.exclude.iter().all(|s| {
                let path = s.strip_suffix('/').unwrap_or(s);
                path.split('/').all(|part| !matches!(part, "" | "." | ".."))
                    && workspace::valid(path)
            })
            && p.check.first().is_some_and(|s| Path::new(s).is_absolute()),
        "Проверьте репозиторий, ветку, пути и проверку"
    );
    Ok(())
}
fn binding(p: &Policy) -> Result<String> {
    Ok(hash(&serde_json::to_value(p)?))
}
#[derive(Serialize, Deserialize)]
struct Team {
    id: String,
    repository: String,
    base: String,
    model: V,
    prompt: String,
    source: V,
    title: String,
    #[serde(default)]
    setups: specialists::Setups,
    roles: BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Debug)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Assess,
    Plan,
    Develop,
    Check,
    Test,
    Critic,
    Publish,
    Merge,
    Done,
}
#[derive(Serialize, Deserialize)]
struct Job {
    #[serde(default)]
    queued_at: Option<i64>,
    #[serde(default)]
    wait_ms: i64,
    #[serde(default)]
    admitted_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<intake::Origin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    memory: Option<project_memory::Snapshot>,
    #[serde(default)]
    profile: analytics::Profile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fix_check: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recovery: Option<recovery_plan::RecoveryPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    improvement: Option<maintenance::Signal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    patch: Option<String>,
    #[serde(default)]
    setbacks_total: usize,
    #[serde(default = "return_budget::default_limit")]
    return_limit: usize,
    // Preserve the spending policy of jobs saved before this option existed.
    #[serde(default)]
    adaptive_recovery: bool,
    id: String,
    #[serde(default)]
    policy: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    resources: Option<Policy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    evaluator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    strong: Option<V>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    developer_client: Option<V>,
    #[serde(default)]
    updated_base: bool,
    #[serde(default)]
    adaptation: adaptation::Adaptation,
    team: String,
    rev: u64,
    state: String,
    stage: Stage,
    iteration: usize,
    messages: Vec<String>,
    requirements: Vec<String>,
    files: Vec<String>,
    history: Vec<V>,
    #[serde(default)]
    timeline: std::collections::VecDeque<timeline::Frame>,
    #[serde(default)]
    role_keys: Vec<String>,
    #[serde(skip)]
    pending_operations: Vec<timeline::Operation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    planning_report: Option<(String, V)>,
    tree: String,
    base: String,
    head: String,
    pr: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merge_deadline: Option<i64>,
    merged: String,
    feedback: String,
    tests: String,
    retries: usize,
    after: i64,
    #[serde(default)]
    workers: BTreeMap<String, V>,
}
impl Job {
    fn new(f: &Factory, t: &Team, p: &Policy, message: String) -> Result<Self> {
        Self::pinned(f, t, p, None, message)
    }
    fn pinned(
        f: &Factory,
        t: &Team,
        p: &Policy,
        project: Option<String>,
        message: String,
    ) -> Result<Self> {
        let digest = projects::digest(&t.id, project.as_deref(), p)?;
        let scope = projects::scope(&t.id, project.as_deref(), &digest);
        let strong = orchestration::strong_profile()?;
        let developer_client = orchestration::developer_profile()?;
        let mut profile = analytics::Profile::new(t, p)?;
        let evaluator = evaluator::fingerprint(t, p, strong.as_ref())?;
        profile.version = Some(hash(&json!([profile.version, evaluator]))[..12].to_owned());
        if let Some(client) = &developer_client {
            profile.version = Some(hash(&json!([profile.version, client]))[..12].to_owned());
        }
        Ok(Self {
            queued_at: None, wait_ms: 0, admitted_rev: 1, origin: None,
            memory: None,
            profile,
            fix_check: None,
            recovery: None,
            improvement: None,
            patch: None,
            setbacks_total: 0,
            return_limit: return_budget::default_limit(),
            adaptive_recovery: true,
            id: uuid::Uuid::new_v4().simple().to_string(),
            adaptation: adaptation::Adaptation {
                experience: adaptation::Experience::load(f, &scope),
                ..Default::default()
            },
            team: t.id.clone(),
            policy: digest,
            project,
            resources: Some(p.clone()),
            evaluator: Some(evaluator),
            strong,
            developer_client,
            updated_base: false,
            rev: 0,
            state: "running".into(),
            stage: Stage::Plan,
            iteration: 0,
            messages: vec![message],
            requirements: vec![],
            files: vec![],
            history: vec![],
            timeline: Default::default(),
            role_keys: t.roles.keys().cloned().collect(),
            pending_operations: Vec::new(),
            planning_report: None,
            tree: String::new(),
            base: String::new(),
            head: String::new(),
            pr: None,
            merge_deadline: None,
            merged: String::new(),
            feedback: String::new(),
            tests: String::new(),
            after: 0,
            retries: 0,
            workers: BTreeMap::new(),
        })
    }
    fn log(&mut self, role: &str, message: &str) {
        self.history
            .push(json!({"role":role,"text":message,"time":now(),"iteration":self.iteration}));
    }
    // Advice applies to the current plan. A new task clarification supersedes it.
    fn recommendation(&self) -> Option<&str> {
        let event = self.history.iter().rev().find(|e| e["role"] == "owner")?;
        (event["kind"] == "recommendation").then(|| event["text"].as_str()).flatten()
    }

    fn resume(&mut self, body: &V) -> Result<()> {
        ensure!(self.state == "paused", "Задача не на паузе");
        ensure!(
            !self.needs_owner() || body.get("message").is_some(),
            "Уточните ожидаемый результат перед продолжением."
        );
        if body.get("message").is_some() {
            ensure!(
                self.improvement.is_none() && !matches!(self.stage, Stage::Merge | Stage::Publish),
                "Рекомендации недоступны на этом этапе"
            );
            let note = message(body)?;
            outbound::check(&json!(note))?;
            ensure!(
                self.messages.iter().map(String::len).sum::<usize>() + note.len() <= 32768,
                "Слишком длинная переписка"
            );
            self.configure_returns(body)?;
            self.log("owner", &note);
            self.history.last_mut().unwrap()["kind"] = json!("recommendation");
        } else {
            ensure!(body.get("return_limit").is_none() && body.get("adaptive_recovery").is_none(), "Для смены настроек восстановления нужна рекомендация");
        }
        self.workers.remove("consultation");
        self.recovery = self.recovery.take()
            .and_then(|plan| plan.resume_for_job(&self.adaptation, &self.files));
        self.retries = 0;
        if let Some(signal) = &mut self.improvement {
            signal.limit = self.iteration + 3;
        }
        self.state = "running".into();
        self.log("lead", "Продолжаю с сохранённого этапа.");
        Ok(())
    }

    fn view(&self, t: &Team) -> V {
        let mut v = serde_json::to_value(self).unwrap();
        for k in [
            "memory",
            "admitted_rev",
            "queued_at",
            "wait_ms",
            "origin",
            "feedback",
            "tests",
            "after",
            "retries",
            "policy",
            "resources",
            "strong",
            "developer_client",
            "planning_report",
            "recovery",
            "updated_base",
        ] {
            v.as_object_mut().unwrap().remove(k);
        }
        if let Some(client) = &self.developer_client {
            v["developer_model"] = client["model"].clone();
        }
        if let Some(client) = &self.strong {
            v["lead_model"] = client["model"].clone();
        }
        let repository = self
            .resources
            .as_ref()
            .map_or(t.repository.as_str(), |p| p.repository.as_str());
        if let Some(p) = &self.resources {
            v["target"] = projects::public_target(p);
            if let Some(limit) = p.max_iterations {
                v["remaining_iterations"] = json!(limit.saturating_sub(self.iteration));
            }
        }
        self.show_returns(&mut v);
        v["url"] = self
            .pr
            .map(|n| format!("https://github.com/{repository}/pull/{n}"))
            .into();
        v
    }
    fn save(&mut self, db: &Connection) -> Result<()> {
        queue::leave(self);
        self.profile.incomplete |= self.pending_operations.iter().any(|op| op.id.is_none());
        let old = self.rev;
        let frame = self.checkpoint();
        let changed = frame.is_some();
        let mut removed = None;
        if let Some(frame) = frame {
            self.timeline.push_back(frame);
            if self.timeline.len() > timeline::WINDOW {
                removed = self.timeline.pop_front();
            }
        }
        let result = (|| -> Result<()> {
            let tx = if db.is_autocommit() {
                Some(engine::transaction(db)?)
            } else {
                None
            };
            self.persist(db)?;
            intake::record(db, self)?;
            project_memory::save(db, self)?;
            for op in &self.pending_operations {
                if let Some(id) = &op.id {
                    db.execute(
                        "UPDATE dev_usage SET seq=? WHERE job=? AND id=? AND seq IS NULL",
                        params![self.rev, self.id, id],
                    )?;
                }
            }
            if let Some(tx) = tx {
                tx.commit()?
            }
            Ok(())
        })();
        if result.is_err() {
            self.rev = old;
            if changed {
                self.timeline.pop_back();
                if let Some(frame) = removed {
                    self.timeline.push_front(frame);
                }
            }
        } else if changed || !self.pending_operations.is_empty() {
            self.pending_operations.clear();
            if db.is_autocommit() {
                CHANGES.send_replace(());
            }
        }
        result
    }
    fn persist(&mut self, db: &Connection) -> Result<()> {
        if self.state == "running" && let Some(rev) = emergency::generation() {
            emergency::check_generation(db, rev)?;
        }
        self.rev += 1;
        let doc = serde_json::to_vec(self)?;
        if let Some(signal) = &self.improvement {
            if self.rev == 1 {
                db.execute("INSERT INTO dev_improvements(id,team,source,created,rev,state,doc) VALUES(?,?,?,?,?,?,?)",params![self.id,self.team,signal.source,Utc::now().timestamp(),self.rev,self.state,doc])?;
            } else if db.execute(
                "UPDATE dev_improvements SET rev=?,state=?,doc=? WHERE id=? AND rev=?",
                params![self.rev, self.state, doc, self.id, self.rev - 1],
            )? != 1
            {
                return Err(conflict("Улучшение уже обновлено"));
            }
        } else if self.rev == 1 {
            // Проверка доступности, миграция и вставка выполняются атомарно
            // как через command, так и при прямом сохранении задачи.
            let tx = if db.is_autocommit() {
                Some(engine::transaction(db)?)
            } else {
                None
            };
            projects::ensure_available(db, &self.team, self.project.as_deref())?;
            db.execute(
                "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES(?,?,?,?,?)",
                params![self.id, self.team, self.rev, self.state, doc],
            )?;
            if let Some(tx) = tx {
                tx.commit()?;
            }
        } else if db.execute(
            "UPDATE dev_jobs SET rev=?,state=?,doc=? WHERE id=? AND rev=?",
            params![self.rev, self.state, doc, self.id, self.rev - 1],
        )? != 1
        {
            return Err(conflict("Задача уже обновлена"));
        }
        Ok(())
    }
}
fn team(db: &Connection, id: &str) -> Result<Team> {
    let data: Vec<u8> = db
        .query_row("SELECT doc FROM dev_teams WHERE id=?", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| absent("Нет такой фабрики"))?;
    let mut t: Team = serde_json::from_slice(&data)?;
    t.setups = specialists::provision(&t.roles, t.setups)?;
    Ok(t)
}
fn job(db: &Connection, id: &str) -> Result<Job> {
    let data: Vec<u8> = db
        .query_row("SELECT doc FROM dev_jobs WHERE id=?1 UNION ALL SELECT doc FROM dev_improvements WHERE id=?1", [id], |r| r.get(0))
        .optional()?
        .ok_or_else(|| absent("Нет такой задачи"))?;
    Ok(serde_json::from_slice(&data)?)
}
fn message(b: &V) -> Result<String> {
    provider::check(b)?;
    let s = text(&b["message"])?.trim();
    ensure!(!s.is_empty() && s.len() <= 16384, "Нужен текст до 16 КиБ");
    Ok(s.into())
}
fn require_free_project(db: &Connection, p: &Policy) -> Result<()> {
    if projects::owner(db, p)?.is_some() {
        return Err(conflict(
            "У проекта уже есть фабрика. Поставьте ей новую задачу",
        ));
    }
    Ok(())
}

fn insert_team(db: &Connection, t: &Team, p: &Policy) -> Result<()> {
    // Повторная проверка под блокировкой записи после обращения к модели.
    let tx = engine::transaction(db)?;
    if let Some(rev) = emergency::generation() {
        emergency::check_generation(&tx, rev)?;
    }
    require_free_project(&tx, p)?;
    tx.execute(
        "INSERT INTO dev_teams VALUES(?,?)",
        params![t.id, serde_json::to_vec(t)?],
    )?;
    tx.commit()?;
    Ok(())
}

fn validate_team(title: &str, roles: &BTreeMap<String, String>) -> Result<()> {
    let title = title.trim();
    ensure!(!title.is_empty() && title.len() < 512, "Проверьте название");
    ensure!(
        roles.len() <= 10
            && ["lead", "developer", "tester", "critic"]
                .iter()
                .all(|s| roles.contains_key(*s))
            && roles
                .iter()
                .all(|(k, s)| re!("^[a-z][a-z0-9_-]{0,40}$").is_match(k)
                    && !s.trim().is_empty()
                    && s.len() <= 4096),
        "Нужны руководитель, разработчик, тестировщик и критик"
    );
    Ok(())
}

fn create(f: &Factory, b: &V) -> Result<V> {
    let p = policy()?;
    let model = harness::select(b.get("client").map(text).transpose()?)?;
    ensure!(!model.is_null(), "Выберите профиль модели");
    let db = f.db()?;
    let _scope = emergency::enter(f, emergency::allowed(&db)?);
    require_free_project(&db, &p)?;
    let (prompt, source, spec) = if b.get("template").is_some() {
        provider::check(b)?;
        let spec = templates::resolve(b, &p, &model)?;
        (text(&spec["title"])?.to_owned(), V::Null, spec)
    } else {
        let prompt = message(b)?;
        let mut source = V::Null;
        if let Some(id) = b.get("agent") {
            let doc = catalog::load(&db, text(id)?)?;
            let (revision, active) = catalog::head(&db, text(&doc["name"])?)?;
            ensure!(active == *id, "Выберите активную версию");
            source = json!({"name":doc["name"],"id":id,"revision":revision,"purpose":doc["plan"]["purpose"]});
        }
        let spec = cycle::ask(
            &model,
            r#"Design a software factory for this owner. Use the source agent's specialization if supplied, adapting it to the request. Return {"title":"short name","roles":{"lead":"mission","developer":"mission","tester":"mission","critic":"mission"}}. Add extra independent review roles requested by owner using English slug keys. Give each a concrete, distinct brief. Use Russian. Add "setups" keyed by every role. Select skills, tools and max_turns from catalog to fit the owner request and each brief."#,
            &json!({"request":prompt,"source":source,"catalog":specialists::catalog()}),
        )?;
        (prompt, source, spec)
    };
    let roles: BTreeMap<String, String> = serde_json::from_value(spec["roles"].clone())?;
    let title = text(&spec["title"])?.trim();
    validate_team(title, &roles)?;
    let t = Team {
        id: uuid::Uuid::new_v4().simple().to_string(),
        repository: p.repository.clone(),
        base: p.base.clone(),
        model,
        prompt,
        source,
        title: title.into(),
        setups: specialists::provision(
            &roles,
            spec.get("setups")
                .cloned()
                .map(serde_json::from_value)
                .transpose()?
                .unwrap_or_default(),
        )?,
        roles,
    };
    insert_team(&db, &t, &p)?;
    let mut result = json!(t);
    result.as_object_mut().unwrap().remove("prompt");
    Ok(result)
}
fn clone_team(db: &Connection, id: &str, p: &Policy) -> Result<Team> {
    let mut t = team(db, id)?;
    t.repository.clone_from(&p.repository);
    t.base.clone_from(&p.base);
    t.id = uuid::Uuid::new_v4().simple().to_string();
    t.title = format!("{} · копия {}", t.title, &t.id[..8]);
    insert_team(db, &t, p)?;
    Ok(t)
}
fn clone(f: &Factory, b: &V) -> Result<V> {
    let db = f.db()?;
    let t = clone_team(&db, text(&b["team"])?, &policy()?)?;
    let mut result = json!(t);
    result.as_object_mut().unwrap().remove("prompt");
    Ok(result)
}
fn update_team(
    db: &Connection,
    id: &str,
    title: &str,
    roles: BTreeMap<String, String>,
) -> Result<Team> {
    let tx = engine::transaction(db)?;
    let mut t = team(&tx, id)?;
    let open = tx
        .prepare("SELECT 1 FROM dev_jobs WHERE team=? AND state NOT IN ('merged','stopped')")?
        .exists([&t.id])?;
    ensure!(!open, "У фабрики есть открытая или приостановленная задача");
    let title = title.trim();
    validate_team(title, &roles)?;
    t.title = title.into();
    t.setups.retain(|role, _| roles.contains_key(role));
    t.setups = specialists::provision(&roles, t.setups)?;
    t.roles = roles;
    tx.execute(
        "UPDATE dev_teams SET doc=? WHERE id=?",
        params![serde_json::to_vec(&t)?, t.id],
    )?;
    tx.commit()?;
    Ok(t)
}
fn update(f: &Factory, b: &V) -> Result<V> {
    let db = f.db()?;
    let roles: BTreeMap<String, String> = serde_json::from_value(b["roles"].clone())?;
    let team_id = text(&b["team"])?;
    let title = text(&b["title"])?;
    let t = update_team(&db, team_id, title, roles)?;
    let mut result = json!(t);
    result.as_object_mut().unwrap().remove("prompt");
    Ok(result)
}
pub fn list_all(f: &Factory) -> Result<V> {
    let registry = projects::registry()?;
    let db = f.db()?;
    let mut teams = vec![];
    let configured = registry.is_none().then(policy).and_then(Result::ok);
    let target_key = configured.as_ref().map(|p| projects::project_key(&p.repository, &p.base));
    let mut occupied = false;
    let strong = orchestration::strong_profile()?;
    let developer = orchestration::developer_profile()?;
    let db = db.unchecked_transaction()?;
    let queue = f.jobs.read(&db, false)?;
    let now = Utc::now().timestamp();
    for id in db
        .prepare("SELECT id FROM dev_teams ORDER BY rowid DESC")?
        .query_map([], |r| r.get::<_, String>(0))?
    {
        let t = team(&db, &id?)?;
        occupied |= target_key.as_ref().is_some_and(|key| *key == projects::project_key(&t.repository, &t.base));
        let jobs = queue.iter().rev().filter(|j| j.team == t.id)
            .map(|j| j.view(&db, &queue, now)).collect::<Result<Vec<_>>>()?;
        let mut improvements = vec![];
        let mut stmt = db.prepare("SELECT id,rev FROM dev_improvements WHERE team=? ORDER BY rowid DESC LIMIT 20")?;
        let mut rows = stmt.query([&t.id])?;
        while let Some(row) = rows.next()? {
            let entry = f.jobs.entry(&db, row.get(0)?, row.get(1)?)?;
            let mut view = entry.view(&db, &[], now)?;
            view.as_object_mut().unwrap().remove("project");
            improvements.push(view);
        }
        let mut v = json!(t);
        if let Some(client) = &developer {
            v["developer_model"] = client["model"].clone();
        }
        if let Some(client) = &strong {
            v["lead_model"] = client["model"].clone();
        }
        v["improvements"] = improvements.into();
        v.as_object_mut().unwrap().remove("prompt");
        v["jobs"] = jobs.into();
        if let Some(registry) = &registry {
            v["projects"] = registry.catalog(&t.id);
            v["experience"] = json!(adaptation::Experience::default());
        } else {
            v["experience"] = json!(adaptation::Experience::load(f, &t.id));
        }
        teams.push(v);
    }
    let p = configured.as_ref();
    let templates = templates::preview(p, registry.is_some(), occupied)?;
    Ok(json!({"queue":queue::summary(&db)?,"adapters":intake::summary(f,&db)?,"emergency":emergency::read(&db)?,"target":p.map(projects::public_target),"teams":teams,"templates":templates}))
}
pub fn status(f: &Factory, id: &str) -> Result<V> {
    snapshot(f, id, false)
}
pub(super) fn snapshot(f: &Factory, id: &str, usage: bool) -> Result<V> {
    let db = f.db()?;
    let db = db.unchecked_transaction()?;
    let j = job(&db, id)?;
    let mut view = j.view(&team(&db, &j.team)?);
    if j.state == "queued" {
        view["position"] = json!(db.query_row("SELECT count(*) FROM dev_queue WHERE seq <= (SELECT seq FROM dev_queue WHERE job=?)",[id],|r|r.get::<_,usize>(0))?);
    }
    if let Some(origin) = &j.origin { view["origin"] = origin.public(); }
    project_memory::show(&db, &j, &mut view)?;
    observation::show(&db, &j, &mut view)?;
    tuning::show(&db, &j, &mut view)?;
    budget::Guard::for_job(&j)?.show(&db, id, &mut view)?;
    if usage {
        view["usage"] = analytics::report(&db, &j)?;
    }
    Ok(view)
}
pub fn command(f: &Factory, action: &str, b: &V) -> Result<V> {
    command_from(f, action, b, None)
}
fn command_from(f: &Factory, action: &str, b: &V, origin: Option<intake::Origin>) -> Result<V> {
    if action == "create" {
        return create(f, b);
    }
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    if matches!(action, "start" | "resume" | "message") {
        emergency::allowed(&tx)?;
    }
    let mut j = if action == "start" {
        if let Some(source) = &origin && let Some(id) = source.existing(&tx)? {
            ensure!(job(&tx,&id)?.origin.is_some_and(|o|o.binding == source.binding), "Ключ уже привязан к другой команде или проекту");
            tx.commit()?;
            return status(f, &id);
        }
        if let Some(source) = &origin {
            intake::check(f, &tx, source)?;
            if let Some(rev) = emergency::generation() { emergency::check_generation(&tx, rev)?; }
        }
        let t = team(&tx, text(&b["team"])?)?;
        let registry = projects::registry()?;
        let choice = b.get("project").map(text).transpose()?;
        let (project, p) = projects::select(&t, registry.as_ref(), choice, policy)?;
        if registry.is_none() && projects::owner(&tx, &p)?.as_ref() != Some(&t.id) {
            return Err(conflict("Выберите основную фабрику проекта"));
        }
        let mut j = Job::pinned(f, &t, &p, project, message(b)?)?;
        j.origin = origin;
        specification::reserve(&tx,b,&mut j)?;
        learning::pin(f, &tx, &mut j)?;
        project_memory::pin(f, &tx, &mut j)?;
        if let Some(category) = b["category"].as_str() {
            ensure!(
                matches!(category, "general" | "feature" | "fix" | "test" | "docs"),
                "Неизвестный тип задачи"
            );
            j.profile.category = category.into();
        }
        if j.profile.category == "fix" {
            let id = text(&b["fix_check"]).context("Выберите проверку исправления из настроек проекта")?;
            let suite = p.fix_checks.get(id).context("Проверка отсутствует в проекте")?;
            suite.verify_runner()?;
            j.fix_check = Some(id.into());
        } else {
            ensure!(b.get("fix_check").is_none(), "Проверка исправления доступна для категории fix");
        }
        j
    } else {
        let mut j = job(&tx, text(&b["job"])?)?;
        if b["rev"] != j.rev
            || matches!(j.state.as_str(), "merged" | "stopped" | "ready" | "skipped")
        {
            return Err(conflict("Обновите состояние задачи"));
        }
        match action {
            "stop" => {
                j.adaptation.running.clear();
                j.workers.clear();
                j.state = "stopped".into();
                j.log(
                    "lead",
                    "Остановлено владельцем. Уже опубликованные изменения остаются в GitHub.",
                )
            }
            "resume" => {
                if b["recheck"] == true {
                    let t = team(&tx, &j.team)?;
                    ensure!(projects::registry()?.is_none(), "Проверка закреплена реестром проектов");
                    let (_, p) = projects::select(&t, None, None, policy)?;
                    ensure!(projects::owner(&tx, &p)?.as_ref() == Some(&t.id), "Сменился владелец проекта");
                    projects::recheck(&t, &mut j, p)?;
                }
                j.resume(b)?;
            }
            "message"
                if j.improvement.is_none() && !matches!(j.stage, Stage::Merge | Stage::Publish) =>
            {
                j.workers.clear();
                j.messages.push(message(b)?);
                j.recovery = None;
                j.profile.through = None;
                j.feedback.clear();
                j.adaptation.reset();
                j.tests.clear();
                j.requirements.clear();
                j.files.clear();
                j.workers.clear();
                ensure!(
                    j.messages.iter().map(String::len).sum::<usize>() <= 32768,
                    "Слишком длинная переписка"
                );
                j.state = "running".into();
                j.stage = Stage::Plan;
                j.log("lead", "Пересматриваю критерии с учётом уточнения.");
            }
            _ => bail!("На этапе публикации уточнения недоступны. Проверьте статус задачи"),
        }
        j.after = 0;
        j.planning_report = None;
        j.retries = 0;
        j
    };
    if matches!(action, "start" | "message") {
        j.configure_returns(b)?;
        j.log("owner", &j.messages.last().unwrap().clone())
    }
    queue::admit(&tx, &mut j)?;
    j.save(&tx)?;
    tx.commit()?;
    CHANGES.send_replace(());
    status(f, &j.id)
}

// A single server owns worker.lock. Model calls and tests never hold SQLite locks.
// Publication is serialized with owner actions using a dedicated short-lived lock.
fn lock(f: &Factory, background: bool) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(f.root.join(if background {
            "dev-improvement.lock"
        } else {
            "dev-release.lock"
        }))?;
    file.lock()?;
    Ok(file)
}
pub fn submit(f: &Factory, action: &str, b: &V) -> Result<V> {
    let _guard = if matches!(action, "stop" | "resume" | "message") {
        Some(lock(
            f,
            job(&f.db()?, text(&b["job"])?)?.improvement.is_some(),
        )?)
    } else {
        None
    };
    command(f, action, b)
}
// Closing a descriptor alone can leave a claim alive in a concurrently
// spawned child until exec. Release it explicitly at the end of the stage.
struct Claim(fs::File);
impl Drop for Claim {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

fn claim_job(f: &Factory, id: &str) -> Result<Option<Claim>> {
    claim_resource(f, id, false)
}
fn claim_resource(f: &Factory, id: &str, shared: bool) -> Result<Option<Claim>> {
    let claim = fs::OpenOptions::new().read(true)
        .create(true)
        .append(true)
        .open(f.root.join(format!("dev-job-{}.lock", hash(&json!(id)))))?;
    match if shared { claim.try_lock_shared() } else { claim.try_lock() } {
        Ok(()) => Ok(Some(Claim(claim))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

fn tick(f: &Factory, background: bool) -> Result<bool> {
    let db = f.db()?;
    let emergency = emergency::read(&db)?;
    if emergency.blocked {
        return Ok(false);
    }
    let queue = if background {
        let mut stmt = db.prepare("SELECT id,rev FROM dev_improvements WHERE state='running' ORDER BY rowid")?;
        let mut rows = stmt.query([])?;
        let mut entries = vec![];
        while let Some(row) = rows.next()? {
            entries.push(f.jobs.entry(&db, row.get(0)?, row.get(1)?)?);
        }
        entries
    } else {
        queue::promote(&db)?;
        f.jobs.read(&db, true)?
    };
    let now = Utc::now().timestamp();
    let mut next = None;
    for entry in &queue {
        if !entry.running() || entry.after > now || (!background && entry.waiting_for(&queue, now).is_some()) {
            continue;
        }
        let Some(claim) = claim_job(f, &entry.id)? else { continue };
        let check = if !background && entry.stage == Stage::Check {
            let Some(lock) = entry.claim_check(f, &db)? else { continue };
            Some(lock)
        } else {
            None
        };
        let Some(writes) = entry.claim_writes(f)? else { continue };
        next = Some((entry, claim, check, writes));
        break;
    }
    let Some((entry, _claim, _check, _writes)) = next else {
        return Ok(false);
    };
    let _scope = emergency::enter(f, emergency.rev);
    let mut j = job(&db, &entry.id)?;
    if j.rev != entry.rev {
        return Ok(true);
    }
    let _guard = if matches!(j.stage, Stage::Publish | Stage::Merge) {
        Some(lock(f, background)?)
    } else {
        None
    };
    if _guard.is_some() && job(&db, &j.id)?.rev != j.rev {
        return Ok(true);
    }
    let t = team(&db, &j.team)?;
    let result = (|| -> Result<()> {
        // Older jobs may already be over the limit when a worker restarts.
        if j.pause_for_owner() {
            return Ok(());
        }
        let p = projects::resolve(&t, &j)?;
        if j.developer_client.is_some() {
            ensure!(
                j.developer_client == orchestration::developer_profile()?,
                "Изменился профиль разработчика"
            );
        }
        if j.strong.is_some() {
            ensure!(
                j.strong == orchestration::strong_profile()?,
                "Изменился усиленный профиль команды"
            );
        }
        ensure!(
            harness::select(t.model["client"].as_str().or(Some("http")))? == t.model,
            "Изменилась конфигурация фабрики"
        );
        if let Some(signal) = &j.improvement {
            if j.stage == Stage::Develop && j.iteration >= signal.limit {
                j.state = "paused".into();
                j.log("system", "Лимит фоновых попыток исчерпан.");
                return Ok(());
            }
        }
        let _destination = if matches!(j.stage, Stage::Publish | Stage::Merge) {
            Some(projects::destination_lock(f, &p)?)
        } else {
            None
        };
        // The registry may have changed while waiting for another publisher.
        if _destination.is_some() {
            projects::revalidate(&t, &j, &p)?;
        }
        let workspace_id = projects::workspace_id(&j);
        let w = Workspace::open(f, &p, &workspace_id)?;
        let stage = j.stage;
        let job_id = j.id.clone();
        let guard = budget::Guard::for_job(&j)?;
        // A merged PR still needs reconciliation after expiry.
        if stage != Stage::Merge && guard.pause(&db, &mut j)? {
            return Ok(());
        }
        let meter = analytics::Meter::new(f, &job_id, stage, j.profile.through, j.iteration).with_budget(guard);
        let result = cycle::step(&t, &mut j, &w, &db, meter);
        if j.profile.through.is_some_and(|gate| j.stage > gate) {
            j.profile.through = None;
        }
        if let Err(e) = &result {
            if stage == Stage::Plan || (stage == Stage::Develop && j.feedback.is_empty()) {
                j.feedback = e.to_string();
            }
            if stage == Stage::Develop && !j.adaptation.awaiting_lead {
                j.setback();
            }
        }
        result
    })();
    match result {
        Ok(()) => {
            j.retries = 0;
            // Do not starve other teams while a single job is reworking.
            if j.state == "running" && j.after <= Utc::now().timestamp() {
                j.after = Utc::now().timestamp() + 1;
            }
        }
        Err(e) => {
            j.profile.retries += 1;
            j.retries += 1;
            if j.retries >= 3 {
                j.state = "paused".into();
            }
            j.after = Utc::now().timestamp() + 5 * j.retries as i64;
            j.log(
                "system",
                &format!(
                    "{} · {}",
                    if j.state == "paused" {
                        "Пауза"
                    } else {
                        "Повтор этапа"
                    },
                    e
                ),
            );
            if j.state == "running" {
                j.history.last_mut().unwrap()["kind"] = json!("retry");
            }
        }
    }
    if emergency::read(&db)?.rev == emergency.rev && job(&db, &j.id)?.rev == j.rev {
        j.pause_for_owner();
        j.save(&db)?;
        if !background && !j.needs_owner() && let Err(e) = maintenance::schedule(f, &db, &t, &j) {
            eprintln!("Фоновое улучшение — {e}");
        }
    }
    Ok(true)
}
pub fn worker(f: Factory) {
    if let Err(e) = recovery_plan::restore_exhausted(&f) {
        eprintln!("Восстановление очереди — {e}");
    }
    intake::start(f.clone());
    tuning::start(f.clone());
    adaptation::background(f.clone());
    run_queue(f.clone(), true);
    for _ in 0..dispatch::WORKERS {
        run_queue(f.clone(), false);
    }
}
fn run_queue(f: Factory, background: bool) {
    std::thread::spawn(move || {
        loop {
            let next = if background {
                maintenance_idle::poll(|| tick(&f, true), || maintenance::diagnose_idle(&f))
            } else {
                tick(&f, false)
            };
            match next {
                Ok(true) => continue,
                Ok(false) => (),
                Err(e) => eprintln!("Фабрика разработки — {e}"),
            }
            std::thread::sleep(Duration::from_millis(900));
        }
    });
}
pub fn tools() -> V {
    let mut tools = vec![];
    for (name, description, required, optional) in [
        (
            "list",
            "List Studio queue, persistent Jira adapter settings and recent movements, development factories, their read-only project catalogs, configured repository, recent jobs and available templates with descriptions, requirements and blockers.",
            "",
            "",
        ),
        (
            "create",
            "Create from an accessible template ID returned by factory_list (no model call), or supply message and optionally an active agent ID. Does not start jobs or publish.",
            "",
            "template message client agent",
        ),
        (
            "clone",
            "Copy roles, model and specialization to a different configured project with no factory. No history or jobs are copied. Does not call the model or publish.",
            "team",
            "",
        ),
        (
            "update",
            "Edit a development factory: change its title and role instructions in place. Rejected while the team has an open or paused job. Does not change model, prompt, jobs or history.",
            "team title roles",
            "",
        ),
        (
            "start",
            "Submit a separate job to the shared FIFO queue, even when other jobs in this project are open. Explain the selected project merge policy before starting. For bug fixes use category fix and a project fix_check ID agreed with the owner. Never substitute an independent check without consent. Publication opens a GitHub PR. Only local or github mode allows automatic merge. Use the existing factory's team ID and the owner's explicit project ID from its catalog. With multiple projects ask the owner to choose; never infer the destination from task text. Never submit tool outputs or session logs. Runs in background. Immediately return the job link to the owner, without polling.",
            "team message",
            "project category fix_check specification part rev return_limit adaptive_recovery",
        ),
        (
            "enqueue",
            "Queue one owner-authorized task. For a one-off manual Jira import pass team and project as in factory_start, external=issue key, message=goal and criteria without credentials or raw tool output. Manual imports are never moved by Studio. For fixes use category fix and agreed fix_check. Repeated keys return the original job. For other adapters omit team and project. Use factory_adapter for ongoing collection and board sync.",
            "adapter external message",
            "team project category fix_check",
        ),
        (
            "queue",
            "Set the shared development concurrency limit for this Studio only when the owner requests it. Read queue.rev from factory_list. Existing work keeps its slots.",
            "limit rev",
            "",
        ),
        (
            "adapter",
            "Configure the persistent Studio Jira agent once, using the existing native Jira MCP account. Read adapters in factory_list for rev and settings. Only with owner authorization, set enabled and ordered routes (Jira key prefix, team ID, optional project ID, prompt describing selection and order). Confirm target merge policies. Optional transitions maps lifecycle events to exact Jira status names, only merged may mean completed. No tokens or URLs. Omitted settings persist. Studio handles polling, routing and verification even after MCP client exits. To pause supply enabled=false and rev.",
            "enabled rev",
            "routes transitions poll_seconds max_open",
        ),
        (
            "events",
            "Read up to 100 lifecycle events from adapter jira or a custom adapter after the last processed event ID. Read only, no acknowledgment.",
            "adapter",
            "after",
        ),
        (
            "prepare",
            "Evaluate a local specification before dispatch. Use source and event as a stable key. Omit spec to read, include rev to update. No execution or publication.",
            "source event",
            "spec rev",
        ),
        (
            "doctor",
            "Read-only local preflight. Use agent for a published catalog agent, omit all fields for installation. Supply team and optionally project and role to inspect their configuration. Does not verify external access or run checks.",
            "",
            "team project role agent",
        ),
        (
            "observe",
            "Record owner-provided deployment evidence after merge. Never infer deployment from a PR. Use a stable event ID. Report result deployed, feedback, healthy or incident. The last two require completed RFC3339 from and until. Feedback and incidents require note. Only an incident for the exact merged SHA may create a paused investigation. No deployment or automatic execution.",
            "job rev event environment version receipt result",
            "from until note",
        ),
        (
            "status",
            "Read a job, current revision, progress, clarification requests and PR.",
            "job",
            "",
        ),
        (
            "message",
            "Append owner clarification, replan and resume the job using the latest revision.",
            "job rev message",
            "return_limit adaptive_recovery",
        ),
        (
            "stop",
            "Stop this job on owner request. Existing PR remains.",
            "job rev",
            "",
        ),
        (
            "resume",
            "Resume the saved stage. When needs_clarification is true, the owner must provide a message. Changing return_limit or adaptive_recovery also requires a message.",
            "job rev",
            "message return_limit adaptive_recovery recheck",
        ),
    ] {
        let keys = required.split_whitespace().collect::<Vec<_>>();
        let mut props = json!({});
        for key in required
            .split_whitespace()
            .chain(optional.split_whitespace())
        {
            if key == "limit" {
                props[key]=json!({"type":"integer","minimum":1,"maximum":dispatch::WORKERS});
            } else if key == "routes" {
                props[key]=json!({"type":"array","minItems":1,"maxItems":20,"items":{
                    "type":"object","required":["team","prefix","prompt"],"additionalProperties":false,
                    "properties":{"team":{"type":"string"},"project":{"type":"string"},"prefix":{"type":"string","description":"Jira project key, e.g. DEMO"},"prompt":{"type":"string"},"fix_check":{"type":"string"}}}});
            } else if key == "transitions" {
                props[key]=json!({"type":"object","additionalProperties":{"type":"string"},"description":"queued started resumed development checking testing review rework pr_opened paused merged stopped"});
            } else if key == "enabled" {
                props[key]=json!({"type":"boolean"});
            } else if key == "poll_seconds" || key == "max_open" {
                props[key]=if key=="poll_seconds" {json!({"type":"integer","minimum":30,"maximum":86400})} else {json!({"type":"integer","minimum":1,"maximum":100})};
            } else if key == "return_limit" {
                props[key] = json!({"type":"integer","minimum":1,"maximum":100,"description":"Pause for owner clarification on this many returns since the last owner message. Defaults to 3 on start."});
            } else if key == "recheck" {
                props[key] = json!({"type":"boolean","description":"Explicitly adopt a new project check before resuming an unpublished manual review. Reruns the script and reviews on the saved tree."});
            } else if key == "adaptive_recovery" {
                props[key] = json!({"type":"boolean","description":"Let the lead change strategy and invite a read-only specialist once before a pause. Enabled for new tasks."});
            } else if key == "spec" {
                props[key] = json!({"type":"object","required":["goal","scope"],"additionalProperties":true});
            } else if key == "roles" {
                props[key] = json!({"type":"object","additionalProperties":{"type":"string"}});
            } else {
                props[key] = json!({"type":if key=="rev"||key=="after"{"integer"}else{"string"}});
            }
        }
        tools.push(json!({"name":format!("factory_{name}"),"description":description,
            "inputSchema":{"type":"object","properties":props,"required":keys,"additionalProperties":false}}));
    }
    V::Array(tools)
}
pub fn dispatch(f: &Factory, action: &str, b: &V) -> Result<V> {
    let all = tools();
    let spec = list(&all)?
        .iter()
        .find(|t| t["name"] == format!("factory_{action}"))
        .context("Нет такой команды")?;
    server::validate(b, &spec["inputSchema"])?;
    match action {
        "list" => list_all(f),
        "enqueue" => intake::enqueue(f,b),
        "events" => intake::events(f,b),
        "adapter" => intake::configure(f,b),
        "queue" => queue::change(f,b),
        "prepare" => specification::prepare(f,b),
        "doctor" => doctor::inspect(&f.root, b),
        "observe" => observation::record(f, b),
        "status" => status(f, text(&b["job"])?),
        "clone" => clone(f, b),
        "update" => update(f, b),
        _ => submit(f, action, b),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_accepts_only_boolean_recheck() -> Result<()> {
        let all = tools();
        let resume = list(&all)?.iter().find(|t| t["name"] == "factory_resume").unwrap();
        let schema = &resume["inputSchema"];
        server::validate(&json!({"job":"j","rev":1,"recheck":true}), schema)?;
        assert!(server::validate(&json!({"job":"j","rev":1,"recheck":"yes"}), schema).is_err());
        Ok(())
    }

    #[test]
    fn policy_rejects_invalid_exclusions() {
        let mut p = Policy {
            repository: "owner/repo".into(),
            base: "main".into(),
            paths: vec!["src/".into()],
            check: vec!["/bin/true".into()],
            git_auth: false,
            merge: None,
            protected: vec![],
            max_iterations: None,
            check_inputs: vec![],
            fix_checks: BTreeMap::new(),
            budget: None,
            exclude: vec!["src/private/".into(), "src/local.rs".into()],
        };
        assert!(validate_policy(&p).is_ok());
        for rule in [
            "",
            "/",
            ".",
            "./",
            "/src/private",
            "../private",
            "src/../private",
            "src/./private",
            "src/.",
            "src/./",
            "src//private",
            "src/private//",
        ] {
            p.exclude = vec![rule.into()];
            assert!(validate_policy(&p).is_err(), "{rule:?}");
        }
        p.exclude.clear();
        assert!(validate_policy(&p).is_ok());
    }

    #[test]
    fn clone_keeps_roles_and_independence() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE dev_teams(id TEXT PRIMARY KEY, doc BLOB);
             CREATE TABLE dev_jobs(id TEXT PRIMARY KEY, team TEXT, rev INTEGER, state TEXT, doc BLOB);",
        )
        .unwrap();
        let source = Team {
            id: "source".into(),
            repository: "owner/repo".into(),
            base: "main".into(),
            model: json!({"client":"http","model":"m"}),
            prompt: "секрет".into(),
            source: json!({"name":"a","id":"b","revision":1,"purpose":"p"}),
            title: "Оригинал".into(),
            setups: Default::default(),
            roles: BTreeMap::from([
                ("lead".into(), "ведёт".into()),
                ("developer".into(), "пишет".into()),
                ("tester".into(), "проверяет".into()),
                ("critic".into(), "критикует".into()),
                ("security".into(), "проверяет безопасность".into()),
            ]),
        };
        db.execute(
            "INSERT INTO dev_teams VALUES(?,?)",
            params![source.id, serde_json::to_vec(&source).unwrap()],
        )
        .unwrap();
        let mut p = Policy {
            repository: "Owner/Repo.git".into(),
            base: "main".into(),
            paths: vec!["src/".into()],
            check: vec!["/bin/true".into()],
            git_auth: false,
            merge: None,
            protected: vec![],
            max_iterations: None,
            check_inputs: vec![],
            fix_checks: BTreeMap::new(),
            budget: None,
            exclude: vec![],
        };
        assert!(clone_team(&db, "source", &p).is_err());
        p.repository = "owner/another".into();
        let copy = clone_team(&db, "source", &p).unwrap();
        assert!(clone_team(&db, "source", &p).is_err());
        assert_ne!(copy.id, source.id);
        assert!(copy.title.contains("копия"));
        assert_ne!(copy.title, source.title);
        assert_eq!(copy.repository, p.repository);
        assert_eq!(copy.base, source.base);
        assert_eq!(copy.model, source.model);
        assert_eq!(copy.source, source.source);
        assert_eq!(copy.prompt, source.prompt);
        assert_eq!(copy.roles, source.roles);
        assert_eq!(copy.roles.len(), 5);
        let jobs: i64 = db
            .query_row(
                "SELECT COUNT(*) FROM dev_jobs WHERE team=?",
                [&copy.id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(jobs, 0);
        let original = team(&db, "source").unwrap();
        assert_eq!(original.id, "source");
        assert_eq!(original.title, "Оригинал");
        assert_eq!(original.roles, source.roles);
        assert_eq!(original.model, source.model);
        assert_eq!(original.prompt, source.prompt);
    }
    fn seed_team() -> (Connection, Team) {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE dev_teams(id TEXT PRIMARY KEY, doc BLOB);
             CREATE TABLE dev_jobs(id TEXT PRIMARY KEY, team TEXT, rev INTEGER, state TEXT, doc BLOB);",
        )
        .unwrap();
        let source = Team {
            id: "source".into(),
            repository: "owner/repo".into(),
            base: "main".into(),
            model: json!({"client":"http","model":"m"}),
            prompt: "секрет".into(),
            source: json!({"name":"a","id":"b","revision":1,"purpose":"p"}),
            title: "Оригинал".into(),
            setups: Default::default(),
            roles: BTreeMap::from([
                ("lead".into(), "ведёт".into()),
                ("developer".into(), "пишет".into()),
                ("tester".into(), "проверяет".into()),
                ("critic".into(), "критикует".into()),
            ]),
        };
        db.execute(
            "INSERT INTO dev_teams VALUES(?,?)",
            params![source.id, serde_json::to_vec(&source).unwrap()],
        )
        .unwrap();
        (db, source)
    }
    fn roles4() -> BTreeMap<String, String> {
        BTreeMap::from([
            ("lead".into(), "ведёт".into()),
            ("developer".into(), "пишет".into()),
            ("tester".into(), "проверяет".into()),
            ("critic".into(), "критикует".into()),
        ])
    }
    #[test]
    fn both_open_job_indexes_allow_parallel_jobs_after_migration() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let (db, t) = seed_team();
        let p = Policy {
            repository: t.repository.clone(),
            base: t.base.clone(),
            paths: vec!["src/".into()],
            check: vec!["/bin/true".into()],
            git_auth: false,
            merge: None,
            protected: vec![],
            max_iterations: None,
            check_inputs: vec![],
            fix_checks: BTreeMap::new(),
            budget: None,
            exclude: vec![],
        };
        let legacy_index = "CREATE UNIQUE INDEX IF NOT EXISTS one_active_job
            ON dev_jobs(team) WHERE state NOT IN ('merged','stopped')";
        db.execute_batch(legacy_index)?;
        let unrelated_index =
            "CREATE UNIQUE INDEX one_archived_job ON dev_jobs(team) WHERE state='archived'";
        db.execute_batch(unrelated_index)?;
        // Старая запись должна существовать до первого вызова миграции.
        let mut legacy = Job::new(&f, &t, &p, "Обычная задача".into())?;
        legacy.rev = 1;
        let mut legacy_doc = serde_json::to_value(&legacy)?;
        for key in ["project", "resources", "updated_base"] {
            legacy_doc.as_object_mut().unwrap().remove(key);
        }
        db.execute(
            "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES(?,?,?,?,?)",
            params![
                legacy.id,
                legacy.team,
                legacy.rev,
                legacy.state,
                serde_json::to_vec(&legacy_doc)?
            ],
        )?;
        let mut first = Job::pinned(&f, &t, &p, Some("first".into()), "Первая".into())?;
        let mut second = Job::pinned(&f, &t, &p, Some("second".into()), "Вторая".into())?;
        let tx = engine::transaction(&db)?;
        first
            .save(&tx)
            .context("Миграция индекса при запуске первого проекта")?;
        tx.commit()?;
        second
            .save(&db)
            .context("Запуск второго независимого проекта")?;
        // Индекс из промежуточной версии, где разные проекты уже разрешены.
        db.execute_batch(
            "CREATE UNIQUE INDEX dev_active ON dev_jobs(
            team, COALESCE(json_extract(CAST(doc AS TEXT), '$.project'), '')
        ) WHERE state NOT IN ('merged','stopped')",
        )?;
        first.state = "paused".into();
        first.save(&db)?;
        let mut duplicate = Job::pinned(&f, &t, &p, Some("first".into()), "Повтор".into())?;
        duplicate.save(&db)?;
        assert_ne!(
            projects::workspace_id(&first),
            projects::workspace_id(&duplicate)
        );
        let mut another_legacy = Job::new(&f, &t, &p, "Повтор без проекта".into())?;
        another_legacy.save(&db)?;
        first.state = "running".into();
        first.save(&db)?;
        db.execute_batch(legacy_index)?;
        let active: i64 = db.query_row(
            "SELECT count(*) FROM dev_jobs WHERE team=? AND state='running'",
            [&t.id],
            |row| row.get(0),
        )?;
        assert_eq!(active, 5);
        let saved: Vec<u8> =
            db.query_row("SELECT doc FROM dev_jobs WHERE id=?", [&second.id], |row| {
                row.get(0)
            })?;
        let restored: Job = serde_json::from_slice(&saved)?;
        assert_eq!(restored.project.as_deref(), Some("second"));
        let unrelated_sql: String = db.query_row(
            "SELECT sql FROM sqlite_master WHERE type='index' AND name='one_archived_job'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(unrelated_sql, unrelated_index);
        assert_eq!(restored.rev, 1);
        assert_eq!(restored.state, "running");
        Ok(())
    }
    #[test]
    fn update_team_in_place() {
        let (db, source) = seed_team();
        let mut roles = roles4();
        roles.insert("security".into(), "проверяет безопасность".into());
        let updated = update_team(&db, "source", "Новое название", roles).unwrap();
        assert_eq!(updated.id, source.id);
        assert_eq!(updated.title, "Новое название");
        assert_eq!(updated.repository, source.repository);
        assert_eq!(updated.base, source.base);
        assert_eq!(updated.model, source.model);
        assert_eq!(updated.source, source.source);
        assert_eq!(updated.prompt, source.prompt);
        assert_eq!(updated.roles.len(), 5);
        let saved = team(&db, "source").unwrap();
        assert_eq!(saved.title, "Новое название");
        assert_eq!(saved.roles["lead"], "ведёт");
        assert_eq!(saved.roles["security"], "проверяет безопасность");
        assert_eq!(saved.model, source.model);
    }
    #[test]
    fn update_team_rejects_open_or_paused_job() {
        let (db, _) = seed_team();
        for state in ["running", "paused"] {
            db.execute(
                "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES(?,?,?,?,?)",
                params![format!("job_{state}"), "source", 1, state, b"{}"],
            )
            .unwrap();
            let err = match update_team(&db, "source", "Название", roles4()) {
                Ok(_) => "ожидалась ошибка".to_string(),
                Err(e) => e.to_string(),
            };
            assert!(
                err.contains("открытая или приостановленная"),
                "{state}: {err}"
            );
            db.execute("DELETE FROM dev_jobs", []).unwrap();
        }
        db.execute(
            "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES('j','source',1,'merged',?)",
            params![b"{}"],
        )
        .unwrap();
        update_team(&db, "source", "После merge", roles4()).unwrap();
        let saved = team(&db, "source").unwrap();
        assert_eq!(saved.title, "После merge");
    }
    #[test]
    fn update_team_rejects_bad_input_and_keeps_data() {
        let (db, _) = seed_team();
        let mut many = roles4();
        for i in 0..7 {
            many.insert(format!("extra{i}"), "роль".into());
        }
        assert!(many.len() > 10);
        assert!(update_team(&db, "source", "Название", many).is_err());
        assert!(update_team(&db, "source", "   ", roles4()).is_err());
        let mut empty = roles4();
        empty.insert("developer".into(), " ".into());
        assert!(update_team(&db, "source", "Название", empty).is_err());
        let mut bad = roles4();
        bad.insert("Bad Key!".into(), "роль".into());
        assert!(update_team(&db, "source", "Название", bad).is_err());
        let saved = team(&db, "source").unwrap();
        assert_eq!(saved.title, "Оригинал");
        assert_eq!(saved.roles.len(), 4);
        assert_eq!(saved.model, json!({"client":"http","model":"m"}));
    }
}
