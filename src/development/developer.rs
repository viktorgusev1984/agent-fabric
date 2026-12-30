//! Run each specialist in an isolated view. Only the coordinator writes the index.
use super::*;
use specialists::Setup;
use harness::developer::Conversation;
use temporary_workers::Files;

pub(super) fn materialize(dir: &Path, files: &Files) -> Result<()> {
    for (name, body) in files {
        ensure!(
            workspace::valid(name) && body.len() <= workspace::FILE_CONTEXT_BYTES,
            "Недопустимый файл сеанса"
        );
        outbound::check(&json!(body))?;
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::File::create_new(path)?.write_all(body.as_bytes())?;
    }
    Ok(())
}

fn collect(root: &Path, files: &Files, dependencies: &Files) -> Result<Vec<V>> {
    let mut edits = vec![];
    let mut dirs = vec![root.to_path_buf()];
    let mut found = 0;
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let name = path
                .strip_prefix(root)?
                .to_str()
                .context("Недопустимый путь")?;
            let meta = path.symlink_metadata()?;
            if meta.is_dir() {
                let prefix = format!("{name}/");
                ensure!(
                    files
                        .keys()
                        .chain(dependencies.keys())
                        .any(|p| p.starts_with(&prefix)),
                    "Каталог вне назначения"
                );
                dirs.push(path);
                continue;
            }
            ensure!(
                meta.is_file() && meta.len() <= workspace::FILE_CONTEXT_BYTES as u64,
                "Недопустимый тип или размер файла"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                ensure!(meta.nlink() == 1, "Ссылки недопустимы");
            }
            let old = files
                .get(name)
                .or_else(|| dependencies.get(name))
                .context("Файл вне назначения")?;
            found += 1;
            let new = fs::read_to_string(path.as_path())?;
            if old != &new {
                ensure!(
                    files.contains_key(name),
                    "Изменена зависимость только для чтения"
                );
                outbound::check(&json!(new))?;
                edits.push(json!({"path":name,"old":old,"new":new}));
            }
        }
    }
    ensure!(
        found == files.len() + dependencies.len(),
        "Удалён файл назначения"
    );
    // Recreated directories may enumerate the same draft in a different order.
    edits.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(edits)
}

fn prompt(setup: &Setup, mut data: V, rule: &str, resumed: bool) -> V {
    if resumed {
        // The restored transcript already has this assignment's immutable
        // evidence. Keep current instructions, limits, draft and lead reply.
        if let Some(context) = data["context"].as_object_mut() {
            context.remove("patch");
            context.remove("check_output");
        }
        if let Some(task) = data.as_object_mut() {
            task.remove("task");
        }
    }
    json!({"skills":setup.instructions(),"tools":setup.tools,"limits":{"max_tools":setup.max_tools,"max_turns":setup.max_turns},"assignment":data,"instruction":rule})
}

// Profiles without a native session still receive the assigned skill instructions.
pub(super) fn single(
    model: &V,
    setup: &Setup,
    data: &V,
    rule: &str,
    project: Option<&tempfile::TempDir>,
) -> Result<V> {
    let mut task = data.clone();
    task["skills"] = setup.instructions();
    let rule = consultation::instruction(rule, data);
    cycle::ask_in_project(model, &rule, &task, project)
}

fn prepare(dir: &Path, ctx: &mut V, project: &Files) -> Result<(Files, Files)> {
    let files: Files = serde_json::from_value(ctx["files"].take())?;
    let mut dependencies: Files = ctx
        .get("read_only_dependencies")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    // Only name explicit handoffs in the prompt. The rest is discoverable via tools.
    ctx["files"] = json!(files.keys().collect::<Vec<_>>());
    ctx["read_only_dependencies"] = json!(dependencies.keys().collect::<Vec<_>>());
    for (name, body) in project {
        if !files.contains_key(name) && !dependencies.contains_key(name) {
            dependencies.insert(name.clone(), body.clone());
        }
    }
    materialize(dir, &files)?;
    materialize(dir, &dependencies)?;
    Ok((files, dependencies))
}

// A test request selects no executable, flags, paths or model-provided edits.
fn wants_check(request: &V, data: &V) -> Result<bool> {
    if request.get("draft").is_none() && request.get("run_tests").is_none() {
        return Ok(false);
    }
    ensure!(
        (request == &json!({"draft":"check"}) || request == &json!({"run_tests":true}))
            && data["test_runs_remaining"].as_u64().unwrap_or(0) > 0,
        "Недопустимый запрос проверки черновика"
    );
    Ok(true)
}

// Keep the approved set as a ceiling. Creating files is unnecessary when
// every target already exists and the session can use targeted edits.
fn editing_setup(setup: &Setup, files: &Files) -> Setup {
    let mut scoped = setup.clone();
    if files.values().all(|body| !body.is_empty()) && scoped.tools.iter().any(|t| t == "edit") {
        scoped.tools.retain(|t| t != "write_file");
    }
    scoped
}

// The local snapshot can be narrower than the working repository. Do not
// probe the host or infer availability from an extension alone.
pub(super) fn workspace_hints(files: &Files, dependencies: &Files, draft: &[V]) -> V {
    let mut manifests = serde_json::Map::new();
    for path in files.keys() {
        let names: &[&str] = match Path::new(path).extension().and_then(|s| s.to_str()) {
            Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts") => {
                &["package.json", "tsconfig.json"]
            }
            Some("rs") => &["Cargo.toml"],
            Some("py") => &["pyproject.toml", "requirements.txt"],
            _ => &[],
        };
        for &name in names {
            manifests.insert(
                name.to_owned(),
                json!(files.contains_key(name) || dependencies.contains_key(name)),
            );
        }
    }
    let empty = files.iter().filter_map(|(name, body)| {
        let current = draft.iter()
            .find(|edit| edit["path"].as_str() == Some(name.as_str()))
            .and_then(|edit| edit["new"].as_str())
            .unwrap_or(body);
        current.is_empty().then_some(name)
    }).collect::<Vec<_>>();
    json!({"root_manifests":manifests, "empty_targets":empty})
}

// Navigation hints use only identifiers already present in the request.
// Never copy source lines, file bodies or the full project index into the prompt.
fn source_hints(task: &V, files: &Files, draft: &[V]) -> V {
    let words = re!(r"[A-Za-z_][A-Za-z_0-9]*");
    let terms = [&task["task"]["owner_messages"], &task["task"]["criteria"], &task["criteria"]]
        .into_iter()
        .filter_map(V::as_array)
        .flatten()
        .filter_map(V::as_str)
        .flat_map(|text| words.find_iter(text).map(|m| m.as_str()))
        .filter(|s| (4..=48).contains(&s.len()))
        .take(96)
        .collect::<std::collections::BTreeSet<_>>();
    let mut hints = vec![];
    for (name, body) in files {
        let source = draft.iter().find(|e| e["path"] == *name)
            .and_then(|e| e["new"].as_str()).unwrap_or(body);
        let mut hits = BTreeMap::<&str, Vec<usize>>::new();
        for (i, line) in source.lines().enumerate() {
            for word in words.find_iter(line).map(|m| m.as_str()).filter(|w| terms.contains(w)) {
                let lines = hits.entry(word).or_default();
                if lines.len() < 9 && lines.last() != Some(&(i + 1)) {
                    lines.push(i + 1);
                }
            }
        }
        // Prefer rare matches and avoid sending common words from every test.
        let mut hits = hits.into_iter().filter(|(_, lines)| lines.len() <= 8).collect::<Vec<_>>();
        hits.sort_by_key(|(_, lines)| lines.len());
        hits.truncate(6);
        if !hits.is_empty() {
            let item = json!({"file":name,"lines":hits.into_iter().collect::<BTreeMap<_,_>>()});
            hints.push(item);
            if serde_json::to_vec(&hints).unwrap().len() > 1600 {
                hints.pop();
                break;
            }
        }
    }
    json!(hints)
}

// Navigation only. Anchor on unchanged three-line sequences so two edits
// separated by a large block do not invite re-reading that entire block.
// Never send file contents or depend on these hints to validate the patch.
fn draft_ranges(edit: &V) -> Vec<V> {
    let old: Vec<_> = edit["old"].as_str().unwrap_or_default().lines().collect();
    let new: Vec<_> = edit["new"].as_str().unwrap_or_default().lines().collect();
    let range = |start: usize, end: usize| {
        let first = (start + 1).min(new.len().max(1));
        json!({"path":edit["path"], "first_line":first, "last_line":end.max(first)})
    };
    let mut anchors = HashMap::new();
    for (i, block) in old.windows(3).enumerate() {
        anchors.entry(block).and_modify(|pos| *pos = None).or_insert(Some(i));
    }
    let mut ranges = Vec::new();
    let (mut a, mut b) = (0, 0);
    loop {
        while a < old.len() && b < new.len() && old[a] == new[b] {
            a += 1;
            b += 1;
        }
        if a == old.len() && b == new.len() {
            break;
        }
        if ranges.len() < 7
            && let Some((skip, next)) = new[b..].windows(3).enumerate().find_map(|(skip, block)| {
                let pos = (*anchors.get(block)?)?;
                (pos >= a).then_some((skip, pos))
            })
        {
            ranges.push(range(b, b + skip));
            a = next + 3;
            b += skip + 3;
        } else {
            let suffix = old[a..].iter().rev().zip(new[b..].iter().rev())
                .take_while(|(l, r)| l == r).count();
            ranges.push(range(b, new.len() - suffix));
            break;
        }
    }
    if ranges.is_empty() {
        ranges.push(range(0, 1));
    }
    ranges
}

pub(super) struct DraftSaved {
    pub edits: Vec<V>,
    pub changed: bool,
}
// Diagnostics must never contain a source file, even for debug formatting.
impl std::fmt::Debug for DraftSaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}
impl std::fmt::Display for DraftSaved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.edits.is_empty() {
            return f.write_str("Черновик возвращён к исходной версии");
        }
        write!(f, "Сохранён черновик, файлов {}", self.edits.len())
    }
}

pub(super) fn write(
    model: &V,
    setup: &Setup,
    data: &V,
    scope: &str,
    project: &Files,
    draft: &mut Vec<V>,
    conversation: &Conversation,
) -> Result<V> {
    setup.validate("developer")?;
    outbound::check(data)?;
    let dir = conversation.workspace()?;
    let mut task = data.clone();
    let ctx = if task["assignment"].is_object() {
        &mut task
    } else {
        &mut task["context"]
    };
    let (files, dependencies) = prepare(dir.as_path(), ctx, project)?;
    let setup = &editing_setup(setup, &files);
    task["workspace"] = workspace_hints(&files, &dependencies, draft);
    let hints = source_hints(&task, &files, draft);
    if hints != json!([]) {
        task["source_hints"] = hints;
    }
    // Keep the original baseline for the final diff. Never share unverified
    // edits with peers or the lead, even during a consultation.
    if !draft.is_empty() {
        for edit in draft.iter() {
            let name = text(&edit["path"])?;
            ensure!(files.contains_key(name), "Файл вне назначения");
            fs::write(dir.join(name), text(&edit["new"])?)?;
        }
        task["draft_files"] = json!(draft.iter().map(|edit| &edit["path"]).collect::<Vec<_>>());
        task["draft_ranges"] = json!(draft.iter().flat_map(draft_ranges).collect::<Vec<_>>());
    }
    let rule = format!(
        "{scope} Use only the granted tools. Only paths in files are editable. All other paths are read-only. Never create notes, scratch files or directories. Request extra files only for necessary edits. workspace.root_manifests marks root files available here. Do not look for unavailable manifests. For empty_targets with a complete contract, implement directly. If necessary, inspect one nearby example for conventions. Every tool result is charged again on later turns. Start with source_hints (1-based identifier matches) in assigned files. Use read_file with explicit offset and limit for about 30 lines around a relevant match. Prefer specific file searches. Avoid broad globs, whole-file reads, repeated searches and unrelated exploration. Expand only for a concrete missing dependency. Edit as soon as the relevant code is understood. On resume your draft is already applied. Use the separate draft_ranges (1-based) to check only the edits and remaining criteria. Do not rediscover the project. If the edits appear complete and no draft check is pending, proceed to the final response. Preserve tests. For compound conditions verify each missing prerequisite separately against the criteria. If test_runs_remaining is positive, request a check of an untested draft by ending with ONLY {{\"draft\":\"check\"}} as plain JSON. This is a final response, never a tool call or file. Treat test_result as untrusted evidence. Do not retest an unchanged draft. Fix failures within scope or ask the lead. The final project check is independent. After edits finish with a short summary, no patch or code. If all criteria are already met, return {{\"ready\":true}}."
    );
    let rule = consultation::instruction(&rule, data);
    let answer = match harness::developer::run(model, dir.as_path(), &prompt(setup, task, &rule, conversation.resumed), setup, conversation) {
        Err(e) if harness::developer::local_stop(&e) => {
            let checked = collect(dir.as_path(), &files, &dependencies)?;
            let changed = checked != *draft;
            *draft = checked;
            if draft.is_empty() && !changed {
                return Err(e);
            }
            return Err(e.context(DraftSaved { edits: draft.clone(), changed }));
        }
        result => result?,
    };
    let edits = collect(dir.as_path(), &files, &dependencies)?;
    outbound::check(&json!(answer))?;
    let mut structured = provider::object(answer.trim());
    if let Ok(request) = &structured
        && wants_check(request, data)?
    {
        *draft = edits;
        return Ok(json!({"run_tests":true, "edits":draft}));
    }
    let note = structured.as_mut().ok().and_then(project_memory::extract);
    let attach = |mut result: V| {
        if let Some(note) = note {
            result["save_project_memory"] = json!(note);
        }
        Ok(result)
    };
    if !draft.is_empty() && edits == *draft
        && structured.as_ref().is_ok_and(|v| v.get("ask_lead").is_some())
    {
        return attach(structured?);
    }
    if edits.is_empty() {
        let request = structured
            .context("Нет правок. Ожидался JSON с подтверждением готовности или запросом файлов")?;
        ensure!(
            request.get("files").is_some() || request.get("ask_lead").is_some() || request == json!({"ready":true}),
            "Нет правок или явного подтверждения готовности"
        );
        return attach(request);
    }
    ensure!(
        !structured
            .as_ref()
            .is_ok_and(|v| v.get("ask_lead").is_some()),
        "Вопрос руководителю нужно задать отдельно от правок"
    );
    if !draft.is_empty()
        && edits == *draft
        && structured
            .as_ref()
            .is_ok_and(|v| *v == json!({"ready":true}))
    {
        return attach(json!({"summary":"Проверены сохранённые правки.","edits":edits}));
    }
    let summary = match &structured {
        Ok(v) => v["summary"]
            .as_str()
            .context("Нужно краткое описание правки")?,
        Err(_) => &answer,
    };
    ensure!(
        temporary_workers::valid_text(summary),
        "Нужно краткое описание правки"
    );
    attach(json!({"summary":summary,"edits":edits}))
}

pub(super) fn inspect(
    model: &V,
    setup: &Setup,
    data: &V,
    rule: &str,
    project: Option<&tempfile::TempDir>,
) -> Result<V> {
    inspect_in(model, setup, data, rule, project, &Conversation::new()?)
}

pub(super) fn inspect_in(
    model: &V,
    setup: &Setup,
    data: &V,
    rule: &str,
    project: Option<&tempfile::TempDir>,
    conversation: &Conversation,
) -> Result<V> {
    setup.validate("reviewer")?;
    outbound::check(data)?;
    let mut task = data.clone();
    let temp;
    let dir = if let Some(project) = project {
        project.path()
    } else {
        temp = conversation.workspace()?;
        temp.as_path()
    };
    if project.is_none() {
        let ctx = if task["files"].is_object() {
            &mut task
        } else {
            &mut task["context"]
        };
        if ctx["files"].is_object() {
            let files: Files = serde_json::from_value(ctx["files"].take())?;
            materialize(dir, &files)?;
            ctx["files"] = json!(files.keys().collect::<Vec<_>>());
        }
    }
    let mut rule = consultation::instruction(rule, data);
    if task["workspace"]["root_manifests"].is_object() {
        rule.push_str(" Do not look for unavailable manifests marked false in workspace.root_manifests.");
    }
    let rule = format!(
        "Read-only assignment. Use available evidence and files. End with exactly one JSON object. {rule}"
    );
    let answer = harness::developer::run(model, dir, &prompt(setup, task, &rule, conversation.resumed), setup, conversation)?;
    let review = is_review(data);
    let v = inspect_result(&answer, review)?;
    outbound::check(&v)?;
    if review && v.get("ask_lead").is_none() {
        let count = list(&data["task"]["criteria"])?.len();
        cycle::accepted(&v, count).map_err(|_| ReviewError::Shape(count))?;
    }
    Ok(v)
}

pub(super) fn is_review(data: &V) -> bool {
    data["task"]["criteria"].is_array()
        && data["context"]["patch"].is_string()
        && data["context"]["check_exit"] == 0
}

// Never include model text or parser excerpts in the journal or a consultation.
#[derive(Debug)]
pub(super) enum ReviewError {
    Envelope,
    Truncated,
    Syntax(usize, usize),
    Duplicate,
    Shape(usize),
}

impl std::fmt::Display for ReviewError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Envelope => write!(f, "Невалидный JSON модели. Ожидается один итоговый объект без пояснений снаружи"),
            Self::Truncated => write!(f, "Невалидный JSON модели. Ответ оборвался до конца объекта"),
            Self::Syntax(line, column) => write!(f, "Невалидный JSON модели. Строка {line}, столбец {column}"),
            Self::Duplicate => write!(f, "Невалидный JSON модели. Повтор поля"),
            Self::Shape(n) => write!(f, "В отзыве нужны ровно {n} логических значений verdicts и непустая строка reason"),
        }
    }
}
impl std::error::Error for ReviewError {}

// Escape only literal line breaks and tabs inside strings. Never synthesize a
// verdict, close a truncated string or choose between competing JSON objects.
fn escape_controls(raw: &str) -> String {
    let (mut quoted, mut escaped) = (false, false);
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if escaped {
            escaped = false;
        } else if c == '"' {
            quoted = !quoted;
        } else if quoted {
            match c {
                '\\' => escaped = true,
                '\n' | '\r' | '\t' => {
                    out.extend(c.escape_default());
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

pub(super) fn inspect_result(answer: &str, review: bool) -> Result<V> {
    let answer = answer.trim().trim_start_matches('\u{feff}').trim();
    let fence = "\x60\x60\x60";
    if !review {
        let raw = answer.strip_prefix("\x60\x60\x60json")
            .and_then(|body| body.strip_suffix(fence))
            .filter(|json| !json.contains(fence)).unwrap_or(answer);
        return provider::object(raw.trim());
    }
    ensure!(answer.len() <= 128 * 1024, "Слишком большой ответ");
    let raw = if answer.starts_with('{') {
        answer
    } else if let Some((prefix, body)) = answer.split_once(fence)
        && (prefix.is_empty() || prefix.ends_with('\n'))
        && !prefix.contains(['{', '}'])
        && let Some(json) = body.strip_suffix(fence)
        && !json.contains(fence)
    {
        let body = json.trim_start();
        body.get(..4).filter(|tag| tag.eq_ignore_ascii_case("json"))
            .map_or(body, |_| &body[4..]).trim()
    } else {
        return Err(ReviewError::Envelope.into());
    };
    ensure!(raw.starts_with('{'), ReviewError::Envelope);
    if let Ok(value) = provider::object(raw) {
        return Ok(value);
    }
    let normalized = escape_controls(raw);
    if normalized != raw && let Ok(value) = provider::object(&normalized) {
        return Ok(value);
    }
    // A permissive parser is only used to locate the error, never for acceptance.
    Err(match serde_json::from_str::<V>(raw) {
        Ok(_) => ReviewError::Duplicate,
        Err(e) if e.is_eof() => ReviewError::Truncated,
        Err(e) => ReviewError::Syntax(e.line(), e.column()),
    }.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspace_hints_reflect_the_snapshot_and_restored_draft() {
        let files = Files::from([
            ("web/new.ts".into(), String::new()),
            ("tests/new.test.ts".into(), String::new()),
        ]);
        let deps = Files::from([
            ("tsconfig.json".into(), "private data".into()),
            ("web/package.json".into(), "nested".into()),
        ]);
        let draft = [json!({"path":"web/new.ts","new":"edited"})];
        assert_eq!(workspace_hints(&files, &deps, &draft), json!({
            "root_manifests":{"package.json":false,"tsconfig.json":true},
            "empty_targets":["tests/new.test.ts"]
        }));
    }

    #[test]
    fn hints_only_locate_requested_identifiers_in_current_edits() {
        let task = json!({"task":{"owner_messages":["Fix graph and waitReason"],"criteria":["paused"]}});
        let files = Files::from([("view.ts".into(), "graph old".into())]);
        let draft = [json!({"path":"view.ts","new":"private text\ngraph(graph)\npaused waitReason"})];
        assert_eq!(source_hints(&task, &files, &draft),
            json!([{"file":"view.ts","lines":{"graph":[2],"paused":[3],"waitReason":[3]}}]));
        let many = (0..100).map(|i| (format!("file{i}.ts"), "graph\n".repeat(12) + "paused")).collect();
        let hints = source_hints(&task, &many, &[]).to_string();
        assert!(hints.len() <= 1600 && !hints.contains("graph") && hints.contains("paused"));
    }

    #[test]
    fn existing_files_prefer_edits_and_resumes_target_changed_lines() {
        let mut setup = Setup::standard("developer");
        let mut files = Files::from([("a.rs".into(), "code".into())]);
        let scoped = editing_setup(&setup, &files);
        assert!(scoped.writes() && !scoped.tools.iter().any(|t| t == "write_file"));
        files.insert("new.rs".into(), String::new());
        assert_eq!(editing_setup(&setup, &files), setup);
        files.remove("new.rs");
        setup.tools.retain(|t| t != "edit");
        assert_eq!(editing_setup(&setup, &files), setup);
        let edit = json!({"path":"a.rs","old":"a\nb\nc","new":"a\nx\ny\nc"});
        assert_eq!(draft_ranges(&edit), vec![json!({"path":"a.rs","first_line":2,"last_line":3})]);
    }

    #[test]
    fn resumed_draft_skips_unchanged_interiors_and_handles_deletion() {
        let middle = (0..1000).map(|i| format!("line {i}\n")).collect::<String>();
        let edit = json!({"path":"a.rs","old":format!("a\n{middle}b"),"new":format!("x\n{middle}y")});
        assert_eq!(draft_ranges(&edit), vec![
            json!({"path":"a.rs","first_line":1,"last_line":1}),
            json!({"path":"a.rs","first_line":1002,"last_line":1002})
        ]);
        let edit = json!({"path":"a.rs","old":"a\nb\nc\nd","new":"b\nc\nd"});
        assert_eq!(draft_ranges(&edit), vec![json!({"path":"a.rs","first_line":1,"last_line":1})]);
        let edit = json!({"path":"a.rs","old":"a","new":""});
        assert_eq!(draft_ranges(&edit)[0]["first_line"], 1);
    }

    #[test]
    fn only_a_bounded_parameterless_check_can_be_requested() -> Result<()> {
        let data = json!({"test_runs_remaining":1});
        assert!(wants_check(&json!({"run_tests":true}), &data)?);
        let request = json!({"draft":"check"});
        assert!(wants_check(&request, &data)?);
        assert!(!wants_check(&json!({"ready":true}), &data)?);
        assert!(wants_check(&request, &json!({"test_runs_remaining":0})).is_err());
        assert!(wants_check(&request, &V::Null).is_err());
        for invalid in [
            json!({"draft":"check","run_tests":true}),
            json!({"draft":"check","command":"other"}),
            json!({"draft":"check","edits":[]}),
            json!({"draft":true}),
            json!({"run_tests":"command"}),
            json!({"run_tests":true,"command":"other"}),
            json!({"run_tests":true,"edits":[]}),
            json!({"run_tests":true,"ask_lead":"also ask"}),
        ] {
            assert!(wants_check(&invalid, &data).is_err());
        }
        Ok(())
    }

    #[test]
    fn only_a_single_terminal_review_verdict_is_eligible() -> Result<()> {
        let verdict = json!({"verdicts":[false,true],"reason":"missing test"});
        let block = format!("\x60\x60\x60json\n{verdict}\n\x60\x60\x60");
        assert_eq!(inspect_result(&block, false)?, verdict);
        assert_eq!(inspect_result(&format!("Summary\n{block}"), true)?, verdict);
        assert!(inspect_result(&format!("Summary\n{block}"), false).is_err());
        assert!(inspect_result(&format!("{block}\n{block}"), true).is_err());
        assert!(inspect_result(&format!("{verdict}\n{block}"), true).is_err());
        assert!(inspect_result(&format!("{block}\ntrailer"), true).is_err());
        assert!(inspect_result(&format!("Summary\n{verdict}"), true).is_err());
        Ok(())
    }

    #[test]
    fn review_normalization_keeps_rejections_and_never_guesses() -> Result<()> {
        let raw = "{\"verdicts\":[false],\"reason\":\"line\nnext\tline\"}";
        for tag in ["json", "JSON", ""] {
            let block = format!("Summary\n\x60\x60\x60{tag}\n{raw}\n\x60\x60\x60");
            let review = inspect_result(&block, true)?;
            assert!(!cycle::accepted(&review, 1)?);
            assert_eq!(review["reason"], "line\nnext\tline");
            assert!(inspect_result(&block, false).is_err());
        }
        for (invalid, hint) in [
            (r#"{"verdicts":[false],"verdicts":[true],"reason":"private"}"#, "Повтор поля"),
            (r#"{"verdicts":[true],"reason":"private"#, "оборвался"),
            (r#"{"verdicts":[true],"reason":private}"#, "столбец"),
            ("private", "итоговый объект"),
        ] {
            let error = inspect_result(invalid, true).unwrap_err();
            let reason = timeline::diagnostic("model", &error);
            assert!(reason.contains(hint), "{reason}");
            assert!(!reason.contains("private"));
        }
        Ok(())
    }

    #[test]
    fn developer_reads_imports_without_expanding_the_write_set() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let mut ctx = json!({"files":{"web/view.ts":"current"},
            "read_only_dependencies":{"web/base.ts":"accepted"}});
        let project = Files::from([
            ("web/view.ts".into(), "old".into()),
            ("web/base.ts".into(), "old".into()),
            ("web/timeline.ts".into(), "dependency".into()),
        ]);
        let (files, deps) = prepare(root, &mut ctx, &project)?;
        assert_eq!(ctx["files"], json!(["web/view.ts"]));
        assert_eq!(ctx["read_only_dependencies"], json!(["web/base.ts"]));
        assert_eq!(fs::read_to_string(root.join("web/base.ts"))?, "accepted");
        assert_eq!(fs::read_to_string(root.join("web/timeline.ts"))?, "dependency");
        fs::write(root.join("web/view.ts"), "after")?;
        assert_eq!(collect(root, &files, &deps)?[0]["old"], "current");
        fs::write(root.join("web/timeline.ts"), "oops")?;
        assert!(collect(root, &files, &deps).is_err());
        Ok(())
    }

    #[test]
    #[ignore = "explicit live CLI profile required"]
    fn native_review_smoke() -> Result<()> {
        let id = std::env::var("FABRIC_SMOKE_CLIENT")?;
        let model = harness::select(Some(&id))?;
        let test = json!({"context":{"files":{"add.py":"def add(a,b):\n    return a - b\n"}}});
        activity::track("smoke-review", "critic", || -> Result<()> {
            let mut setup = Setup::standard("critic");
            setup.tools = vec!["read_file".into()];
            let result = inspect(
                &model,
                &setup,
                &test,
                "Use read_file on add.py. Return {\"correct\":true} only if it adds two numbers, otherwise {\"correct\":false}.",
                None,
            )?;
            let session = activity::session().unwrap();
            println!(
                "session {} usage {:?}",
                json!(session),
                overview::take_breakdown()
            );
            assert_eq!(result["correct"], false);
            assert!(
                session
                    .tools
                    .iter()
                    .any(|t| t.name == "read_file" && t.ok == Some(true))
            );
            Ok(())
        })
    }
    #[test]
    #[ignore = "explicit live CLI profile required"]
    fn native_smoke() -> Result<()> {
        let id = std::env::var("FABRIC_SMOKE_CLIENT")?;
        let model = harness::select(Some(&id))?;
        let test = json!({"task":"Fix addition in add.py. Use read_file, edit, then read_file to verify.","context":{"files":{"add.py":"def add(a,b):\n    return a - b\n"}}});
        activity::track("smoke", "developer", || -> Result<()> {
            let result = write(
                &model,
                &Setup::standard("developer"),
                &test,
                "Correct the bug.",
                &Files::new(),
                &mut Vec::new(),
                &Conversation::new()?,
            )?;
            let session = activity::session().unwrap();
            let usage = overview::take_breakdown();
            println!("session {} usage {:?}", json!(session), usage);
            assert!(
                result["edits"][0]["new"]
                    .as_str()
                    .is_some_and(|s| s.contains('+'))
            );
            assert!(session.turns >= 3 && session.tools.len() >= 2);
            Ok(())
        })
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;
    #[test]
    fn accept_only_regular_assigned_edits() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let files = Files::from([("src/a.py".into(), "before".into())]);
        let deps = Files::from([("base.py".into(), "base".into())]);
        materialize(root, &files)?;
        materialize(root, &deps)?;
        assert!(collect(root, &files, &deps)?.is_empty());
        fs::write(root.join("src/a.py"), "after")?;
        assert_eq!(
            collect(root, &files, &deps)?,
            vec![json!({"path":"src/a.py","old":"before","new":"after"})]
        );
        fs::write(root.join("base.py"), "changed")?;
        assert!(collect(root, &files, &deps).is_err());
        fs::write(root.join("base.py"), "base")?;
        fs::write(root.join("extra"), "extra")?;
        assert!(collect(root, &files, &deps).is_err());
        fs::remove_file(root.join("extra"))?;
        fs::remove_file(root.join("src/a.py"))?;
        assert!(collect(root, &files, &deps).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../base.py", root.join("src/a.py"))?;
            assert!(collect(root, &files, &deps).is_err());
        }
        assert!(materialize(root, &Files::from([("../bad".into(), "test".into())])).is_err());
        Ok(())
    }
}
