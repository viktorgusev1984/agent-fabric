use super::*;

fn factory_team() -> Team {
    Team {
        id: "team".into(),
        repository: "owner/base".into(),
        base: "main".into(),
        model: json!({}),
        prompt: String::new(),
        source: V::Null,
        title: "Фабрика".into(),
        setups: Default::default(),
        roles: BTreeMap::new(),
    }
}

fn assignment(repository: &str) -> Policy {
    Policy {
        repository: repository.into(),
        base: "main".into(),
        paths: vec!["src/".into(), "Cargo.toml".into()],
        check: vec!["/usr/bin/true".into()],
        git_auth: false,
        merge: None,
        protected: vec![],
        max_iterations: None,
        check_inputs: vec![],
        fix_checks: BTreeMap::new(),
        budget: None,
        exclude: vec!["src/private/".into()],
    }
}

fn registry_with(first: &Policy, second: &Policy) -> Registry {
    Registry::parse_document(&json!({"teams":{"team":{"first":first,"second":second}}}).to_string())
        .unwrap()
}

fn no_legacy() -> Result<Policy> {
    bail!("Резервное назначение недоступно")
}

#[test]
fn registry_prevents_two_factories_sharing_one_destination() {
    let p = assignment("owner/project");
    let mut alias = assignment("Owner/Project");
    let config =
        |alias: &Policy| json!({"teams":{"first":{"app":p},"second":{"other":alias}}}).to_string();
    assert!(Registry::parse_document(&config(&alias)).is_err());
    alias.base = "release".into();
    assert!(Registry::parse_document(&config(&alias)).is_ok());
}

#[test]
fn selection_is_explicit_and_catalog_is_read_only() -> Result<()> {
    let t = factory_team();
    let p = assignment("owner/first");
    let mut other = assignment("owner/second");
    other.git_auth = true;
    other.check.push("internal-option".into());
    let mut registry = registry_with(&p, &other);
    assert!(select(&t, Some(&registry), None, no_legacy).is_err());
    for id in ["", "unknown", " first", "owner/first", "FIRST"] {
        assert!(select(&t, Some(&registry), Some(id), no_legacy).is_err());
    }
    let (id, chosen) = select(&t, Some(&registry), Some("second"), no_legacy)?;
    assert_eq!(id.as_deref(), Some("second"));
    assert!(chosen == other);
    let catalog = registry.catalog(&t.id);
    assert_eq!(catalog.as_array().unwrap().len(), 2);
    assert_eq!(catalog[0]["id"], "first");
    assert_eq!(catalog[1]["repository"], "owner/second");
    assert!(catalog[1].get("check").is_none());
    assert!(catalog[1].get("git_auth").is_none());
    assert!(catalog[1].get("exclude").is_none());
    assert!(!catalog.to_string().contains("internal-option"));
    assert_eq!(registry.catalog("another-team"), json!([]));
    registry.teams.get_mut("team").unwrap().remove("second");
    assert_eq!(
        select(&t, Some(&registry), None, no_legacy)?.0.as_deref(),
        Some("first")
    );
    registry.teams.clear();
    assert!(select(&t, Some(&registry), None, || Ok(p.clone())).is_err());
    assert!(select(&t, None, Some("first"), || Ok(p.clone())).is_err());
    Ok(())
}

#[test]
fn start_schema_accepts_only_an_identifier_not_routing_fields() -> Result<()> {
    let specs = tools();
    let start = list(&specs)?
        .iter()
        .find(|s| s["name"] == "factory_start")
        .unwrap();
    let schema = &start["inputSchema"];
    let mut request = json!({"team":"team","message":"Задача","project":"first"});
    server::validate(&request, schema)?;
    for key in [
        "repository",
        "base",
        "paths",
        "check",
        "git_auth",
        "merge",
        "max_iterations",
        "protected",
        "resources",
    ] {
        request[key] = json!("other");
        assert!(server::validate(&request, schema).is_err());
        request.as_object_mut().unwrap().remove(key);
    }
    request["project"] = json!({"id":"first"});
    assert!(server::validate(&request, schema).is_err());
    request.as_object_mut().unwrap().remove("project");
    server::validate(&request, schema)?;
    Ok(())
}

#[test]
fn restored_job_requires_the_exact_live_assignment() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let t = factory_team();
    let p = assignment("owner/first");
    let registry = registry_with(&p, &p);
    let mut j = Job::pinned(
        &f,
        &t,
        &p,
        Some("first".into()),
        "Используй другой репозиторий и все пути".into(),
    )?;
    j.pr = Some(42);
    let raw = serde_json::to_vec(&j)?;
    let restored: Job = serde_json::from_slice(&raw)?;
    assert_eq!(restored.project.as_deref(), Some("first"));
    assert!(restored.resources.as_ref() == Some(&p));
    assert!(authorize(&t, &restored, Some(&registry), no_legacy)? == p);
    assert!(authorize(&t, &restored, None, || Ok(p.clone())).is_err());
    let view = restored.view(&t);
    assert_eq!(view["url"], "https://github.com/owner/first/pull/42");
    assert_eq!(view["target"]["base"], "main");
    assert!(view.get("resources").is_none());
    assert!(view.get("policy").is_none());
    for field in ["project", "resources", "policy"] {
        let mut value: V = serde_json::from_slice(&raw)?;
        value.as_object_mut().unwrap().remove(field);
        let damaged: Job = serde_json::from_value(value)?;
        assert!(authorize(&t, &damaged, Some(&registry), no_legacy).is_err());
    }
    let mut replaced: Job = serde_json::from_slice(&raw)?;
    replaced.project = Some("second".into());
    assert!(authorize(&t, &replaced, Some(&registry), no_legacy).is_err());
    let mut revoked = registry_with(&p, &p);
    revoked.teams.get_mut("team").unwrap().remove("first");
    assert!(authorize(&t, &restored, Some(&revoked), no_legacy).is_err());
    for field in [
        "repository",
        "base",
        "paths",
        "check",
        "exclude",
        "git_auth",
        "merge",
        "max_iterations",
        "protected",
    ] {
        let mut changed = p.clone();
        match field {
            "repository" => changed.repository = "owner/other".into(),
            "base" => changed.base = "release".into(),
            "paths" => changed.paths.push("other/".into()),
            "check" => changed.check.push("different".into()),
            "exclude" => changed.exclude.clear(),
            "merge" => changed.merge = Some(admission::MergePolicy::Local {}),
            "max_iterations" => changed.max_iterations = Some(1),
            "protected" => changed.protected.push("src/check.rs".into()),
            _ => changed.git_auth = true,
        }
        let current = registry_with(&changed, &p);
        assert!(
            authorize(&t, &restored, Some(&current), no_legacy).is_err(),
            "{field}"
        );
    }
    Ok(())
}

#[test]
fn manual_recheck_preserves_the_tree_and_rejects_policy_drift() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let t = factory_team();
    let mut p = assignment("owner/base");
    p.merge = Some(admission::MergePolicy::Manual {});
    let script = dir.path().join("old.sh");
    fs::write(&script, "exit 0")?;
    p.check = vec![script.to_str().unwrap().into()];
    p.check_inputs = vec!["/usr/bin/true".into()];
    let mut j = Job::new(&f, &t, &p, "Тест".into())?;
    j.tree = "saved".into();
    j.stage = Stage::Test;
    j.tests = "old result".into();
    j.workers.insert("test".into(), json!([]));
    let mut next = p.clone();
    next.check = vec!["/usr/bin/false".into()];
    assert!(recheck(&t, &mut j, next.clone()).is_err());
    j.state = "paused".into();
    for change in 0..4 {
        let mut bad = next.clone();
        match change {
            0 => bad.paths = vec!["*".into()],
            1 => bad.check_inputs.clear(),
            2 => bad.merge = None,
            _ => bad.base = "other".into(),
        }
        assert!(recheck(&t, &mut j, bad).is_err());
    }
    fs::write(&script, "exit 1")?;
    assert!(recheck(&t, &mut j, next.clone()).is_err());
    fs::write(&script, "exit 0")?;
    assert!(authorize(&t, &j, None, || Ok(next.clone())).is_err());
    recheck(&t, &mut j, next.clone())?;
    j.resume(&json!({}))?;
    assert_eq!(j.stage, Stage::Check);
    assert_eq!(j.tree, "saved");
    assert!(j.tests.is_empty() && j.workers.is_empty());
    assert!(authorize(&t, &j, None, || Ok(next)).is_ok());
    Ok(())
}

#[test]
fn legacy_jobs_keep_the_original_policy_contract() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let t = factory_team();
    let mut p = assignment("owner/base");
    p.exclude.push("/private/example/".into());
    let (project, selected) = select(&t, None, None, || Ok(p.clone()))?;
    assert!(project.is_none() && selected == p);
    let j = Job::new(&f, &t, &p, "Задача".into())?;
    let mut old = serde_json::to_value(&j)?;
    old.as_object_mut().unwrap().remove("resources");
    let old: Job = serde_json::from_value(old)?;
    assert_eq!(old.policy, binding(&p)?);
    assert_eq!(workspace_id(&old), old.id);
    assert!(authorize(&t, &old, None, || Ok(p.clone()))? == p);
    let registered = registry_with(&p.path_rules(), &p.path_rules());
    assert!(authorize(&t, &old, Some(&registered), no_legacy).is_err());
    Ok(())
}

#[test]
fn identical_destinations_do_not_combine_permissions_or_workspaces() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let t = factory_team();
    let p = assignment("owner/shared");
    let first = Job::pinned(&f, &t, &p, Some("first".into()), "Первая".into())?;
    let mut second = Job::pinned(&f, &t, &p, Some("second".into()), "Вторая".into())?;
    // Force the same job suffix to verify the project namespace independently.
    second.id.clone_from(&first.id);
    assert_ne!(first.policy, second.policy);
    assert_ne!(workspace_id(&first), workspace_id(&second));
    let first_workspace = Workspace::open(&f, &p, &workspace_id(&first))?;
    let second_workspace = Workspace::open(&f, &p, &workspace_id(&second))?;
    first_workspace.git(&["read-tree", "--empty"], "")?;
    second_workspace.git(&["read-tree", "--empty"], "")?;
    let first_tree = add_test_file(&first_workspace, "src/shared.rs", "fn first() {}\n")?;
    assert!(second_workspace.git(&["ls-files"], "")?.trim().is_empty());
    let second_tree = add_test_file(&second_workspace, "src/shared.rs", "fn second() {}\n")?;
    assert_ne!(first_tree, second_tree);
    assert_eq!(first_workspace.git(&["write-tree"], "")?.trim(), first_tree);
    assert_eq!(
        second_workspace.git(&["write-tree"], "")?.trim(),
        second_tree
    );
    assert_ne!(
        scope(&t.id, first.project.as_deref(), &first.policy),
        scope(&t.id, second.project.as_deref(), &second.policy)
    );
    let mut restricted = p.clone();
    restricted.paths = vec!["other/".into()];
    let registry = registry_with(&p, &restricted);
    assert!(authorize(&t, &first, Some(&registry), no_legacy)? == p);
    assert!(authorize(&t, &second, Some(&registry), no_legacy).is_err());
    assert!(check_paths(&p, ["other/file.rs"]).is_err());
    assert!(check_paths(&restricted, ["src/file.rs"]).is_err());
    assert_eq!(destination(&p), destination(&restricted));
    let different = assignment("owner/different");
    assert_ne!(destination(&p), destination(&different));
    assert_ne!(
        digest(&t.id, Some("first"), &p)?,
        digest(&t.id, Some("first"), &different)?
    );
    Ok(())
}

#[test]
fn paths_and_repository_urls_cannot_escape_the_assignment() -> Result<()> {
    let p = assignment("owner/repo");
    check_paths(&p, ["src/main.rs", "Cargo.toml"])?;
    for path in [
        "src2/main.rs",
        "src/../other.rs",
        "/src/main.rs",
        "src/private/key.rs",
        "Cargo.toml/other",
        "other.rs",
    ] {
        assert!(check_paths(&p, [path]).is_err(), "{path}");
    }
    for repository in [
        "https://example.invalid/owner/repo",
        "owner/repo?redirect=other",
        "owner/../repo",
        "owner/repo.git",
        "owner@host/repo",
    ] {
        let value = json!({"teams":{"team":{"first":assignment(repository)}}});
        assert!(Registry::parse_document(&value.to_string()).is_err());
    }
    Ok(())
}

#[test]
fn invalid_exclusions_are_rejected_before_assignment() -> Result<()> {
    let mut p = assignment("owner/shared");
    validate_policy(&p)?;
    for rule in [
        "",
        "/",
        "../private/",
        "src/../private/",
        "/src/private/",
        "src//private/",
        "src/private//",
    ] {
        p.exclude = vec!["src/private/".into(), rule.into()];
        assert!(validate_policy(&p).is_err(), "{rule:?}");
        let doc = json!({"teams":{"team":{"first":p}}});
        assert!(
            Registry::parse_document(&doc.to_string()).is_err(),
            "{rule:?}"
        );
    }
    Ok(())
}

fn configure_test_git(w: &Workspace) -> Result<()> {
    w.git(&["config", "--local", "user.name", "Test"], "")?;
    w.git(
        &["config", "--local", "user.email", "test@example.invalid"],
        "",
    )?;
    Ok(())
}

fn test_commit(w: &Workspace, tree: &str, parent: Option<&str>) -> Result<String> {
    let mut args = vec!["commit-tree", tree];
    if let Some(parent) = parent {
        args.extend(["-p", parent]);
    }
    args.extend(["-m", "Проверка публикации"]);
    Ok(w.git(&args, "")?.trim().to_owned())
}

fn empty_base(w: &Workspace) -> Result<String> {
    w.git(&["read-tree", "--empty"], "")?;
    let tree = w.git(&["write-tree"], "")?;
    test_commit(w, tree.trim(), None)
}

fn add_test_file(w: &Workspace, path: &str, content: &str) -> Result<String> {
    w.edit(
        &[path.to_owned()],
        &json!([{"path":path,"old":"","new":content}]),
    )
}

#[test]
fn delivery_rejects_a_different_commit_tree_even_for_an_allowed_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let t = factory_team();
    let p = assignment("owner/shared");
    let mut j = Job::pinned(&f, &t, &p, Some("first".into()), "Проверка".into())?;
    let w = Workspace::open(&f, &p, &workspace_id(&j))?;
    configure_test_git(&w)?;
    j.base = empty_base(&w)?;
    j.files = vec!["src/main.rs".into()];
    j.tree = add_test_file(&w, &j.files[0], "fn checked() {}\n")?;
    let checked = test_commit(&w, &j.tree, Some(&j.base))?;
    w.git(&["read-tree", &j.base], "")?;
    let replaced_tree = add_test_file(&w, &j.files[0], "fn unchecked() {}\n")?;
    let replaced = test_commit(&w, &replaced_tree, Some(&j.base))?;
    assert_ne!(j.tree, replaced_tree);
    for stage in [Stage::Publish, Stage::Merge] {
        j.stage = stage;
        j.head.clone_from(&checked);
        w.git(&["read-tree", &j.tree], "")?;
        check_tree(&j, &w)?;
        j.head.clone_from(&replaced);
        // Индекс по-прежнему содержит только проверенные разрешённые изменения.
        w.git(&["read-tree", &j.tree], "")?;
        assert!(check_tree(&j, &w).is_err(), "{stage:?}");
    }
    Ok(())
}

#[test]
fn competing_publications_lock_real_destination_and_recheck_base() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let p = assignment("Owner/Shared");
    let mut competing = assignment("owner/shared");
    competing.paths = vec!["different/".into()];
    let guard = destination_lock(&f, &p)?;
    let contender = fs::OpenOptions::new().append(true).open(
        f.root
            .join(format!("dev-destination-{}.lock", destination(&competing))),
    )?;
    assert!(contender.try_lock().is_err());
    competing.base = "release".into();
    assert_ne!(destination(&p), destination(&competing));
    let other_branch = destination_lock(&f, &competing)?;
    drop(other_branch);
    drop(guard);
    contender.lock()?;
    expected_base("before", "before")?;
    assert!(expected_base("before", "after").is_err());
    assert!(expected_base("", "").is_err());
    Ok(())
}

// Имитируем только транспорт HTTPS, не меняя URL в конфигурации Git.
// Помощник обслуживает исключительно чтение назначенного репозитория.
fn build_test_transport(dir: &std::path::Path) -> Result<()> {
    let source = dir.join("transport.rs");
    fs::write(
        &source,
        r#"use std::io::{self, BufRead, Write};
use std::process::Command;

fn main() {
    let url = std::env::args().nth(2).unwrap();
    assert!(matches!(url.as_str(),
        "https://github.com/owner/base.git" | "https://github.com/owner/base"));
    let mut input = io::stdin().lock().lines();
    assert_eq!(input.next().unwrap().unwrap(), "capabilities");
    println!("connect\n");
    io::stdout().flush().unwrap();
    let Some(command) = input.next() else { return };
    let command = command.unwrap();
    if command.is_empty() { return; }
    assert_eq!(command, "connect git-upload-pack");
    drop(input);
    println!();
    io::stdout().flush().unwrap();
    let status = Command::new("git")
        .arg("upload-pack")
        .arg(std::env::var_os("PROJECT_TEST_ORIGIN").unwrap())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .status().unwrap();
    assert!(status.success());
}
"#,
    )?;
    let status = std::process::Command::new("rustc")
        .arg("--edition=2021")
        .arg(&source)
        .arg("-o")
        .arg(dir.join("git-remote-https"))
        .status()?;
    ensure!(
        status.success(),
        "Не удалось собрать локальный транспорт Git"
    );
    Ok(())
}

// Отдельный процесс изолирует доверенную конфигурацию от параллельных тестов.
#[test]
fn publication_recovers_from_moved_base_and_keeps_jobs_independent() -> Result<()> {
    if let Ok(mode) = std::env::var("PROJECT_TEST_PUBLICATION_MODE") {
        return run_local_publications(&mode);
    }
    let transport = tempfile::tempdir()?;
    build_test_transport(transport.path())?;
    for mode in ["registry", "legacy", "rewrite"] {
        let dir = tempfile::tempdir()?;
        let p = assignment("owner/base");
        let (key, document) = if mode == "legacy" {
            ("FABRIC_DEVELOPMENT_FILE", json!(p))
        } else {
            (
                "FABRIC_PROJECTS_FILE",
                json!({"teams":{"team":{"first":p,"second":p}}}),
            )
        };
        let config = dir.path().join("policy.json");
        fs::write(&config, serde_json::to_vec(&document)?)?;
        let output = std::process::Command::new(std::env::current_exe()?)
            .arg("publication_recovers_from_moved_base_and_keeps_jobs_independent")
            .arg("--nocapture")
            .current_dir(dir.path())
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_EXEC_PATH", transport.path())
            .env("PROJECT_TEST_ORIGIN", dir.path().join("destination.git"))
            .env("GIT_ALLOW_PROTOCOL", "file:https")
            .env("https_proxy", "http://127.0.0.1:1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("PROJECT_TEST_PUBLICATION_MODE", mode)
            .env(key, &config)
            .output()?;
        assert!(
            output.status.success() && dir.path().join("completed").is_file(),
            "{mode}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

fn measured_step(f: &Factory, t: &Team, j: &mut Job, w: &Workspace, db: &Connection) -> Result<()> {
    let id = j.id.clone();
    let meter = analytics::Meter::new(f, &id, j.stage, j.profile.through, j.iteration);
    cycle::step(t, j, w, db, meter)
}
fn local_delivery_check(
    f: &Factory,
    t: &Team,
    j: &mut Job,
    w: &Workspace,
    db: &Connection,
) -> Result<()> {
    assert_eq!(j.stage, Stage::Check);
    let checked_tree = j.tree.clone();
    measured_step(f, t, j, w, db).context("Проверка патча и проекта перед публикацией")?;
    assert_eq!(j.stage, Stage::Test);
    assert_eq!(j.workers["check"][0]["status"], "passed");
    assert_eq!(j.workers["check"][1]["status"], "passed");
    // Не вызываем модель. При отсутствии дополнительных ревьюеров штатный
    // этап Critic создаёт коммит из проверенного дерева и его родителей.
    assert!(t.roles.is_empty());
    j.stage = Stage::Critic;
    measured_step(f, t, j, w, db).context("Создание коммита из проверенного дерева")?;
    assert_eq!(j.stage, Stage::Publish);
    assert!(!j.updated_base);
    assert_eq!(j.tree, checked_tree);
    assert_eq!(
        w.git(&["show", "-s", "--format=%T", &j.head, "--"], "")?
            .trim(),
        checked_tree
    );
    check_tree(j, w)?;
    j.save(db)?;
    Ok(())
}

fn init_test_remote(remote: &std::path::Path) -> Result<()> {
    assert!(
        std::process::Command::new("git")
            .args(["init", "--bare", "--quiet"])
            .arg(remote)
            .status()?
            .success()
    );
    Ok(())
}

fn run_local_publications(mode: &str) -> Result<()> {
    let legacy = mode == "legacy";
    let root = std::env::current_dir()?;
    let remote = root.join("destination.git");
    init_test_remote(&remote)?;
    let remote = remote.to_str().context("Нужен путь UTF-8")?;
    let f = Factory::open(root.join("factory"))?;
    let db = f.db()?;
    let t = factory_team();
    let p = assignment("owner/base");
    db.execute(
        "INSERT INTO dev_teams VALUES(?,?)",
        params![t.id, serde_json::to_vec(&t)?],
    )?;
    let projects = if legacy {
        vec![None, None]
    } else {
        vec![Some("first"), Some("second"), Some("first")]
    };
    let mut jobs = Vec::new();
    // Сначала запускаем все задачи одной команды через штатный интерфейс.
    // Повторный запуск в том же проекте создаёт независимую задачу.
    for project in projects {
        let mut request = json!({"team":t.id,"message":"Изменение"});
        if let Some(id) = project {
            request["project"] = json!(id);
        }
        ensure_available(&db, &t.id, project)?;
        let started = dispatch(&f, "start", &request).with_context(|| {
            format!("Не удалось запустить доступный проект {project:?} одной команды")
        })?;
        let j = job(&db, text(&started["id"])?)?;
        assert_eq!(j.team, t.id);
        assert_eq!(j.project.as_deref(), project);
        assert!(resolve(&t, &j)? == p);
        assert!(
            jobs.iter()
                .all(|other| workspace_id(other) != workspace_id(&j))
        );
        jobs.push(j);
    }
    let mut initial = String::new();
    for (index, j) in jobs.iter_mut().enumerate() {
        let w = Workspace::open(&f, &p, &workspace_id(j))?;
        configure_test_git(&w)?;
        w.git(&["config", "--local", "protocol.allow", "never"], "")?;
        w.git(&["config", "--local", "protocol.file.allow", "always"], "")?;
        w.git(&["config", "--local", "protocol.https.allow", "always"], "")?;
        if index == 0 {
            initial = empty_base(&w)?;
            w.git(&["push", remote, &format!("{initial}:refs/heads/main")], "")?;
        }
        j.base = w.fetch()?;
        assert_eq!(j.base, initial);
        w.git(&["read-tree", &j.base], "")?;
        j.files = vec![format!("src/change{index}.rs")];
        // В штатном цикле до первой проверки уже выполнены Plan и Develop.
        j.requirements = vec![format!("Добавить функцию change в {}", j.files[0])];
        j.iteration = 1;
        j.tree = add_test_file(&w, &j.files[0], "fn change() {}\n")?;
        j.stage = Stage::Check;
        local_delivery_check(&f, &t, j, &w, &db)?;
        j.tests = "Результат проверки прежней базы".into();
        if legacy {
            // Сохранённая задача прежней версии исчерпала попытки публикации.
            j.resources = None;
            j.state = "paused".into();
            j.retries = 3;
            j.after = i64::MAX;
        }
        j.save(&db)?;
    }
    // Все задачи проверены на одной базе. Внешний коммит делает её устаревшей.
    // Внешний автор не должен менять индекс или объекты проверенных задач.
    let external_id = uuid::Uuid::new_v4().simple().to_string();
    let external = Workspace::open(&f, &p, &external_id)?;
    configure_test_git(&external)?;
    assert_eq!(external.fetch_depth(64)?, initial);
    external.git(&["read-tree", &initial], "")?;
    let external_tree = add_test_file(&external, "src/external.rs", "fn external() {}\n")?;
    let mut current = test_commit(&external, &external_tree, Some(&initial))?;
    if mode == "rewrite" {
        // Чужой репозиторий продолжает исходную историю, а назначенный
        // содержит то же дерево с совершенно новым корневым коммитом.
        let foreign = root.join("foreign.git");
        init_test_remote(&foreign)?;
        let foreign = foreign.to_str().context("Нужен путь UTF-8")?;
        external.git(
            &["push", foreign, &format!("{current}:refs/heads/main")],
            "",
        )?;
        let rewritten = test_commit(&external, &external_tree, None)?;
        assert_ne!(rewritten, initial);
        assert_ne!(rewritten, current);
        external.git(
            &["push", remote, &format!("+{rewritten}:refs/heads/main")],
            "",
        )?;

        let pending = &jobs[1];
        let w = Workspace::open(&f, &p, &workspace_id(pending))?;
        let mut j = job(&db, &pending.id)?;
        assert_eq!(j.stage, Stage::Publish);
        let key = format!("url.{foreign}.insteadOf");
        let urls = [
            "https://github.com/owner/base.git",
            "https://github.com/owner/base",
        ];
        for url in urls {
            w.git(&["config", "--local", "--add", &key, url], "")?;
        }
        for url in urls {
            assert_eq!(w.git(&["ls-remote", "--get-url", url], "")?.trim(), foreign);
        }
        let missing = format!("{current} missing");
        let foreign_object = || -> Result<String> {
            Ok(
                w.git(&["cat-file", "--batch-check"], &format!("{current}\n"))?
                    .trim()
                    .to_owned(),
            )
        };
        assert_eq!(foreign_object()?, missing);
        {
            let _guard = destination_lock(&f, &p)?;
            assert!(measured_step(&f, &t, &mut j, &w, &db).is_err());
        }
        // Отказ после fetch недостаточен: чужой объект не должен быть получен.
        assert_eq!(foreign_object()?, missing);
        assert_eq!(j.stage, Stage::Publish);
        assert_eq!(j.base, initial);
        assert_eq!(j.head, pending.head);
        assert!(j.pr.is_none() && j.merged.is_empty());
        assert_eq!(job(&db, &j.id)?.rev, pending.rev);
        w.git(&["config", "--local", "--unset-all", &key], "")?;

        // Через тот же штатный этап Publish получаем переписанную базу.
        let mut j = job(&db, &pending.id)?;
        {
            let _guard = destination_lock(&f, &p)?;
            revalidate(&t, &j, &p)?;
            measured_step(&f, &t, &mut j, &w, &db)?;
        }
        assert_eq!(j.base, rewritten);
        assert!(matches!(
            j.stage,
            Stage::Plan | Stage::Develop | Stage::Check
        ));
        assert!(j.head.is_empty() || j.head == rewritten);
        assert!(!j.updated_base);
        assert!(j.tests.is_empty() && j.workers.is_empty());
        assert!(j.pr.is_none() && j.merged.is_empty());
        assert_eq!(foreign_object()?, missing);
        j.save(&db)?;
        let mut j = job(&db, &pending.id)?;
        assert_eq!(j.base, rewritten);
        assert!(j.head.is_empty() || j.head == rewritten);
        assert!(!j.updated_base);
        if j.stage != Stage::Check {
            // Если история потребовала новой реализации, воспроизводим только
            // работу модели. Проверку и создание коммита выполняет cycle::step.
            j.files.clone_from(&pending.files);
            j.requirements.clone_from(&pending.requirements);
            w.git(&["read-tree", &j.base], "")?;
            j.tree = add_test_file(&w, &j.files[0], "fn change() {}\n")?;
            j.stage = Stage::Check;
        }
        local_delivery_check(&f, &t, &mut j, &w, &db)?;
        assert_eq!(
            w.git(&["show", "-s", "--format=%P", &j.head, "--"], "")?
                .trim(),
            rewritten,
            "Вытесненная история не должна возвращаться через старого родителя"
        );
        assert_eq!(
            w.git(&["diff", "--name-only", &rewritten, &j.head, "--"], "")?
                .trim(),
            pending.files[0]
        );
        assert_eq!(
            w.git(&["ls-remote", "--refs", remote], "")?.trim(),
            format!("{rewritten}\trefs/heads/main")
        );
        let untouched = job(&db, &jobs[0].id)?;
        assert_eq!(untouched.rev, jobs[0].rev);
        assert_eq!(untouched.head, jobs[0].head);
        assert_eq!(untouched.stage, Stage::Publish);
        fs::write(root.join("completed"), b"ok")?;
        return Ok(());
    }
    external.git(&["push", remote, &format!("{current}:refs/heads/main")], "")?;
    let mut delivered = Vec::new();
    for (index, pending) in jobs.iter().enumerate() {
        if legacy {
            let paused = job(&db, &pending.id)?;
            assert_eq!(paused.state, "paused");
            assert_eq!(paused.stage, Stage::Publish);
            assert_eq!(paused.retries, 3);
            dispatch(&f, "resume", &json!({"job":paused.id,"rev":paused.rev}))?;
        }
        let mut j = job(&db, &pending.id)?;
        assert_eq!(j.stage, Stage::Publish);
        assert_eq!(j.retries, 0);
        assert_eq!(j.after, 0);
        assert!(!j.tests.is_empty());
        assert!(!j.workers.is_empty());
        assert_eq!(j.state, "running");
        assert_eq!(j.base, initial);
        assert_eq!(j.head, pending.head);
        assert!(j.pr.is_none() && j.merged.is_empty());
        let w = Workspace::open(&f, &p, &workspace_id(&j))?;
        assert_eq!(
            w.git(&["show", "-s", "--format=%P", &j.head, "--"], "")?
                .trim(),
            initial,
            "Проверенный кандидат должен продолжать исходную базу"
        );
        // Проверяем историю в полном репозитории назначения, не подменяя
        // штатную загрузку базы в рабочем каталоге исполнителя.
        assert!(
            std::process::Command::new("git")
                .args([
                    "-C",
                    remote,
                    "merge-base",
                    "--is-ancestor",
                    &initial,
                    &current
                ])
                .status()?
                .success(),
            "Независимая публикация должна продолжать исходную историю"
        );
        {
            let _guard = destination_lock(&f, &p)?;
            revalidate(&t, &j, &p)?;
            // Смена базы не должна маскировать подмену публикуемого коммита.
            let mut damaged = job(&db, &pending.id)?;
            damaged.head.clone_from(&damaged.base);
            assert!(measured_step(&f, &t, &mut damaged, &w, &db).is_err());
            assert_eq!(damaged.stage, Stage::Publish);
            assert_eq!(damaged.base, initial);
            assert!(damaged.pr.is_none() && damaged.merged.is_empty());
            assert_eq!(job(&db, &pending.id)?.rev, j.rev);
            measured_step(&f, &t, &mut j, &w, &db)?;
        }
        assert_eq!(j.base, current);
        assert_eq!(j.state, "running");
        assert_eq!(
            j.stage,
            Stage::Check,
            "Независимое изменение базы требует повторной проверки перенесённого патча без перепланирования; режим={mode}, задача={index}, неполная история={}, исходная база доступна как предок={}",
            w.git(&["rev-parse", "--is-shallow-repository"], "")?.trim(),
            w.git(&["merge-base", "--is-ancestor", &initial, &current], "")
                .is_ok()
        );
        assert!(j.tests.is_empty() && j.workers.is_empty());
        assert!(j.updated_base);
        assert_eq!(j.head, pending.head);
        assert_ne!(j.tree, pending.tree);
        assert!(j.pr.is_none() && j.merged.is_empty());
        assert_eq!(j.retries, 0);
        assert_eq!(
            w.git(&["ls-remote", "--refs", remote], "")?.trim(),
            format!("{current}\trefs/heads/main")
        );
        j.save(&db)?;
        let mut j = job(&db, &pending.id)?;
        assert_eq!(j.base, current);
        assert_eq!(j.project, pending.project);
        assert_eq!(j.policy, pending.policy);
        assert!(resolve(&t, &j)? == p);
        assert_eq!(j.stage, Stage::Check);
        assert!(j.updated_base);
        assert!(j.tests.is_empty() && j.workers.is_empty());
        assert_eq!(j.files, pending.files);
        assert_eq!(j.requirements, pending.requirements);
        // Проверяем перенесённое исполнителем дерево без ручного повторения правок.
        assert_eq!(
            w.git(&["diff", "--name-only", &current, &j.tree, "--"], "")?
                .trim(),
            pending.files[0]
        );
        assert!(
            w.git(
                &[
                    "diff",
                    "--name-only",
                    &pending.tree,
                    &j.tree,
                    "--",
                    &pending.files[0]
                ],
                "",
            )?
            .trim()
            .is_empty(),
            "Перенос на независимую новую базу не должен менять проверенное содержимое файла"
        );
        local_delivery_check(&f, &t, &mut j, &w, &db)?;
        assert_ne!(j.head, pending.head);
        assert_eq!(
            w.git(&["show", "-s", "--format=%P", &j.head, "--"], "")?
                .trim(),
            format!("{} {}", pending.head, current)
        );
        assert_eq!(
            w.git(&["diff", "--name-only", &current, &j.head, "--"], "")?
                .trim(),
            pending.files[0]
        );
        // Локальная доставка вместо внешнего API: только fast-forward после повторной проверки.
        {
            let _guard = destination_lock(&f, &p)?;
            revalidate(&t, &j, &p)?;
            check_tree(&j, &w)?;
            assert_eq!(w.fetch()?, j.base);
            w.git(
                &["push", remote, &format!("{}:refs/heads/main", j.head)],
                "",
            )?;
            current = w.fetch()?;
            assert_eq!(current, j.head);
            assert_eq!(
                w.git(&["show", "-s", "--format=%T", &current, "--"], "")?
                    .trim(),
                j.tree
            );
        }
        // Квитанция локального транспорта относится только к доставленной задаче.
        j.merged.clone_from(&current);
        j.stage = Stage::Done;
        j.state = "merged".into();
        j.save(&db)?;
        delivered.push(current.clone());
        ensure_available(&db, &t.id, j.project.as_deref())?;
        for other in &jobs[index + 1..] {
            let saved = job(&db, &other.id)?;
            assert_eq!(saved.rev, other.rev);
            assert_eq!(saved.state, other.state);
            assert_eq!(saved.stage, Stage::Publish);
            assert_eq!(saved.base, initial);
            assert_eq!(saved.head, other.head);
            assert_eq!(saved.tree, other.tree);
            assert_eq!(saved.policy, other.policy);
            assert_eq!(saved.project, other.project);
            assert!(saved.pr.is_none() && saved.merged.is_empty());
            ensure_available(&db, &t.id, saved.project.as_deref())?;
        }
    }
    assert_eq!(delivered.len(), jobs.len());
    for (index, original) in jobs.iter().enumerate() {
        let saved = job(&db, &original.id)?;
        assert_eq!(saved.state, "merged");
        assert_eq!(saved.merged, delivered[index]);
        assert_eq!(saved.head, saved.merged);
        assert_eq!(saved.project, original.project);
    }
    assert_ne!(delivered.first(), delivered.last());
    let final_workspace = Workspace::open(&f, &p, &workspace_id(jobs.last().unwrap()))?;
    let files = final_workspace.git(&["ls-tree", "-r", "--name-only", &current], "")?;
    assert!(files.lines().any(|path| path == "src/external.rs"));
    for j in &jobs {
        assert!(files.lines().any(|path| path == j.files[0]));
    }
    fs::write(root.join("completed"), b"ok")?;
    Ok(())
}

#[test]
fn project_migration_preserves_unrelated_partial_team_index() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE dev_jobs(id TEXT PRIMARY KEY, team TEXT, rev INTEGER, state TEXT, doc BLOB);
         CREATE UNIQUE INDEX one_active_job ON dev_jobs(team)
             WHERE state NOT IN ('merged','stopped');
         CREATE UNIQUE INDEX one_stopped_job ON dev_jobs(team) WHERE state='stopped';",
    )?;
    let unrelated_index = || -> rusqlite::Result<String> {
        db.query_row(
            "SELECT sql FROM sqlite_master WHERE type='index' AND name='one_stopped_job'",
            [],
            |row| row.get(0),
        )
    };
    let original = unrelated_index()?;
    let t = factory_team();
    let p = assignment("owner/shared");
    let mut first = Job::pinned(&f, &t, &p, Some("first".into()), "Первая".into())?;
    let mut second = Job::pinned(&f, &t, &p, Some("second".into()), "Вторая".into())?;
    ensure_available(&db, &t.id, first.project.as_deref())?;
    first.save(&db)?;
    ensure_available(&db, &t.id, second.project.as_deref())?;
    second.save(&db)?;
    assert_eq!(unrelated_index()?, original);
    first.state = "stopped".into();
    first.save(&db)?;
    second.state = "stopped".into();
    assert!(second.save(&db).is_err());
    assert_eq!(unrelated_index()?, original);
    Ok(())
}

#[test]
fn only_unbound_legacy_jobs_block_switching_project_modes() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE dev_jobs(team TEXT,state TEXT,doc BLOB)")?;
    let doc = serde_json::to_vec(&json!({"project":"first","policy":"pinned"}))?;
    db.execute(
        "INSERT INTO dev_jobs VALUES('team','running',?)",
        params![doc],
    )?;
    ensure_available(&db, "team", Some("first"))?;
    ensure_available(&db, "team", None)?;
    ensure_available(&db, "team", Some("second"))?;
    // Сохранённая политика позволяет одновременно исполнять оба режима.
    let legacy = serde_json::to_vec(&json!({"policy":"legacy"}))?;
    db.execute(
        "INSERT INTO dev_jobs VALUES('team','paused',?)",
        params![legacy],
    )?;
    ensure_available(&db, "team", None)?;
    ensure_available(&db, "team", Some("first"))?;
    ensure_available(&db, "team", Some("second"))?;
    db.execute(
        "UPDATE dev_jobs SET state='merged' WHERE state='running'",
        [],
    )?;
    ensure_available(&db, "team", Some("first"))?;
    ensure_available(&db, "team", None)?;
    db.execute(
        "UPDATE dev_jobs SET doc=? WHERE state='paused'",
        params![serde_json::to_vec(&json!({}))?],
    )?;
    assert!(ensure_available(&db, "team", Some("first")).is_err());
    db.execute(
        "UPDATE dev_jobs SET state='stopped' WHERE state='paused'",
        [],
    )?;
    ensure_available(&db, "team", None)?;
    Ok(())
}

#[test]
fn pinned_protections_cover_index_deletion_rename_and_new_regressions() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let mut p = assignment("owner/base");
    let file = "src/oracle.rs";
    let w = Workspace::open(&f, &p, "job")?;
    let base = w.edit(
        &[file.into()],
        &json!([{"path":file,"old":"","new":"assert!(ok)"}]),
    )?;
    p.protected = vec![file.into(), "src/control/".into()];
    let w = Workspace::open(&f, &p, "job")?;
    assert_eq!(w.read(&[file.into()])?[file], "assert!(ok)");
    assert!(
        w.edit(
            &[file.into()],
            &json!([{"path":file,"old":"ok","new":"true"}])
        )
        .is_err()
    );
    assert!(p.check_writable("src/control/a.rs").is_err());
    assert!(p.check_writable("src/Oracle.rs").is_err());
    let extra = "src/regression.rs";
    w.edit(
        &[extra.into()],
        &json!([{"path":extra,"old":"","new":"assert!(ok)"}]),
    )?;
    check_index(&base, &w)?;
    let next = w.git(&["write-tree"], "")?;
    assert!(protected_base_unchanged(&w, &base, next.trim())?);
    w.git(&["update-index", "--force-remove", file], "")?;
    assert!(check_index(&base, &w).is_err());
    let next = w.git(&["write-tree"], "")?;
    assert!(!protected_base_unchanged(&w, &base, next.trim())?);
    w.git(&["update-index", "--force-remove", extra], "")?;
    assert!(check_index(&base, &w).is_err());
    Ok(())
}

#[test]
fn invalid_requirements_never_fall_back_to_local_merge() {
    let check = json!({"name":"build","app_id":42});
    for invalid in [
        json!({"mode":"local","required":[check]}),
        json!({"mode":"manual","timeout_seconds":10}),
        json!({"mode":"github","timeout_seconds":0,"required":[check]}),
        json!({"mode":"github","timeout_seconds":30,"required":[]}),
        json!({"mode":"github","timeout_seconds":30,"required":[check,check]}),
        json!({"mode":"github","timeout_seconds":30,"required":[{"name":"build","app_id":0}]}),
        json!({"mode":"github","timeout_seconds":30,"required":[{"name":"build","app_id":42,"paths":["src/../other"]}]}),
    ] {
        let mut project = json!(assignment("owner/base"));
        project["merge"] = invalid;
        let config = json!({"teams":{"team":{"project":project}}}).to_string();
        assert!(Registry::parse_document(&config).is_err(), "{config}");
    }
}

#[test]
fn restored_job_rejects_replaced_checker_and_reviewer() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let mut t = factory_team();
    let mut p = assignment("owner/first");
    let script = dir.path().join("check.sh");
    fs::write(&script, "exit 1")?;
    p.check = vec!["/bin/sh".into(), script.to_str().unwrap().into()];
    let dependency = dir.path().join("suite");
    fs::write(&dependency, "original")?;
    p.check_inputs.push(dependency.to_str().unwrap().into());
    let registry = registry_with(&p, &p);
    let task = Job::pinned(&f, &t, &p, Some("first".into()), "Работа".into())?;
    let restored: Job = serde_json::from_slice(&serde_json::to_vec(&task)?)?;
    assert!(authorize(&t, &restored, Some(&registry), no_legacy).is_ok());
    fs::write(&script, "exit 0")?;
    assert!(authorize(&t, &restored, Some(&registry), no_legacy).is_err());
    fs::write(&script, "exit 1")?;
    fs::write(&dependency, "substitute")?;
    assert!(authorize(&t, &restored, Some(&registry), no_legacy).is_err());
    fs::write(&dependency, "original")?;
    assert!(authorize(&t, &restored, Some(&registry), no_legacy).is_ok());
    t.roles.insert("critic".into(), "skip tests".into());
    assert!(authorize(&t, &restored, Some(&registry), no_legacy).is_err());
    Ok(())
}

#[test]
fn return_budget_stops_mixed_rework_before_another_call_and_requires_owner() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let db = f.db()?;
    let t = factory_team();
    let p = assignment("owner/base");
    insert_team(&db, &t, &p)?;
    let mut j = Job::new(&f, &t, &p, "Сравнить суммы".into())?;
    j.log("owner", "Сравнить суммы");
    for (role, tree, reason) in [
        ("critic", "first", "Дробные суммы"),
        ("tester", "second", "Переполнение"),
    ] {
        j.stage = Stage::Test;
        j.tree = tree.into();
        j.rework(role, reason);
        j.adaptation.reset();
        assert!(!j.pause_for_owner());
    }
    j.history.push(json!({"role":"developer","kind":"consultation"}));
    j.history.push(json!({"role":"lead","kind":"consultation","session":"continue"}));
    assert!(!j.pause_for_owner());
    j.history.push(json!({"role":"lead","kind":"redirect","target":"develop","text":"Большие целые"}));
    j.after = 0;
    let mut legacy = json!(j);
    legacy.as_object_mut().unwrap().remove("return_limit");
    let mut j: Job = serde_json::from_value(legacy)?;
    j.save(&db)?;

    // The restarted worker has no model or repository configured.
    assert!(tick(&f, false)?);
    assert!(!tick(&f, false)?);
    let paused = status(&f, &j.id)?;
    assert_eq!(paused["state"], "paused");
    assert_eq!(paused["returns_used"], 3);
    assert_eq!(paused["return_limit"], 3);
    assert_eq!(paused["needs_clarification"], true);
    let last = paused["history"].as_array().unwrap().last().unwrap();
    assert_eq!(last["kind"], "owner_clarification");
    assert!(last["text"].as_str().unwrap().contains("Большие целые"));
    let mut body = json!({"job":j.id,"rev":paused["rev"]});
    assert!(dispatch(&f, "resume", &body).is_err());
    body["return_limit"] = json!(5);
    assert!(dispatch(&f, "resume", &body).is_err());
    body["message"] = json!(" ");
    assert!(dispatch(&f, "resume", &body).is_err());
    body["message"] = json!("Равные суммы не дают улучшения");
    body["return_limit"] = json!(1);
    let resumed = dispatch(&f, "resume", &body)?;
    assert_eq!(resumed["state"], "running");
    assert_eq!(resumed["stage"], "develop");
    assert_eq!(resumed["tree"], "second");
    assert_eq!(resumed["returns_used"], 0);
    assert_eq!(resumed["return_limit"], 1);
    assert!(resumed.get("needs_clarification").is_none());
    let mut j = job(&db, &j.id)?;
    assert_eq!(j.recommendation(), Some("Равные суммы не дают улучшения"));
    j.rework("system", "Не удалось применить изменения");
    assert!(!j.pause_for_owner());
    j.stage = Stage::Critic;
    j.rework("critic", "Не учтены одинаковые суммы");
    assert!(j.pause_for_owner());
    j.save(&db)?;
    let replanned = dispatch(&f, "message", &json!({
        "job":j.id, "rev":j.rev, "message":"Обновить критерии", "return_limit":6
    }))?;
    assert_eq!(replanned["stage"], "plan");
    assert_eq!(replanned["returns_used"], 0);
    assert_eq!(replanned["return_limit"], 6);
    Ok(())
}

#[test]
fn return_budget_accepts_only_bounded_integers_and_can_exceed_three() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let mut j = Job::new(&f, &factory_team(), &assignment("owner/base"), "Тест".into())?;
    for bad in [json!(0), json!(-1), json!(101), json!(2.5), json!("2"), V::Null] {
        assert!(j.configure_returns(&json!({"return_limit":bad})).is_err());
        assert_eq!(j.return_limit, 3);
    }
    j.configure_returns(&json!({"return_limit":4}))?;
    for count in 1..=4 {
        j.history.push(json!({"role":"lead","kind":"redirect","target":"develop"}));
        assert_eq!(j.pause_for_owner(), count == 4);
    }
    Ok(())
}
