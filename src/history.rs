//! Opt-in local history. Only the server enumerates paths. A request can
//! select an existing entry by its revision, never supply a filesystem path.
use super::*;

struct Entry {
    path: PathBuf,
    id: String,
    project: String,
    client: String,
    modified: std::time::SystemTime,
    bytes: u64,
}

// Skip worker rollouts and newly opened empty sessions using only the header.
fn owner_rollout(path: &Path) -> bool {
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::OpenOptionsExt;
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let mut line = String::new();
    let Ok(n) = BufReader::new(file)
        .take(2 * 1024 * 1024)
        .read_line(&mut line)
    else {
        return false;
    };
    (n as u64) < meta.len()
        && parse(&line).is_ok_and(|r| {
            r["type"] == "session_meta" && r["payload"]["source"].get("subagent").is_none()
        })
}

fn entries() -> Result<Vec<Entry>> {
    let ids = std::env::var("FABRIC_HISTORY").unwrap_or_default();
    let mut entries = vec![];
    let mut scanned = HashSet::new();
    for client in ids.split(',').filter(|s| !s.is_empty()) {
        let (dir, codex, _) = harness::project(client)?;
        let root = PathBuf::from(std::env::var_os("HOME").context("Нет HOME")?).join(dir);
        if !scanned.insert(root.clone()) || root.is_symlink() {
            continue;
        }
        let parts: &[&str] = if codex {
            &["sessions", "*", "*", "*"]
        } else {
            &["projects", "*", "chats"]
        };
        let mut dirs = vec![root];
        for &part in parts {
            let mut next = vec![];
            for dir in dirs {
                if part != "*" {
                    let child = dir.join(part);
                    if !child.is_symlink() && child.is_dir() {
                        next.push(child);
                    }
                } else if let Ok(items) = fs::read_dir(dir) {
                    for item in items.flatten() {
                        if item.file_type().is_ok_and(|t| t.is_dir()) {
                            next.push(item.path());
                        }
                    }
                }
            }
            dirs = next;
        }
        for dir in dirs {
            let Ok(items) = fs::read_dir(&dir) else {
                continue;
            };
            for item in items.flatten() {
                let path = item.path();
                // Native clients store metadata and task ledgers beside the transcript.
                if !codex
                    && path.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                        [
                            ".runtime.json",
                            ".title.json",
                            ".ledger.jsonl",
                            ".worktree.json",
                        ]
                        .iter()
                        .any(|suffix| s.ends_with(suffix))
                    })
                {
                    continue;
                }
                if !item.file_type().is_ok_and(|t| t.is_file())
                    || !matches!(
                        path.extension().and_then(|v| v.to_str()),
                        Some("jsonl" | "json")
                    )
                {
                    continue;
                }
                let Ok(meta) = item.metadata() else { continue };
                let Ok(modified) = meta.modified() else {
                    continue;
                };
                let bytes = meta.len();
                if !(1..=64 * 1024 * 1024).contains(&bytes) || (codex && !owner_rollout(&path)) {
                    continue;
                }
                let project = if codex {
                    "Codex".into()
                } else {
                    dir.parent()
                        .and_then(Path::file_name)
                        .unwrap_or_default()
                        .to_string_lossy()
                        .chars()
                        .rev()
                        .take(64)
                        .collect::<String>()
                        .chars()
                        .rev()
                        .collect()
                };
                let id = digest(format!("{path:?}:{modified:?}:{bytes}"));
                entries.push(Entry {
                    path,
                    id,
                    project,
                    client: client.into(),
                    modified,
                    bytes,
                });
            }
        }
    }
    entries.sort_by_key(|e| std::cmp::Reverse(e.modified));
    Ok(entries)
}

pub fn index() -> Result<V> {
    Ok(V::Array(entries()?.into_iter().map(|e|json!({
        "id":e.id,"project":e.project,"client":e.client,"modified":DateTime::<Utc>::from(e.modified),"bytes":e.bytes
    })).collect()))
}

pub fn open(id: &str, replies: bool) -> Result<String> {
    let item = entries()?
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| conflict("Сессия изменена или недоступна. Обновите список"))?;
    session::generation_input(item.path, replies)
}

pub fn inspect(id: &str) -> Result<V> {
    let raw = open(id, false)?;
    let (_, _, turns) = session::read(&raw, None)?;
    let snippets = turns
        .iter()
        .take(1000)
        .enumerate()
        .map(|(i, t)| {
            let label = if provider::check(&json!(t.owner)).is_ok() {
                t.owner.chars().take(120).collect::<String>()
            } else {
                "Скрыто возможное секретное значение".into()
            };
            json!({"turn":i+1,"label":label})
        })
        .collect::<Vec<_>>();
    Ok(json!({"count":turns.len(),"turns":snippets,"team":team(&raw)}))
}

// A read-only view of native team telemetry. Correlate by response, not
// adjacency: several workers can be active at the same time.
fn team(raw: &str) -> Vec<V> {
    let mut authors = HashMap::new();
    let mut actions = vec![];
    let label = |v: &V| {
        v.as_str()
            .filter(|s| re!("^[a-zA-Z0-9_.-]{1,64}$").is_match(s) && provider::check(v).is_ok())
            .map(str::to_owned)
    };
    for line in raw.lines().filter(|s| s.contains("ui_telemetry")) {
        let Ok(row) = parse(line) else { continue };
        if row["type"] != "system" || row["subtype"] != "ui_telemetry" {
            continue;
        }
        let e = &row["systemPayload"]["uiEvent"];
        let Some(id) = e["response_id"].as_str() else {
            continue;
        };
        if e["input_token_count"].is_number() || e["subagent_name"].is_string() {
            authors.insert(
                id.to_owned(),
                label(&e["subagent_name"]).unwrap_or_else(|| "leader".into()),
            );
        }
        let Some(tool) = e["function_name"].as_str() else {
            continue;
        };
        let args = &e["function_args"];
        let target = match tool {
            "agent" => label(&args["name"]),
            "send_message" | "request_shutdown" => label(&args["to"]),
            "task_create" | "task_list" | "task_update" => Some("tasks".into()),
            "team_create" | "team_delete" => Some("team".into()),
            _ => continue,
        };
        let status = if e["success"] == true {
            "ok"
        } else if e["execution_status"] == "cancelled" {
            "cancelled"
        } else if e["success"] == false {
            "error"
        } else {
            "unknown"
        };
        let task = label(&args["taskId"]).filter(|s| s.bytes().all(|b| b.is_ascii_digit()));
        let state = args["status"]
            .as_str()
            .filter(|s| matches!(*s, "completed" | "in_progress" | "pending"));
        let who = authors.get(id).map(String::as_str).unwrap_or("unknown");
        actions.push(
            json!({"from":who,"to":target,"tool":tool,"status":status,"task":task,"state":state}),
        );
        if actions.len() == 500 {
            break;
        }
    }
    actions
}

#[test]
fn team_interleaving_and_private_payloads() {
    let event = |e: V| {
        json!({"type":"system","subtype":"ui_telemetry","systemPayload":{"uiEvent":e}}).to_string()
    };
    let raw=[
        event(json!({"response_id":"a","subagent_name":"worker-a"})),
        event(json!({"response_id":"b","subagent_name":"worker-b"})),
        event(json!({"response_id":"a","function_name":"send_message","function_args":{"to":"leader","message":"private"},"success":true})),
        event(json!({"response_id":"b","function_name":"task_update","function_args":{"taskId":"5"},"success":false})),
    ].join("\n");
    let events = team(&raw);
    assert_eq!(events[0]["from"], "worker-a");
    assert_eq!(events[1]["from"], "worker-b");
    assert_eq!(events[1]["status"], "error");
    assert!(!json!(events).to_string().contains("private"));
}
