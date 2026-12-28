//! Run each specialist in an isolated view. Only the coordinator writes the index.
use super::*;
use specialists::Setup;
use temporary_workers::Files;

fn materialize(dir: &Path, files: &Files) -> Result<()> {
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
    Ok(edits)
}

fn prompt(setup: &Setup, data: &V, rule: &str) -> V {
    json!({"skills":setup.instructions(),"tools":setup.tools,"assignment":data,"instruction":rule})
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
    cycle::ask_in_project(model, rule, &task, project)
}

pub(super) fn write(model: &V, setup: &Setup, data: &V, scope: &str) -> Result<V> {
    setup.validate("developer")?;
    outbound::check(data)?;
    let dir = tempfile::tempdir()?;
    let mut task = data.clone();
    let ctx = if task["assignment"].is_object() {
        &mut task
    } else {
        &mut task["context"]
    };
    let files: Files = serde_json::from_value(ctx["files"].take())?;
    let dependencies: Files = ctx
        .get("read_only_dependencies")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    materialize(dir.path(), &files)?;
    materialize(dir.path(), &dependencies)?;
    ctx["files"] = json!(files.keys().collect::<Vec<_>>());
    ctx["read_only_dependencies"] = json!(dependencies.keys().collect::<Vec<_>>());
    let rule = format!(
        "{scope} Use read_file to inspect the assignment and directly edit only files listed in files. Never edit read_only_dependencies. Re-read changes, verify against the criteria and address feedback. Do not disable tests. The coordinator runs project checks separately. After edits end with a short plain text summary, no patch or code. Only if the assigned files already satisfy every criterion, return {{\"ready\":true}}."
    );
    let answer = harness::developer::run(model, dir.path(), &prompt(setup, &task, &rule), setup)?;
    let edits = collect(dir.path(), &files, &dependencies)?;
    outbound::check(&json!(answer))?;
    if edits.is_empty() {
        let request = provider::object(answer.trim())?;
        ensure!(
            request.get("files").is_some() || request == json!({"ready":true}),
            "Нет правок или явного подтверждения готовности"
        );
        return Ok(request);
    }
    ensure!(
        temporary_workers::valid_text(&answer),
        "Нужно краткое описание правки"
    );
    Ok(json!({"summary":answer,"edits":edits}))
}

pub(super) fn inspect(
    model: &V,
    setup: &Setup,
    data: &V,
    rule: &str,
    project: Option<&tempfile::TempDir>,
) -> Result<V> {
    setup.validate("reviewer")?;
    outbound::check(data)?;
    let temp = tempfile::tempdir()?;
    let mut task = data.clone();
    let dir = project.unwrap_or(&temp).path();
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
    let rule = format!(
        "Read-only assignment. Use available evidence and files. End with exactly one JSON object. {rule}"
    );
    let answer = harness::developer::run(model, dir, &prompt(setup, &task, &rule), setup)?;
    let v = provider::object(
        answer
            .trim()
            .trim_start_matches("\x60\x60\x60json")
            .trim_end_matches("\x60\x60\x60")
            .trim(),
    )?;
    outbound::check(&v)?;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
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
