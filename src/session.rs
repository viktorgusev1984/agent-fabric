//! Projection of a single owner branch. No recorded action is replayed.
use super::*;
use std::io::{BufRead, BufReader};

fn called_name(c: &V) -> Option<&str> {
    let name = c["name"].as_str()?;
    if name == "tool_call"
        && let Some(n) = c["args"]["name"]
            .as_str()
            .filter(|n| n.starts_with("mcp__"))
    {
        return Some(n);
    }
    Some(name)
}

fn rollout_tool(record: &V) -> Option<String> {
    let p = &record["payload"];
    let name = match (record["type"].as_str()?, p["type"].as_str()?) {
        ("response_item", "function_call") => p["name"].as_str()?.to_owned(),
        ("event_msg", "mcp_tool_call_end") => format!(
            "mcp__{}__{}",
            p["invocation"]["server"].as_str()?,
            p["invocation"]["tool"].as_str()?
        ),
        _ => return None,
    };
    (name.starts_with("mcp__") && name.len() <= 100).then_some(name)
}

// Generation never consumes tool observations. Keep the original chain and
// provenance so that inspect() still decides which turns are eligible.
fn compact_record(record: &mut V, replies: bool) {
    if let Some(name) = rollout_tool(record) {
        *record = json!({"type":"response_item","payload":{"type":"function_call","name":name}});
        return;
    }
    if record["type"] == "event_msg" {
        let payload = &record["payload"];
        let keep = match payload["type"].as_str() {
            Some("user_message" | "thread_rolled_back") => true,
            Some("agent_message") => replies,
            Some("item_completed") => {
                let kind = &payload["item"]["type"];
                kind == "UserMessage" || (replies && kind == "AgentMessage")
            }
            _ => false,
        };
        if !keep {
            record["payload"] = V::Null;
        }
        return;
    }
    let Some(row) = record.as_object_mut() else {
        return;
    };
    match row.get("type").and_then(V::as_str) {
        Some(
            "response_item" | "turn_context" | "world_state" | "token_usage_record" | "compacted",
        ) => {
            row.remove("payload");
        }
        Some("system") => {
            row.remove("systemPayload");
        }
        Some("tool_result") => {
            row.remove("toolCallResult");
            row.remove("message");
        }
        Some("tool_call") => {
            if let Some(tool) = row.get_mut("toolCall").and_then(V::as_object_mut) {
                tool.retain(|key, _| key == "kind");
            }
        }
        Some("assistant") => {
            if let Some(msg) = row.get_mut("message").and_then(V::as_object_mut) {
                if !replies {
                    msg.remove("content");
                }
                if let Some(parts) = msg.get_mut("parts").and_then(V::as_array_mut) {
                    parts.retain_mut(|p| {
                        if !p["thought"].is_null() && p["thought"] != false {
                            return false;
                        }
                        if let Some(name) = called_name(&p["functionCall"]) {
                            *p = json!({"functionCall":{"name":name}});
                            return true;
                        }
                        replies && exact(p, &["text"])
                    });
                }
            }
        }
        _ => {}
    }
}

pub fn generation_input(path: PathBuf, replies: bool) -> Result<String> {
    const MAX_FILE: u64 = 64 * 1024 * 1024;
    const MAX_LINE: u64 = 2 * 1024 * 1024;
    use std::os::unix::fs::OpenOptionsExt;
    let input = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(input.metadata()?.is_file(), "Выберите обычный файл");
    let size = input.metadata()?.len();
    if size <= LIMIT as u64 {
        return read_limited(input, LIMIT);
    }
    ensure!(size <= MAX_FILE, "Журнал превышает 64 МиБ");
    let mut reader = BufReader::new(input);
    let mut total = 0;
    let mut line = String::new();
    let mut compact = String::new();
    loop {
        line.clear();
        let n = (&mut reader).take(MAX_LINE + 1).read_line(&mut line)? as u64;
        if n == 0 {
            break;
        }
        total += n;
        ensure!(total <= MAX_FILE, "Журнал превышает 64 МиБ");
        ensure!(
            n <= MAX_LINE,
            "Строка большого журнала JSONL превышает 2 МиБ"
        );
        if line.trim().is_empty() {
            continue;
        }
        let mut record = parse(&line)?;
        compact_record(&mut record, replies);
        compact.push_str(&record.to_string());
        compact.push('\n');
        ensure!(
            compact.len() <= LIMIT,
            "После отбора полей журнал превышает 12 МиБ"
        );
    }
    Ok(compact)
}

#[derive(Default)]
pub struct Turn {
    pub owner: String,
    pub tools: Vec<String>,
    pub replies: Vec<String>,
    pub observations: Vec<(Option<String>, V)>,
}
fn identifier(v: &V) -> Option<&str> {
    v.as_str()
        .filter(|s| (1..=256).contains(&s.chars().count()))
}
fn external(r: &V) -> bool {
    [
        "agentId",
        "agentRunId",
        "externalInputKind",
        "author",
        "backgroundTurn",
    ]
    .iter()
    .any(|&k| !r[k].is_null())
        || r.get("isSidechain").is_some_and(|x| x != false)
}
fn chain(records: &[V]) -> Result<Vec<&V>> {
    let mut nodes = HashMap::new();
    let mut tip = None;
    for r in records {
        let key = identifier(&r["uuid"]).context("Нет uuid")?;
        let parent = r.get("parentUuid").context("Нет parentUuid")?;
        ensure!(
            (parent.is_null() || identifier(parent).is_some_and(|s| nodes.contains_key(s)))
                && nodes.insert(key, r).is_none(),
            "Нарушена цепочка uuid/parentUuid"
        );
        if !external(r) {
            tip = Some(r)
        }
    }
    let mut out = vec![];
    while let Some(r) = tip {
        if r["subtype"] == "session_clear" {
            break;
        }
        out.push(r);
        tip = r["parentUuid"].as_str().map(|k| nodes[k]);
    }
    out.reverse();
    Ok(out)
}
fn parts(r: &V) -> Result<Vec<&V>> {
    let Some(m) = r.get("message") else {
        return Ok(vec![]);
    };
    ensure!(m.is_object(), "Ошибка message");
    let Some(parts) = m.get("parts") else {
        return Ok(vec![]);
    };
    Ok(list(parts)?
        .iter()
        .filter(|v| v.is_object() && (v["thought"].is_null() || v["thought"] == false))
        .collect())
}
fn owner(r: &V) -> Result<String> {
    let m = &r["message"];
    ensure!(
        m.is_object() && m.get("role").is_none_or(|v| v == "user"),
        "Ожидается сообщение пользователя"
    );
    if !r["systemPayload"].is_null() {
        let p = &r["systemPayload"];
        return Ok(if p.get("mod").is_none() {
            p["displayText"].as_str().unwrap_or_default()
        } else {
            ""
        }
        .into());
    }
    if m.get("parts").is_none() {
        return Ok(m["content"].as_str().unwrap_or_default().into());
    }
    Ok(parts(r)?
        .into_iter()
        .filter(|p| {
            ["functionCall", "functionResponse", "inlineData", "fileData"]
                .iter()
                .all(|k| p.get(*k).is_none())
        })
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n"))
}
fn is_report(name: &str) -> bool {
    matches!(
        name,
        "mcp__agent-fabric__start_report" | "mcp__agent_fabric__start_report"
    )
}
fn observe(t: &mut Turn, raw: &V, args: &V) {
    let parsed;
    let r = if let Some(s) = raw.as_str() {
        if s.len() > 32768 {
            return;
        }
        let Ok(v) = parse(s) else { return };
        parsed = v;
        &parsed
    } else {
        raw
    };
    if r["status"] == "done"
        && exact(
            &r["metrics"],
            &["merged_count", "missing_duration_count", "avg_hours"],
        )
    {
        let example = args["example"]
            .as_str()
            .filter(|s| matches!(*s, "gitlab" | "s3" | "empty"))
            .map(str::to_owned);
        t.observations.push((example, r["metrics"].clone()));
    }
}
fn turns(records: Vec<&V>) -> Result<Vec<Turn>> {
    let rejected: HashSet<_> = records
        .iter()
        .filter(|r| r["subtype"] == "input_rejected")
        .filter_map(|r| identifier(&r["promptId"]))
        .collect();
    let mut out = Vec::new();
    let mut current = false;
    let mut calls = HashMap::new();
    for r in records {
        if r["type"] == "user" {
            current = false;
            calls.clear();
            if external(r)
                || !r["subtype"].is_null()
                || r.get("provenance").is_some_and(|p| p != "real_user")
                || identifier(&r["promptId"]).is_some_and(|id| rejected.contains(id))
            {
                continue;
            }
            let owner = owner(r)?;
            if !owner.trim().is_empty() {
                current = true;
                out.push(Turn {
                    owner,
                    ..Default::default()
                })
            }
            continue;
        }
        if !current || external(r) {
            continue;
        }
        let t = out.last_mut().unwrap();
        match r["type"].as_str() {
            Some("assistant") => {
                let m = &r["message"];
                if r.get("provenance").is_some_and(|p| p != "assistant_output")
                    || !m.is_object()
                    || m["role"] == "thinking"
                {
                    continue;
                }
                if m.get("parts").is_none()
                    && let Some(s) = m["content"].as_str()
                {
                    t.replies.push(s.into())
                }
                for p in parts(r)? {
                    let c = &p["functionCall"];
                    if let Some(name) = called_name(c) {
                        t.tools.push(name.into());
                        if is_report(name)
                            && let Some(id) = identifier(&c["id"])
                        {
                            calls.insert(id, (name, &c["args"]));
                        }
                    } else if exact(p, &["text"])
                        && let Some(s) = p["text"].as_str()
                    {
                        t.replies.push(s.into())
                    }
                }
            }
            Some("tool_result") => {
                if let Some(meta) = r.get("toolCallResult")
                    && (!meta.is_object()
                        || (!meta["error"].is_null() && meta["error"] != false)
                        || meta.get("status").is_some_and(|s| s != "success"))
                {
                    continue;
                }
                for p in parts(r)? {
                    let f = &p["functionResponse"];
                    let resp = &f["response"];
                    if let Some(id) = identifier(&f["id"])
                        && let Some((name, args)) = calls.remove(id)
                        && name == f["name"]
                        && resp.is_object()
                        && resp.get("error").is_none()
                    {
                        observe(t, resp.get("output").unwrap_or(resp), args)
                    }
                }
            }
            Some("tool_call") => {
                let tool = &r["toolCall"];
                if let Some(s) = tool["kind"].as_str() {
                    t.tools.push(s.into())
                }
                if tool["status"] == "completed"
                    && tool["title"]
                        .as_str()
                        .is_some_and(|s| is_report(s.split(':').next().unwrap()))
                    && let Some(items) = tool["content"].as_array()
                {
                    for p in items {
                        if p["content"]["type"] == "text" {
                            observe(t, &p["content"]["text"], &tool["rawInput"])
                        }
                    }
                }
            }
            _ => {}
        }
    }
    ensure!(
        !out.is_empty(),
        "В сессии нет доступных сообщений владельца"
    );
    Ok(out)
}
pub fn read(raw: &str, spec: Option<&str>) -> Result<(&'static str, usize, Vec<Turn>)> {
    let (format, start, turns, _) = inspect(raw, spec)?;
    Ok((format, start, turns))
}

pub fn inspect(raw: &str, spec: Option<&str>) -> Result<(&'static str, usize, Vec<Turn>, V)> {
    ensure!(raw.len() <= LIMIT, "Сессия превышает 12 МиБ");
    let mut records = vec![];
    if let Ok(doc) = parse(raw) {
        records.push(doc)
    } else {
        for line in raw.lines().filter(|s| !s.trim().is_empty()) {
            records.push(parse(line)?);
            ensure!(records.len() <= 100000, "Слишком много записей");
        }
    }
    let head = records.first().context("Нет записей")?;
    // Native rollouts mirror messages as response items. Use only explicit
    // user events, never developer instructions, tool output or reasoning.
    if head["type"] == "session_meta" {
        let id = identifier(&head["payload"]["id"]).context("Нет идентификатора сессии")?;
        ensure!(
            head["payload"]["source"].get("subagent").is_none(),
            "Нужна сессия владельца"
        );
        // Some clients emit both the legacy events and their completed
        // item mirrors. Use exactly one event stream for the whole rollout.
        let legacy = records
            .iter()
            .any(|r| r["type"] == "event_msg" && r["payload"]["type"] == "user_message");
        let mut messages = vec![];
        for r in &records[1..] {
            ensure!(r["type"] != "session_meta", "Смешаны сессии");
            if let Some(name) = rollout_tool(r) {
                messages.push(json!({"type":"assistant","message":{"parts":[{"functionCall":{"name":name}}]}}));
                continue;
            }
            if r["type"] != "event_msg" {
                continue;
            }
            let event = &r["payload"];
            match event["type"].as_str() {
                Some("user_message" | "agent_message") if legacy => {
                    let kind = if event["type"] == "user_message" {
                        "user"
                    } else {
                        "assistant"
                    };
                    messages
                        .push(json!({"type":kind,"message":{"content":text(&event["message"])?}}));
                }
                Some("item_completed") if !legacy => {
                    let item = &event["item"];
                    let (kind, part_type) = match item["type"].as_str() {
                        Some("UserMessage") => ("user", "text"),
                        Some("AgentMessage") => ("assistant", "Text"),
                        _ => continue,
                    };
                    let content = list(&item["content"])?
                        .iter()
                        .filter(|part| part["type"] == part_type)
                        .map(|part| text(&part["text"]))
                        .collect::<Result<Vec<_>>>()?
                        .join("\n");
                    messages.push(json!({"type":kind,"message":{"content":content}}));
                }
                Some("thread_rolled_back") => {
                    let n = event["num_turns"].as_u64().context("Нет длины отката")?;
                    for _ in 0..n {
                        let pos = messages
                            .iter()
                            .rposition(|m| m["type"] == "user")
                            .context("Некорректный откат")?;
                        messages.truncate(pos);
                    }
                }
                _ => (),
            }
        }
        ensure!(!messages.is_empty(), "В журнале нет реплик владельца");
        let (_, start, turns, excluded) = inspect(
            &json!({"sessionId":id,"messages":messages}).to_string(),
            spec,
        )?;
        return Ok(("rollout", start, turns, excluded));
    }
    let session = identifier(&head["sessionId"]).context("Нужна одна сессия с sessionId")?;
    let (format, data) = if records.len() == 1 && head.get("messages").is_some() {
        ("json", list(&head["messages"])?.as_slice())
    } else if head["type"] == "session_metadata" {
        ("jsonl", &records[1..])
    } else {
        ("journal", &records[..])
    };
    ensure!((1..=100000).contains(&data.len()), "Неверное число записей");
    for r in data {
        ensure!(
            matches!(
                r["type"].as_str(),
                Some("user" | "assistant" | "system" | "tool_call" | "tool_result")
            ) && r
                .get("sessionId")
                .map_or(format != "journal", |v| v == session),
            "Смешаны сессии или неизвестен тип записи"
        )
    }
    let mut messages = turns(if format == "journal" {
        chain(data)?
    } else {
        data.iter().collect()
    })?;
    let (start, end) = if let Some(s) = spec {
        ensure!(
            re!("^[1-9][0-9]{0,5}:[1-9][0-9]{0,5}$").is_match(s),
            "Нужен диапазон N:M"
        );
        let (a, b) = s.split_once(':').unwrap();
        (a.parse::<usize>()?, b.parse::<usize>()?)
    } else {
        (1, messages.len())
    };
    ensure!(
        start <= end && end <= messages.len(),
        "В сессии доступно реплик владельца — {}",
        messages.len()
    );
    // Report counts only. Unselected branches and rejected messages must
    // never become model context, even when replies are requested.
    let excluded = json!({
        "filtered":data.iter().filter(|r| r["type"]=="user").count()-messages.len(),
        "outside_range":messages.len()-(end-start+1)
    });
    Ok((
        format,
        start,
        messages.drain(start - 1..end).collect(),
        excluded,
    ))
}

#[test]
fn compact_rollout_keeps_only_mcp_names_in_surviving_turns() -> Result<()> {
    let mut rows = vec![
        json!({"type":"session_meta","payload":{"id":"root"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Read one"}}),
        json!({"type":"response_item","payload":{"type":"function_call","name":"mcp__reader__get","arguments":"private"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":"Read two"}}),
        json!({"type":"event_msg","payload":{"type":"mcp_tool_call_end","invocation":{"server":"other","tool":"get","arguments":"private"}}}),
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}}),
    ];
    for r in &mut rows {
        compact_record(r, false);
    }
    let raw = rows.iter().map(V::to_string).collect::<Vec<_>>().join("\n");
    assert!(!raw.contains("private"));
    let (_, _, turns) = read(&raw, None)?;
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].tools, ["mcp__reader__get"]);
    Ok(())
}
