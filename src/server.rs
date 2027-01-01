use super::*;
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};

static SCHEMA: std::sync::LazyLock<V> =
    std::sync::LazyLock::new(|| parse(include_str!("openapi.json")).expect("OpenAPI"));
fn matches_schema(v: &V, s: &V) -> bool {
    if let Some(alts) = s["anyOf"].as_array() {
        return alts.iter().any(|a| matches_schema(v, a));
    }
    if let Some(variants) = s["enum"].as_array() {
        return variants.contains(v);
    }
    match s["type"].as_str() {
        Some("array") => v.as_array().is_some_and(|items| items.iter().all(|x|matches_schema(x,&s["items"]))),
        Some("object") => v.is_object(),
        Some("integer") => v.is_i64(),
        Some("boolean") => v.is_boolean(),
        Some("string") => v.is_string(),
        Some("null") => v.is_null(),
        _ => false,
    }
}
pub fn validate(b: &V, s: &V) -> Result<()> {
    if !b.as_object().is_some_and(|o| {
        o.iter()
            .all(|(k, v)| matches_schema(v, &s["properties"][k]))
    }) || s["required"]
        .as_array()
        .is_some_and(|keys| keys.iter().any(|k| b.get(k.as_str().unwrap()).is_none()))
    {
        return Err(Status(422, "Проверьте поля и формат JSON").into());
    }
    Ok(())
}
pub fn submission() -> V {
    SCHEMA["components"]["schemas"]["Submission"].clone()
}
pub fn enqueue(f: &Factory, b: &V, key: Option<&str>) -> Result<String> {
    ensure!(
        b["example"].is_null() != b["payload"].is_null(),
        "Укажите один источник данных"
    );
    let example;
    let p = if let Some(s) = b["example"].as_str() {
        example = releases::example(s)?;
        &example
    } else {
        &b["payload"]
    };
    f.enqueue(
        p,
        b["mode"].as_str().unwrap_or("ask"),
        b["header"].as_str(),
        key,
        b["base"].as_i64(),
    )
}
fn attachment(name: String, mime: &'static str, data: Vec<u8>) -> Response {
    (
        [
            ("content-type", mime.to_string()),
            (
                "content-disposition",
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        data,
    )
        .into_response()
}
fn get(f: &Factory, path: &[&str]) -> Result<Response> {
    let asset =
        |mime: &'static str, data: &'static str| ([("content-type", mime)], data).into_response();
    let data = match path {
        [""] => {
            return Ok(asset(
                "text/html; charset=utf-8",
                include_str!("../web/index.html"),
            ));
        }
        ["analytics.css"] => return Ok(asset("text/css", include_str!("../web/analytics.css"))),
        #[cfg(web_assets)]
        ["metrics.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/metrics.js"),
            ));
        }
        #[cfg(web_assets)]
        ["analytics.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/analytics.js"),
            ));
        }
        ["opportunities"] => {
            return Ok(asset(
                "text/html; charset=utf-8",
                include_str!("../web/opportunities.html"),
            ));
        }
        #[cfg(web_assets)]
        ["opportunities.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/opportunities.js"),
            ));
        }
        #[cfg(web_assets)]
        ["repeats.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/repeats.js"),
            ));
        }
        #[cfg(web_assets)]
        ["specialization.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/specialization.js"),
            ));
        }
        #[cfg(web_assets)]
        ["planning.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/planning.js"),
            ));
        }
        #[cfg(web_assets)]
        ["controls.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/controls.js"),
            ));
        }
        #[cfg(web_assets)]
        ["regression.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/regression.js"),
            ));
        }
        #[cfg(web_assets)]
        ["shadow.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/shadow.js"),
            ));
        }
        #[cfg(web_assets)]
        ["payback.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/payback.js"),
            ));
        }
        ["factories"] => {
            return Ok(asset(
                "text/html; charset=utf-8",
                include_str!("../web/factories.html"),
            ));
        }
        #[cfg(web_assets)]
        ["factories.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/factories.js"),
            ));
        }
        #[cfg(web_assets)]
        ["timeline.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/timeline.js"),
            ));
        }
        ["agents"] => {
            return Ok(asset(
                "text/html; charset=utf-8",
                include_str!("../web/agents.html"),
            ));
        }
        ["app.css"] => return Ok(asset("text/css", include_str!("../web/app.css"))),
        #[cfg(web_assets)]
        ["app.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/app.js"),
            ));
        }
        #[cfg(web_assets)]
        ["graph.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/graph.js"),
            ));
        }
        #[cfg(web_assets)]
        ["agents.js"] => {
            return Ok(asset(
                "text/javascript; charset=utf-8",
                include_str!("../dist/agents.js"),
            ));
        }
        ["openapi.json"] => return Ok(asset("application/json", include_str!("openapi.json"))),
        ["api", "factories"] => development::list_all(f)?,
        ["api", "factories", team, "analytics"] => development::analytics::read(f, team, false)?,
        ["api", "factories", job, "live"] => development::snapshot(f, job, true)?,
        ["api", "factories", job, "usage"] => development::analytics::read(f, job, true)?,
        ["api", "factories", id] => development::status(f, id)?,
        ["api", "state"] => f.state()?,
        ["api", "examples", n @ ("gitlab" | "s3" | "empty")] => {
            return Ok(attachment(
                format!("{n}.json"),
                "application/json",
                serde_json::to_vec(&releases::example(n)?)?,
            ));
        }
        ["api", "examples", "cli", "session"] => {
            return Ok(attachment(
                "cli-session.json".into(),
                "application/json",
                include_bytes!("../examples/cli-session.json").to_vec(),
            ));
        }
        ["api", "runs", id, "task"] => {
            return Ok(attachment(
                format!("task-{id}.json"),
                "application/json",
                serde_json::to_vec(&f.capture(id)?)?,
            ));
        }
        ["api", "runs", id, "report"] => {
            return Ok(attachment(
                format!("weekly-{id}.xlsx"),
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                f.report(id)?,
            ));
        }
        ["api", "agents"] => catalog::handle(f, "list", "", &V::Null)?,
        ["api", "agents", "factory-map"] => overview::map(f, None)?,
        ["api", "agents", "factory-map", id] => overview::map(f, Some(id))?,
        ["api", "agents", "progress", id] => progress::read(id),
        ["api", "agents", "history"] => history::index()?,
        ["api", "agents", "history", id] => history::inspect(id)?,
        ["api", "agents", "clients"] => harness::clients()?,
        ["api", "agents", "triggers"] => goals::triggers::show(f, None)?,
        ["api", "agents", "triggers", id] => goals::triggers::show(f, Some(id))?,
        ["api", "agents", "goals"] => goals::history(f, None)?,
        ["api", "agents", "goals", id] => goals::history(f, Some(id))?,
        ["api", "agents", id] => catalog::handle(f, "show", id, &V::Null)?,
        _ => return Err(absent("Страница не найдена")),
    };
    Ok(Json(data).into_response())
}
fn post(f: &Factory, path: &[&str], b: &V, key: Option<String>) -> Result<V> {
    if let ["api", "factories", "queue"] = path {
        return development::queue::change(f, b);
    }
    if let ["api", "factories", "emergency"] = path {
        return development::emergency::change(f, b);
    }
    if let ["api", "factories", "decision"] = path {
        return development::specification::record(f,b);
    }
    if let ["api", "factories", action] = path {
        return development::dispatch(f, action, b);
    }
    let schema = match path {
        ["api", "runs"] => "Submission",
        ["api", "runs", _, "decision"] => "Decision",
        ["api", "runs", id, "retry"] => {
            f.retry(id)?;
            return Ok(json!({"id":id}));
        }
        ["api", "runs", id, "replay"] => return Ok(json!({"id":f.replay(id)?})),
        ["api", "learning", "preview"] => "Training",
        ["api", "learning", "apply"] => "Approval",
        ["api", "releases"] => "Revision",
        ["api", "releases", _, "activate"] => "Base",
        ["api", "agents", "benchmark"] => "Benchmark",
        ["api", "agents", "probe"] => "Probe",
        ["api", "agents", "discuss"] => "Discuss",
        ["api", "agents", "preview"] => "Preview",
        ["api", "agents", "draft"] => "Draft",
        ["api", "agents", "triggers"] => "CreateTrigger",
        ["api", "agents", "triggers", _, "pause" | "resume"] => "TriggerAction",
        ["api", "agents", "artifacts"] => "PublishArtifact",
        ["api", "agents", "goals", _, "answer"] => "TriggerAnswer",
        ["api", "agents", "goals"] => "Goal",
        ["api", "agents", "goals", _, "recover"] => "RecoverGoal",
        ["api", "agents", "goals", _, "stop"] => "StopGoal",
        ["api", "agents", "goals", _, "suggest"] => "SuggestGoal",
        ["api", "agents", "goals", _, "review"] => "ReviewGoal",
        ["api", "agents", "invoke"] => "Invoke",
        ["api", "agents", _, "trial"] => "Trial",
        ["api", "agents", _, "verify"] => "Verify",
        ["api", "agents", _, "rollback"] => "Rollback",
        ["api", "agents", _, "publish"] => "Publish",
        _ => return Err(absent("Команда не найдена")),
    };
    validate(b, &SCHEMA["components"]["schemas"][schema])?;
    match path {
        ["api", "runs"] => Ok(json!({"id":enqueue(f,b,key.as_deref())?})),
        ["api", "runs", id, "decision"] => f.decide(id, text(&b["action"])?),
        ["api", "learning", _] => learning::learn(
            f,
            text(&b["session"])?,
            b["turns"].as_str(),
            b.get("sample").filter(|s| !s.is_null()),
            b["approval"].as_str(),
        ),
        ["api", "releases", ..] => {
            let manifest = if path.len() == 2 {
                releases::candidate(b["exclude_bots"] == true, text(&b["header"])?)?
            } else {
                engine::release(&f.db()?, path[2].parse()?)?
            };
            Ok(
                json!({"version":f.revise(b["base"].as_i64().unwrap(),&manifest,"Решение владельца")?}),
            )
        }
        ["api", "agents", "triggers"] => goals::triggers::create(
            f,
            &b["trigger"],
            b["allow_choice"] == true,
            b["allow_steps"].as_str(),
        ),
        [
            "api",
            "agents",
            "triggers",
            id,
            action @ ("pause" | "resume"),
        ] => goals::triggers::pause(f, id, *action == "pause"),
        ["api", "agents", "artifacts"] => goals::triggers::publish(f, b),
        ["api", "agents", "goals", id, "answer"] => goals::triggers::answer(f, id, b),
        ["api", "agents", "goals"] => goals::start(f, b, key.as_deref()),
        ["api", "agents", "goals", id, "stop"] => goals::stop(f, id, "owner"),
        ["api", "agents", "goals", id, "suggest"] => goals::suggest(f, id, b, "owner"),
        ["api", "agents", "goals", id, "review"] => goals::review(f, id, b),
        ["api", "agents", "goals", id, "recover"] => {
            goals::recover(f, id, b["send"] == true, b["target"].as_str())
        }
        ["api", "agents", "benchmark"] => lab::benchmark(f, b),
        ["api", "agents", "probe"] => overview::probe(b),
        ["api", "agents", "discuss"] => overview::discuss(b),
        ["api", "agents", action @ ("preview" | "draft")] if b["history"].is_string() => {
            ensure!(b["session"] == "", "Выберите один источник сессии");
            let mut selected = b.clone();
            selected["session"] = history::open(text(&b["history"])?, b["replies"] == true)?.into();
            catalog::handle(f, action, "", &selected)
        }
        ["api", "agents", action] => catalog::handle(f, action, "", b),
        ["api", "agents", id, action] => catalog::handle(f, action, id, b),
        _ => Err(absent("Команда не найдена")),
    }
}
fn header<'a>(h: &'a HeaderMap, name: &str) -> &'a str {
    h.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
}
async fn route(f: Factory, r: Request) -> Result<Response> {
    let h = r.headers();
    let host = header(h, "host");
    if !re!(r"^(localhost|127\.0\.0\.1)(:[0-9]{1,5})?$").is_match(host)
        || h.contains_key("origin")
            && (h.get_all("origin").iter().count() != 1
                || header(h, "origin") != format!("http://{host}"))
    {
        return Err(Status(403, "Только запросы из локальной консоли").into());
    }
    let path = r.uri().path().to_string();
    if r.method() == "GET" && path == "/api/factories/watch/events" {
        use axum::response::sse::{Event, KeepAlive, Sse};
        use development::activity;
        let changes = development::CHANGES.subscribe();
        let cursor = (r.uri().query() == Some("turns=1"))
            .then(|| header(h, "last-event-id").to_owned());
        let initial = cursor.is_some();
        let state = (changes, cursor, std::collections::VecDeque::new(), initial);
        let stream = futures_util::stream::unfold(state, |(mut rx, mut cursor, mut queue, initial)| async move {
            if queue.is_empty() {
                if !initial {
                    rx.changed().await.ok()?;
                }
                let mut refresh = Event::default().data("refresh");
                if let Some(id) = &mut cursor {
                    if let Some(turns) = activity::turns_after(id) {
                        for (next, data) in turns {
                            queue.push_back(Event::default().event("turn").id(&next).data(&*data));
                            *id = next;
                        }
                    } else {
                        // First connection, restart or expired cursor. Reload the ledger.
                        *id = activity::turn_cursor();
                    }
                    refresh = refresh.id(id.as_str());
                }
                queue.push_back(refresh);
            }
            Some((Ok::<_, std::convert::Infallible>(queue.pop_front()?), (rx, cursor, queue, false)))
        });
        return Ok(Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response());
    }
    let key = if path.trim_start_matches('/') == "api/agents/goals"
        && h.contains_key("idempotency-key")
    {
        ensure!(
            h.get_all("idempotency-key").iter().count() == 1,
            "Некорректный ключ события"
        );
        Some(header(h, "idempotency-key").to_owned())
    } else {
        Some(header(h, "idempotency-key"))
            .filter(|v| !v.is_empty())
            .map(|v| format!("api:{v}"))
    };
    let watch = h
        .get("x-fabric-watch")
        .map(|_| header(h, "x-fabric-watch").to_owned());
    let body = match r.method().as_str() {
        "POST" => {
            if !header(h, "content-type")
                .split(';')
                .next()
                .unwrap()
                .eq_ignore_ascii_case("application/json")
            {
                return Err(Status(415, "Ожидается application/json").into());
            }
            let limit = LIMIT + 2048;
            if !header(h, "content-length")
                .parse::<usize>()
                .is_ok_and(|n| n <= limit)
            {
                return Err(Status(413, "Слишком большой запрос").into());
            }
            Some(
                to_bytes(r.into_body(), limit)
                    .await
                    .map_err(|_| Status(413, "Слишком большой запрос"))?,
            )
        }
        "GET" => None,
        _ => return Err(Status(405, "Метод не поддерживается").into()),
    };
    tokio::task::spawn_blocking(move || {
        let parts = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
        if let Some(raw) = body {
            let b = if raw.is_empty() {
                json!({})
            } else {
                parse(std::str::from_utf8(&raw)?)
                    .map_err(|_| Status(422, "Проверьте формат JSON"))?
            };
            Ok(Json(progress::observe(watch, || post(&f, &parts, &b, key))?).into_response())
        } else {
            get(&f, &parts)
        }
    })
    .await?
}
async fn handle(State(f): State<Factory>, req: Request) -> Response {
    let mut response = route(f, req).await.unwrap_or_else(|e| {
        let code = e.downcast_ref::<Status>().map_or(400, |s| s.0);
        (
            StatusCode::from_u16(code).unwrap(),
            Json(json!({"detail":e.to_string()})),
        )
            .into_response()
    });
    for (k, v) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
        ),
    ] {
        response.headers_mut().insert(k, v.parse().unwrap());
    }
    response
}
pub fn serve(f: Factory, port: u16, demo: bool) -> Result<()> {
    ensure!(
        cfg!(web_assets),
        "Для веб-интерфейса выполните npm ci && npm run build && cargo build --locked"
    );
    let worker = f.worker()?;
    if demo && list(&f.state()?["runs"])?.is_empty() {
        f.enqueue(
            &releases::example("gitlab")?,
            "ask",
            None,
            Some("demo"),
            None,
        )?;
        worker.tick()?;
    }
    tokio::runtime::Runtime::new()?.block_on(async move {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
        eprintln!("http://{}/", listener.local_addr()?);
        if std::env::var_os("FABRIC_DEVELOPMENT_FILE").is_some()
            || std::env::var_os("FABRIC_PROJECTS_FILE").is_some()
        {
            development::worker(f.clone());
        }
        let goals_factory = f.clone();
        std::thread::spawn(move || {
            loop {
                match worker
                    .tick()
                    .and_then(|done| goals::tick(&goals_factory).map(|ran| ran || done))
                {
                    Ok(true) => continue,
                    Ok(false) => (),
                    Err(e) => eprintln!("Ошибка исполнителя — {e}"),
                }
                std::thread::sleep(Duration::from_millis(150))
            }
        });
        axum::serve(listener, Router::new().fallback(handle).with_state(f)).await?;
        Ok(())
    })
}
