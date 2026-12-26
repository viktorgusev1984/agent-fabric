//! JSON-RPC over stdio. The owner approves changes through the local UI or CLI.
use super::*;
use std::io::BufRead;
#[derive(Clone, Copy, Default)]
struct Access<'a> {
    goal: Option<&'a str>,
    allow_stop: bool,
    development: bool,
}
fn tools(access: Access<'_>) -> V {
    if access.development {
        return development::tools();
    }
    if access.goal.is_some() {
        let empty = json!({"type":"object","properties":{},"additionalProperties":false});
        let mut tools = json!([
            {"name":"goal_status","description":"Read the assigned run, deadline, allowed source IDs and current question. No arguments.","inputSchema":empty},
            {"name":"goal_suggest","description":"Suggest one of the source IDs for this question. once is a recommendation for this decision; always drafts a future rule. Neither authorizes or runs anything.","inputSchema":{
                "type":"object","additionalProperties":false,"properties":{"question":{"type":"string"},"choice":{"type":"string"},"kind":{"type":"string","enum":["once","always"]}},"required":["question","choice","kind"]}}
        ]);
        if access.allow_stop {
            tools.as_array_mut().unwrap().push(json!({"name":"goal_stop","description":"Stop the assigned run at its next action boundary. Only when explicitly requested.","inputSchema":empty}));
        }
        return tools;
    }
    let mut start = server::submission();
    let properties = start["properties"].as_object_mut().unwrap();
    properties.remove("base");
    properties.insert("event_key".into(), json!({"type":"string","minLength":1}));
    start["required"] = json!(["event_key"]);
    let id = json!({"type":"object","properties":{"run_id":{"type":"string"}},"required":["run_id"],"additionalProperties":false});
    json!([
 {"name":"agent_status","description":"Active weekly-report version and up to ten latest runs","inputSchema":{"type":"object","properties":{},"additionalProperties":false}},
 {"name":"start_report","description":"Run weekly-report with one example OR inline snapshot. Reuse event_key for retries.","inputSchema":start},
 {"name":"goal_status","description":"Read goal outcome and budget, without inputs or decision credentials","inputSchema":id},
 {"name":"report_status","description":"Get progress and aggregate metrics","inputSchema":id},
 {"name":"retry_delivery","description":"Retry only unconfirmed local deliveries","inputSchema":id}])
}
pub(crate) fn report_status(f: &Factory, id: &str) -> Result<V> {
    call(
        f,
        &json!({"name":"report_status","arguments":{"run_id":id}}),
        Access::default(),
    )
}
fn call(f: &Factory, p: &V, access: Access<'_>) -> Result<V> {
    let name = text(&p["name"])?;
    let spec = tools(access);
    let tool = list(&spec)?
        .iter()
        .find(|t| t["name"] == name)
        .context("Нет такого инструмента")?;
    let empty = json!({});
    let b = p.get("arguments").unwrap_or(&empty);
    server::validate(b, &tool["inputSchema"])?;
    if access.development {
        return development::dispatch(f, name.trim_start_matches("factory_"), b);
    }
    if let Some(id) = access.goal {
        // Do not forward source descriptions, the token or the goal body.
        let d = match name {
            "goal_status" => goals::history(f, Some(id))?,
            "goal_stop" => goals::stop(f, id, "mcp")?,
            "goal_suggest" => return goals::suggest(f, id, b, "mcp"),
            _ => bail!("Недоступно для этой цели"),
        };
        let mut status = fields(
            &d,
            &[
                "id",
                "status",
                "code",
                "agent",
                "version",
                "mode",
                "spent",
                "deadline",
                "targets",
                "stop_requested",
            ],
        );
        if let Some(options) = d["question"]["options"].as_array() {
            status["question"] = d["question"]["id"].clone();
            status["choices"] = json!(options.iter().map(|o| &o["id"]).collect::<Vec<_>>());
        }
        return Ok(status);
    }
    let r = match name {
        "agent_status" => {
            let state = f.state()?;
            let recent = list(&state["runs"])?
                .iter()
                .take(10)
                .map(|r| fields(r, &["id", "status"]))
                .collect::<Vec<_>>();
            let m = list(&state["releases"])?
                .iter()
                .find(|v| v["version"] == state["active"])
                .context("Нет выпуска")?;
            return Ok(
                json!({"version":state["active"],"exclude_bots":m["exclude_bots"],"recent":recent}),
            );
        }
        "goal_status" => {
            return Ok(fields(
                &goals::history(f, Some(text(&b["run_id"])?))?,
                &[
                    "id",
                    "status",
                    "code",
                    "agent",
                    "version",
                    "spent",
                    "deadline",
                    "output_hash",
                ],
            ));
        }
        "start_report" => {
            let key = text(&b["event_key"])?;
            ensure!(!key.trim().is_empty(), "Нужен ключ события");
            f.process(&server::enqueue(f, b, Some(&format!("mcp:{key}")))?, false)?
        }
        "retry_delivery" => {
            let id = text(&b["run_id"])?;
            f.retry(id)?;
            f.process(id, false)?
        }
        _ => engine::load(&f.db()?, text(&b["run_id"])?)?,
    };
    Ok(fields(
        &r,
        &[
            "id",
            "status",
            "step",
            "version",
            "source",
            "metrics",
            "output_hash",
            "deadline",
        ],
    ))
}
fn error(id: &V, code: i32, message: &str) -> V {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn reply(f: &Factory, r: &V, access: Access<'_>) -> Option<V> {
    let id = &r["id"];
    if r["jsonrpc"] != "2.0" || !r["method"].is_string() {
        return Some(error(id, -32600, "Invalid request"));
    }
    r.get("id")?;
    let p = &r["params"];
    let result = match r["method"].as_str()? {
        "initialize" => {
            let versions = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];
            let v = p["protocolVersion"]
                .as_str()
                .filter(|v| versions.contains(v))
                .unwrap_or("2025-11-25");
            json!({"protocolVersion":v,"capabilities":{"tools":{}},"serverInfo":{"name":"Agent Fabric","version":env!("CARGO_PKG_VERSION")}})
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools":tools(access)}),
        "tools/call" => match call(f, p, access) {
            Ok(v) => {
                json!({"content":[{"type":"text","text":v.to_string()}],"structuredContent":v,"isError":false})
            }
            Err(e) => json!({"content":[{"type":"text","text":e.to_string()}],"isError":true}),
        },
        _ => return Some(error(id, -32601, "Method not found")),
    };
    Some(json!({"jsonrpc":"2.0","id":id,"result":result}))
}
pub fn serve(f: &Factory, goal: Option<&str>, allow_stop: bool, development: bool) -> Result<()> {
    let access = Access {
        goal,
        allow_stop,
        development,
    };
    let mut stream = std::io::stdin().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut stream)
            .take((LIMIT + 2049) as u64)
            .read_until(b'\n', &mut line)?
            == 0
        {
            break;
        }
        ensure!(line.len() <= LIMIT + 2048, "Слишком большой запрос");
        let response = match parse(std::str::from_utf8(&line)?) {
            Ok(r) => reply(f, &r, access),
            Err(_) => Some(error(&V::Null, -32700, "Parse error")),
        };
        if let Some(v) = response {
            println!("{v}");
            std::io::stdout().flush()?
        }
    }
    Ok(())
}
