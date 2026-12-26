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
                if !(1..=64 * 1024 * 1024).contains(&bytes) {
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
    Ok(json!({"count":turns.len(),"turns":snippets}))
}
