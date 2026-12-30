//! Revisioned intake. Suggestions never authorize deployment or agent execution.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    goal: String,
    scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    team: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default)]
    criteria: Vec<String>,
    question: Option<String>,
    dependency: Option<String>,
    architecture: Option<String>,
    contract: Option<Contract>,
    #[serde(default)]
    critical: bool,
    #[serde(default)]
    parts: Vec<Part>,
    #[serde(default)]
    budget: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    inputs: V,
    output: V,
    client: String,
    // Limit reuse to versions explicitly permitted for this data scope.
    #[serde(default)]
    allowed_plans: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    id: String,
    result: String,
    criteria: Vec<String>,
    #[serde(default)]
    after: Vec<String>,
    #[serde(default)]
    mocks: Vec<String>,
}

fn present(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 2048
}
fn validate(s: &Spec) -> Result<()> {
    ensure!(
        present(&s.goal)
            && present(&s.scope)
            && s.team.as_deref().is_none_or(present)
            && s.project.as_deref().is_none_or(present)
            && s.criteria.iter().all(|v| present(v))
            && [&s.question, &s.dependency, &s.architecture]
                .iter()
                .all(|v| v.as_deref().is_none_or(present)),
        "Проверьте цель, область данных и условия продолжения"
    );
    if let Some(c) = &s.contract {
        ensure!(
            c.inputs.is_array()
                && !c.output.is_null()
                && present(&c.client)
                && c.allowed_plans.iter().all(|v| present(v)),
            "Проверьте контракт"
        );
    }
    ensure!(
        s.parts.len() <= 32 && (s.parts.is_empty() || s.budget > 0),
        "Для частей нужен общий бюджет попыток"
    );
    let mut ids = BTreeSet::new();
    for p in &s.parts {
        ensure!(
            present(&p.id)
                && ids.insert(&p.id)
                && present(&p.result)
                && !p.criteria.is_empty()
                && p.criteria.iter().chain(&p.mocks).all(|v| present(v)),
            "Проверьте части и их критерии"
        );
    }
    let mut seen = BTreeSet::new();
    while seen.len() < ids.len() {
        let n = seen.len();
        for p in &s.parts {
            if p.after.iter().all(|id| seen.contains(id)) {
                seen.insert(p.id.clone());
            }
        }
        ensure!(seen.len() > n, "Цикл или неизвестная зависимость");
    }
    Ok(())
}

fn compare(db: &Connection, s: &Spec) -> Result<V> {
    let Some(c) = &s.contract else {
        return Ok(json!([]));
    };
    let mut stmt = db.prepare("SELECT name,revision,plan_id FROM agent_heads ORDER BY name")?;
    let mut rows = stmt.query([])?;
    let mut candidates = vec![];
    while let Some(row) = rows.next()? {
        let id: String = row.get(2)?;
        let d = catalog::load(db, &id)?;
        let p = &d["plan"];
        if p["purpose"] != s.goal && !c.allowed_plans.contains(&id) {
            continue;
        }
        let client = d["runtime"]["client"]
            .as_str()
            .unwrap_or(if d["runtime"].is_null() {
                "local"
            } else {
                "http"
            });
        let mut diff = vec![];
        for (ok, field) in [
            (p["purpose"] == s.goal, "goal"),
            (p["inputs"] == c.inputs, "inputs"),
            (p["output"] == c.output, "output"),
            (client == c.client, "client"),
            (c.allowed_plans.contains(&id), "scope"),
            (catalog::check_model(db, &d).is_ok(), "binding"),
        ] {
            if !ok {
                diff.push(field);
            }
        }
        candidates.push(json!({"agent":row.get::<_,String>(0)?,"revision":row.get::<_,i64>(1)?,"plan":id,"diff":diff}));
    }
    Ok(json!(candidates))
}

const STAGES: [&str; 4] = ["goal", "architecture", "contract", "parts"];
fn fingerprints(s: &Spec) -> V {
    let goal = hash(&json!([
        s.goal,
        s.scope,
        s.team,
        s.project,
        s.criteria,
        s.critical,
        s.question,
        s.dependency
    ]));
    let architecture = hash(&json!([goal, s.architecture]));
    let contract = hash(&json!([architecture, s.contract]));
    let parts = hash(&json!([contract, s.parts, s.budget]));
    json!({"goal":goal,"architecture":architecture,"contract":contract,"parts":parts})
}

fn decide(db: &Connection, s: &Spec, old: &V) -> Result<V> {
    validate(s)?;
    let inputs = fingerprints(s);
    let mut approvals = json!({});
    let mut stale = vec![];
    for key in STAGES {
        if let Some(v) = old["approvals"].get(key) {
            if v == &inputs[key] {
                approvals[key] = v.clone();
            } else {
                stale.push(key);
            }
        }
    }
    let candidates = compare(db, s)?;
    let exact = list(&candidates)?.iter().find(|c| c["diff"] == json!([]));
    let missing_target = s.critical && s.team.is_none() && s.parts.iter().any(|p| p.mocks.is_empty());
    let ready = if s.question.is_some() || s.criteria.is_empty() || missing_target {
        "needs-info"
    } else if s.dependency.is_some() {
        "wait-to-implement"
    } else if s.contract.is_none()
        || (s.critical && (s.architecture.is_none() || s.parts.is_empty() || approvals != inputs))
    {
        "ready-to-spec"
    } else {
        "ready-to-implement"
    };
    let route = if ready != "ready-to-implement" {
        None
    } else if exact.is_some() {
        Some("reuse")
    } else if list(&candidates)?.is_empty() {
        Some("create")
    } else {
        Some("adapt")
    };
    let question = s
        .question
        .as_deref()
        .or_else(|| s.criteria.is_empty().then_some("Как проверить результат?"))
        .or_else(|| missing_target.then_some("Какая фабрика и проект будут выполнять работу?"));
    Ok(
        json!({"spec":s,"inputs":inputs,"approvals":approvals,"stale":stale,"ready":ready,"question":question,"route":route,"candidates":candidates}),
    )
}

// A receipt is evidence reported by the owner, not a release acknowledgement.
// Invalidate a descendant if any of its upstream results change.
fn progress(s: &Spec, v: &mut V, prior: &V, action: &V) -> Result<()> {
    let contract = &v["inputs"]["contract"];
    let mut keys = BTreeMap::new();
    let mut proofs = json!({});
    let mut used = prior["used"].as_u64().unwrap_or(0);
    let mut accepted = false;
    let mut ready = vec![];
    while keys.len() < s.parts.len() {
        let n = keys.len();
        for p in &s.parts {
            if keys.contains_key(&p.id) || !p.after.iter().all(|id| keys.contains_key(id)) {
                continue;
            }
            let parents: Vec<_> = p.after.iter().map(|id| proofs.get(id).cloned()).collect();
            let key = hash(&json!([contract, p, parents]));
            keys.insert(p.id.clone(), key.clone());
            if parents
                .iter()
                .any(|r| r.as_ref().is_none_or(|v| v["passed"] != true))
            {
                continue;
            }
            let prev = &prior["proofs"][&p.id];
            if prev["key"] == key {
                proofs[&p.id] = prev.clone();
            }
            if action["part"] == p.id {
                ensure!(
                    v["ready"] == "ready-to-implement"
                        && used < s.budget
                        && proofs[&p.id]["passed"] != true,
                    "Часть уже принята, бюджет исчерпан или требуется решение"
                );
                let passed = action["passed"]
                    .as_bool()
                    .context("Нужен результат проверки")?;
                let version = text(&action["version"])?;
                let receipt = text(&action["receipt"])?;
                ensure!(
                    present(receipt) && present(version),
                    "Укажите версию и квитанцию"
                );
                used += 1;
                proofs[&p.id] = json!({"key":key,"passed":passed,"version":version,"receipt":receipt,"at":now(),"probe":!p.mocks.is_empty()});
                accepted = true;
            }
            if proofs[&p.id]["passed"] != true {
                ready.push(&p.id);
            }
        }
        ensure!(n < keys.len(), "Цикл зависимостей");
    }
    ensure!(
        action.get("part").is_none() || accepted,
        "Не выполнены зависимости части"
    );
    if used >= s.budget || v["ready"] != "ready-to-implement" {
        ready.clear();
    }
    v["proofs"] = proofs;
    v["used"] = json!(used);
    v["available"] = json!(ready);
    v["remaining"] = json!(s.budget.saturating_sub(used));
    v["delivery_verified"] = json!(false);
    Ok(())
}

fn latest(db: &Connection, id: &str) -> Result<V> {
    let raw: Option<Vec<u8>> = db
        .query_row(
            "SELECT doc FROM dev_specs WHERE id=? ORDER BY rev DESC LIMIT 1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match raw {
        Some(bytes) => serde_json::from_slice(&bytes)?,
        None => V::Null,
    })
}

pub(super) fn prepare(f: &Factory, b: &V) -> Result<V> {
    provider::check(b)?;
    let source = text(&b["source"])?;
    let event = text(&b["event"])?;
    ensure!(
        present(source) && present(event),
        "Нужны источник и ключ события"
    );
    let id = hash(&json!([source, event]));
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let old = latest(&tx, &id)?;
    let rev = old["rev"].as_u64().unwrap_or(0);
    if b.get("spec").is_none() {
        ensure!(rev > 0, "Нет такой задачи");
        return Ok(old);
    }
    let spec: Spec = serde_json::from_value(b["spec"].clone())?;
    if old["spec"] == json!(spec) {
        return Ok(old);
    }
    if b["rev"].as_u64().unwrap_or(0) != rev {
        return Err(conflict("Обновите ревизию постановки"));
    }
    ensure!(old["current"].is_null(), "Закройте текущую попытку");
    ensure!(
        old["spec"]["critical"] != true || spec.critical,
        "Нельзя снять критичность постановки"
    );
    let mut v = decide(&tx, &spec, &old)?;
    progress(&spec, &mut v, &old, &V::Null)?;
    v["source"] = json!(source);
    v["event"] = json!(event);
    v["id"] = json!(id);
    save(&tx, &mut v, rev + 1)?;
    tx.commit()?;
    Ok(v)
}

fn save(db: &Connection, v: &mut V, rev: u64) -> Result<()> {
    v["rev"] = json!(rev);
    v["at"] = json!(now());
    db.execute(
        "INSERT INTO dev_specs(id,rev,doc) VALUES(?,?,?)",
        params![text(&v["id"])?, rev, serde_json::to_vec(v)?],
    )?;
    Ok(())
}

// Separate owner route. Never exposed as an MCP command.
pub(crate) fn record(f: &Factory, b: &V) -> Result<V> {
    provider::check(b)?;
    let id = text(&b["id"])?;
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let mut old = latest(&tx, id)?;
    let rev = old["rev"].as_u64().context("Нет такой постановки")?;
    if b["rev"] != rev {
        return Err(conflict("Обновите ревизию постановки"));
    }
    let s: Spec = serde_json::from_value(old["spec"].clone())?;
    verify_receipt(&tx, &old, b)?;
    if let Some(k) = b.get("stage") {
        let k = text(k)?;
        ensure!(
            exact(b, &["id", "rev", "stage", "input"])
                && STAGES.contains(&k)
                && b["input"] == old["inputs"][k],
            "Проверьте этап и отпечаток"
        );
        ensure!(
            match k {
                "goal" => !s.criteria.is_empty() && s.question.is_none(),
                "architecture" => s.architecture.is_some(),
                "contract" => s.contract.is_some(),
                "parts" => !s.parts.is_empty(),
                _ => false,
            },
            "Этап ещё не определён"
        );
        old["approvals"][k] = b["input"].clone();
    } else {
        ensure!(
            exact(b, &["id", "rev", "part", "version", "passed", "receipt"]),
            "Укажите решение или квитанцию"
        );
    }
    let mut v = decide(&tx, &s, &old)?;
    progress(&s, &mut v, &old, b)?;
    for key in ["id", "source", "event"] {
        v[key] = old[key].clone();
    }
    save(&tx, &mut v, rev + 1)?;
    tx.commit()?;
    Ok(v)
}
// Reserve exactly one attempt in the same transaction as Job::save.
// A probe never reaches a publishing worker, even with owner approvals.
pub(super) fn reserve(db: &Connection, b: &V, j: &mut Job) -> Result<()> {
    let Some(id) = b.get("specification") else {
        ensure!(
            b.get("part").is_none() && b.get("rev").is_none(),
            "Нужен идентификатор постановки"
        );
        return Ok(());
    };
    let id = text(id)?;
    let mut v = latest(db, id)?;
    let rev = v["rev"].as_u64().context("Нет такой постановки")?;
    if b["rev"] != rev {
        return Err(conflict("Обновите ревизию постановки"));
    }
    let part = text(&b["part"])?;
    let s: Spec = serde_json::from_value(v["spec"].clone())?;
    if s.critical || s.team.is_some() || s.project.is_some() {
        ensure!(
            s.team.as_deref().is_none_or(|t| t == j.team) && s.project == j.project,
            "Фабрика или проект отличаются от постановки"
        );
    }
    let decision = decide(db, &s, &v)?;
    ensure!(
        decision["ready"] == "ready-to-implement"
            && decision["route"] != "reuse"
            && v["current"].is_null()
            && list(&v["available"])?.contains(&b["part"]),
        "Часть недоступна или уже есть совместимая версия"
    );
    let p = s
        .parts
        .iter()
        .find(|p| p.id == part)
        .context("Нет такой части")?;
    ensure!(p.mocks.is_empty(), "Пробу с заглушками нельзя публиковать");
    ensure!(text(&b["message"])?.trim() == s.goal, "Цель изменилась");
    let assignment = json!({"goal":s.goal,"scope":s.scope,"criteria":s.criteria,"architecture":s.architecture,"contract":s.contract,"part":p});
    let msg = format!(
        "{}\nСогласованная часть {} (ревизия {}): {}",
        s.goal, id, rev, assignment
    );
    j.messages = vec![message(&json!({"message":msg}))?];
    v["current"] = json!({"part":part,"job":j.id});
    v["available"] = json!([]);
    save(db, &mut v, rev + 1)
}

fn verify_receipt(db: &Connection, old: &V, b: &V) -> Result<()> {
    if let Some(active) = old["current"].as_object() {
        let j = job(db, text(&active["job"])?)?;
        ensure!(
            b["part"] == active["part"]
                && (match j.state.as_str() {
                    "merged" => b["version"] == j.merged,
                    "stopped" => b["passed"] == false && b["version"] == j.id,
                    _ => false,
                }),
            "Дождитесь слияния и укажите SHA или зафиксируйте остановку по ID задачи"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> V {
        json!({"source":"owner","event":"test-1","spec":{
      "goal":"report","scope":"local","criteria":["CSV"],
      "architecture":"offline","contract":{"inputs":[],"output":"text","client":"local"},
      "parts":[{"id":"export","after":["source"],"criteria":["csv"],"result":"table"},
               {"id":"source","after":["probe"],"criteria":["loaded"],"result":"data"},
               {"id":"probe","criteria":["sample"],"mocks":["source","export"],"result":"preview"}],"budget":4}})
    }
    #[test]
    fn revision_scopes_approvals_and_ignores_duplicate_events() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let mut b = example();
        b["spec"]["critical"] = json!(true);
        let mut missing = b.clone();
        missing["event"] = json!("unbound");
        assert_eq!(prepare(&f, &missing)?["ready"], "needs-info");
        b["spec"]["team"] = json!("team-a");
        let mut v = prepare(&f, &b)?;
        assert_eq!(v["ready"], "ready-to-spec");
        assert_eq!(prepare(&f, &b)?, v);
        assert_eq!(v["available"], json!([]));
        for k in STAGES {
            let request = json!({"id":v["id"],"rev":v["rev"],"stage":k,"input":v["inputs"][k]});
            v = record(&f, &request)?;
            assert!(record(&f, &request).is_err());
        }
        assert_eq!(v["ready"], "ready-to-implement");
        b["spec"]["contract"]["output"] = json!("number");
        assert!(prepare(&f, &b).is_err());
        b["rev"] = v["rev"].clone();
        v = prepare(&f, &b)?;
        assert_eq!(v["stale"], json!(["contract", "parts"]));
        assert_eq!(v["approvals"]["goal"], v["inputs"]["goal"]);
        assert_eq!(v["ready"], "ready-to-spec");
        b["spec"]["project"] = json!("second");
        b["rev"] = v["rev"].clone();
        v = prepare(&f, &b)?;
        assert_eq!(v["approvals"], json!({}));
        Ok(())
    }
    #[test]
    fn triage_and_retry_only_unfinished_parts_after_restart() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        for (field, expected) in [
            ("question", "needs-info"),
            ("dependency", "wait-to-implement"),
        ] {
            let mut b = example();
            b["event"] = json!(field);
            b["spec"][field] = json!("ticket-1");
            assert_eq!(prepare(&f, &b)?["ready"], expected);
        }
        let mut b = example();
        b["spec"]["parts"][2]["after"] = json!(["export"]);
        assert!(prepare(&f, &b).is_err());
        let mut v = prepare(&f, &example())?;
        assert_eq!(v["route"], "create");
        let submit = |v: &V, k: &str, passed: bool| {
            record(
                &f,
                &json!({"id":v["id"],"rev":v["rev"],"part":k,"version":"v1","receipt":"result","passed":passed}),
            )
        };
        assert!(submit(&v, "export", true).is_err());
        for (id, passed) in [
            ("probe", true),
            ("source", false),
            ("source", true),
            ("export", true),
        ] {
            assert_eq!(v["available"], json!([id]));
            v = submit(&v, id, passed)?;
            assert_eq!(v["delivery_verified"], false);
            assert!(submit(&v, "probe", true).is_err());
        }
        assert_eq!(v["remaining"], 0);
        assert_eq!(v["proofs"]["probe"]["probe"], true);
        let fresh = Factory::open(dir.path().into())?;
        assert_eq!(
            prepare(&fresh, &json!({"source":"owner","event":"test-1"}))?,
            v
        );
        Ok(())
    }
}
