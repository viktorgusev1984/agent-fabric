//! Only the validated operation language runs here. Neither arm has a handle
//! to a factory, recipients, the verifier's expected values or a shell.
use super::*;

pub struct Options {
    pub client: String,
    pub mode: String,
    pub steps: usize,
    pub model_calls: usize,
    pub send: bool,
}

fn runner() -> String {
    hash(&json!([
        digest(include_bytes!("plan.rs")),
        digest(include_bytes!("checks.rs")),
        digest(include_bytes!("harness.rs")),
        digest(include_bytes!("provider.rs")),
        digest(include_bytes!("../Cargo.lock"))
    ]))
}

fn stage(doc: &V, client: &str, mode: &str, path: &Path) -> Result<V> {
    let project = package::stage(doc, client, path, mode)?;
    let mut files = json!({});
    for entry in list(&project["files"])? {
        let rel = text(entry)?;
        files[rel] = json!(digest(fs::read(path.join(rel))?));
    }
    Ok(files)
}

fn arm(doc: &V, suite: &V, opts: &Options) -> Result<V> {
    let dir = tempfile::tempdir()?;
    let files = stage(doc, &opts.client, &opts.mode, &dir.path().join("project"))?;
    evaluate(doc, suite, files)
}

pub fn benchmark(f: &Factory, b: &V) -> Result<V> {
    ensure!(b["send"] == true, "Подтвердите отправку обоим профилям");
    let mut doc = catalog::load(&f.db()?, text(&b["id"])?)?;
    let suite = &b["suite"];
    ensure!(
        plan::validate(&doc["plan"], &doc["source"]["turns"])?,
        "В плане нет шагов llm"
    );
    checks::validate(&doc["plan"], suite)?;
    let cases = list(&suite["cases"])?.len();
    let calls = 2
        * cases
        * list(&doc["plan"]["steps"])?
            .iter()
            .filter(|s| s["op"] == "llm")
            .count();
    ensure!(calls <= 80, "Уменьшите набор до 80 вызовов модели");
    let left = overview::reviewed(&b["left"])?;
    let right = overview::reviewed(&b["right"])?;
    ensure!(left != right, "Выберите разные профили");
    doc["id"] = b["id"].clone();
    let mut results = Vec::new();
    for (label, runtime) in [("A", left), ("B", right)] {
        progress::emit("model", label);
        doc["runtime"] = runtime;
        results.push(evaluate(&doc, suite, V::Null)?);
    }
    Ok(json!({"cases":cases,"results":results}))
}

fn evaluate(doc: &V, suite: &V, files: V) -> Result<V> {
    let start = std::time::Instant::now();
    let before = overview::usage();
    let mut steps = 0;
    let mut calls = 0;
    let mut errors = vec![];
    let mut review = false;
    for (i, case) in list(&suite["cases"])?.iter().enumerate() {
        progress::emit("case", &(i + 1).to_string());
        let output = plan::execute_guarded(&doc["plan"], &case["inputs"], |step, args| {
            steps += 1;
            if step["op"] == "llm" {
                calls += 1;
            }
            plan::perform(step, args, &doc["runtime"], Duration::from_secs(120))
        });
        let result = match output {
            Ok(out) => {
                provider::check(&out["result"])?;
                checks::compare(case, &out["result"])
            }
            Err(_) => json!({"passed":false,"execution_error":true}),
        };
        review |= result["review"] == true;
        if result["passed"] != true {
            progress::emit("mismatch", &(i + 1).to_string());
            errors.push(json!({"case":i+1,"execution_error":result["execution_error"]==true}));
        }
    }
    let mut summary = json!({"id":doc["id"],"errors":errors,"review":review,"files":files,
        "runtime":doc["runtime"],"steps":steps,"model_calls":calls});
    overview::measure(&mut summary, start, before);
    Ok(summary)
}

pub fn experiment(
    f: &Factory,
    id: &str,
    suite: V,
    challenge: Option<V>,
    opts: Options,
) -> Result<V> {
    let db = f.db()?;
    let mut candidate = catalog::load(&db, id)?;
    let name = text(&candidate["name"])?.to_owned();
    let (rev, active) = catalog::head(&db, &name)?;
    ensure!(
        candidate["base"] == rev && active != id,
        "Нужен новый черновик"
    );
    let mut control = catalog::load(&db, &active)?;
    let required: String = db.query_row(
        "SELECT suite_hash FROM agent_activations JOIN agent_checks USING(attempt)
        WHERE name=? AND revision=?",
        params![name, rev],
        |r| r.get(0),
    )?;
    ensure!(
        hash(&suite) == required,
        "Нужен контрольный набор действующего выпуска"
    );
    ensure!(
        checks::inputs(&control["plan"])? == checks::inputs(&candidate["plan"])?
            && checks::model_route(&control["plan"])? == checks::model_route(&candidate["plan"])?,
        "Изменились входы или маршрут данных к модели"
    );
    let mut joined = suite;
    if let Some(extra) = challenge {
        checks::validate(&control["plan"], &extra)?;
        joined["cases"]
            .as_array_mut()
            .context("Нет примеров")?
            .extend(list(&extra["cases"])?.iter().cloned());
    }
    let n = list(&joined["cases"])?.len();
    let (mut steps, mut calls) = (0, 0);
    for doc in [&control, &candidate] {
        catalog::ready(&db, doc, &json!({"send":opts.send}))?;
        checks::validate(&doc["plan"], &joined)?;
        for step in list(&doc["plan"]["steps"])? {
            steps += n;
            if step["op"] == "llm" {
                calls += n;
            }
        }
    }
    ensure!(
        steps <= opts.steps && calls <= opts.model_calls,
        "Недостаточный бюджет эксперимента"
    );
    let installation = harness::installation(&opts.client)?;
    control["id"] = json!(active);
    candidate["id"] = json!(id);
    let left = arm(&control, &joined, &opts)?;
    let right = arm(&candidate, &joined, &opts)?;
    ensure!(
        installation == harness::installation(&opts.client)?,
        "Изменился клиент"
    );
    let eligible = list(&right["errors"])?.is_empty();
    let fixed = list(&left["errors"])?
        .iter()
        .filter(|err| {
            !right["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["case"] == err["case"])
        })
        .count();
    let report = json!({"schema":1,"created":now(),"name":name,"base":rev,"client":installation,
        "runner":runner(),"mode":opts.mode,"control":left,"candidate":right,
        "required_suite":required,"suite":hash(&joined),"cases":n,"fixed":fixed,
        "steps_saved":left["steps"].as_i64().unwrap()-right["steps"].as_i64().unwrap(),
        "budget":{"steps":opts.steps,"model_calls":opts.model_calls},"eligible":eligible});
    let key = hash(&report);
    let tx = engine::transaction(&db)?;
    ensure!(
        catalog::head(&tx, &name)? == (rev, active),
        "Контрольная версия изменилась"
    );
    tx.execute(
        "INSERT INTO experiments VALUES(?,?,?)",
        params![key, id, serde_json::to_vec(&report)?],
    )?;
    tx.commit()?;
    let mut out = report;
    out["id"] = json!(key);
    Ok(out)
}

fn load(db: &Connection, id: &str) -> Result<V> {
    let bytes: Vec<u8> =
        db.query_row("SELECT manifest FROM experiments WHERE id=?", [id], |r| {
            r.get(0)
        })?;
    ensure!(digest(&bytes) == id, "Повреждён манифест");
    Ok(serde_json::from_slice(&bytes)?)
}
fn unchanged(report: &V) -> Result<()> {
    ensure!(
        report["runner"] == runner()
            && report["client"]
                == harness::installation(text(&report["client"]["profile"]["client"])?)?,
        "Изменился исполнитель или клиент"
    );
    Ok(())
}
pub fn admit(db: &Connection, id: &str, proof: &V) -> Result<()> {
    let key: Option<String> = db
        .query_row(
            "SELECT id FROM experiments WHERE candidate=? ORDER BY rowid DESC LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(key) = key {
        let report = load(db, &key)?;
        unchanged(&report)?;
        ensure!(
            report["eligible"] == true
                && report["suite"] == proof["suite"]
                && report["candidate"]["id"] == id,
            "Регрессия или другой набор проверок"
        );
    }
    Ok(())
}

pub fn extension(f: &Factory, id: &str, out: Option<PathBuf>) -> Result<V> {
    let db = f.db()?;
    let report = load(&db, id)?;
    if let Some(out) = out {
        let tx = engine::transaction(&db)?;
        unchanged(&report)?;
        let active = catalog::head(&tx, text(&report["name"])?)?.1;
        let arm = if report["control"]["id"] == active {
            &report["control"]
        } else {
            ensure!(
                report["eligible"] == true && report["candidate"]["id"] == active,
                "Сначала выпустите проверенную версию"
            );
            &report["candidate"]
        };
        let mut doc = catalog::load(&tx, &active)?;
        doc["id"] = json!(active);
        let client = text(&report["client"]["profile"]["client"])?;
        let mode = text(&report["mode"])?;
        let tmp = tempfile::tempdir()?;
        ensure!(
            stage(&doc, client, mode, &tmp.path().join("project"))? == arm["files"],
            "Шаблон расширения изменился"
        );
        ensure!(
            stage(&doc, client, mode, &out)? == arm["files"],
            "Расширение изменилось"
        );
        tx.commit()?;
        return Ok(fields(arm, &["id", "files"]));
    }
    Ok(report)
}
