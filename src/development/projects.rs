//! Trusted assignments are read from the server, never from model output.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Registry {
    teams: BTreeMap<String, BTreeMap<String, Policy>>,
}

pub(super) fn valid_rule(rule: &str) -> bool {
    let path = rule.strip_suffix('/').unwrap_or(rule);
    workspace::valid(path)
}

fn validate_rules(p: &Policy) -> Result<()> {
    ensure!(
        (p.whole_project() || p.paths.iter().all(|rule| valid_rule(rule)))
            && p.exclude.iter().all(|rule| valid_rule(rule)),
        "Некорректное правило разрешения или исключения пути"
    );
    Ok(())
}

fn validate_assignment(p: &Policy) -> Result<()> {
    validate_policy(p)?;
    validate_rules(p)
}

impl Registry {
    fn parse_document(raw: &str) -> Result<Self> {
        let registry: Self = serde_json::from_value(parse(raw)?)?;
        let mut owners = HashMap::new();
        for (team, projects) in &registry.teams {
            ensure!(
                re!(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,127}$").is_match(team),
                "Некорректный идентификатор фабрики"
            );
            for (id, p) in projects {
                ensure!(
                    re!(r"^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$").is_match(id),
                    "Некорректный идентификатор проекта"
                );
                validate_assignment(p)?;
                ensure!(
                    owners
                        .insert(destination(p), team)
                        .is_none_or(|owner| owner == team),
                    "Один проект назначен нескольким фабрикам"
                );
                ensure!(
                    !p.repository.to_ascii_lowercase().ends_with(".git"),
                    "Укажите репозиторий без суффикса .git"
                );
            }
        }
        Ok(registry)
    }

    pub(super) fn catalog(&self, team: &str) -> V {
        let entries = self
            .teams
            .get(team)
            .into_iter()
            .flat_map(|projects| projects.iter())
            .map(|(id, p)| {
                let mut entry = public_target(p);
                entry["id"] = json!(id);
                entry
            })
            .collect();
        V::Array(entries)
    }
}

pub(super) fn registry() -> Result<Option<Registry>> {
    let Some(path) = std::env::var_os("FABRIC_PROJECTS_FILE") else {
        return Ok(None);
    };
    let raw = read_limited(fs::File::open(path)?, 1024 * 1024)?;
    Registry::parse_document(&raw)
        .map(Some)
        .map_err(|_| Status(422, "Проверьте доверенный реестр проектов").into())
}

pub(super) fn public_target(p: &Policy) -> V {
    let checks: BTreeMap<_,_> = p.fix_checks.iter().map(|(id, suite)| (id, suite.public())).collect();
    json!({"repository":p.repository,"base":p.base,"paths":p.paths,"merge":p.merge_policy(),"max_iterations":p.max_iterations,"fix_checks":checks,"budget":p.budget})
}

pub(super) fn select(
    t: &Team,
    registry: Option<&Registry>,
    choice: Option<&str>,
    legacy: impl FnOnce() -> Result<Policy>,
) -> Result<(Option<String>, Policy)> {
    if let Some(registry) = registry {
        let entries = registry
            .teams
            .get(&t.id)
            .context("Для фабрики не назначены проекты")?;
        let id = match choice {
            Some(id) => id,
            None if entries.len() == 1 => entries.keys().next().unwrap().as_str(),
            None => bail!("Выберите один доступный проект явно"),
        };
        let p = entries.get(id).context("Проект не назначен этой фабрике")?;
        validate_assignment(p)?;
        return Ok((Some(id.to_owned()), p.clone()));
    }
    ensure!(choice.is_none(), "Проект отсутствует в реестре");
    let p = legacy()?;
    validate_assignment(&p.path_rules())?;
    ensure!(
        t.repository == p.repository && t.base == p.base,
        "Настройки изменились. Создайте новую фабрику"
    );
    Ok((None, p))
}

// В старых базах уникальность действовала на команду или на пару команда-проект.
// Сохраняем имя индекса, чтобы повторная инициализация базы через
// CREATE UNIQUE INDEX IF NOT EXISTS не восстановила прежнее ограничение.
pub(super) fn migrate_open_job_index(db: &Connection) -> Result<()> {
    let tx = db
        .is_autocommit()
        .then(|| engine::transaction(db))
        .transpose()?;
    let indexes = db
        .prepare(
            "SELECT i.name, s.sql FROM pragma_index_list('dev_jobs') AS i
             JOIN sqlite_master AS s ON s.type='index' AND s.name=i.name
             WHERE i.origin='c' AND i.[unique]=1 AND i.partial=1
               AND s.tbl_name='dev_jobs'",
        )?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (name, sql) in indexes {
        // Другие частичные ограничения команды не относятся к открытым задачам.
        // Регистр SQL-ключевых слов несущественен, но значения состояний точны.
        if !re!(r"(?x)
            (?i:\bon\s+dev_jobs\s*\(\s*team\s*
              (?:,\s*coalesce\s*\(\s*json_extract\s*\(
                \s*cast\s*\(\s*doc\s+as\s+text\s*\)\s*,\s*'(?-i:\$\.project)'\s*
              \)\s*,\s*''\s*\)\s*)?
            \)\s*where\s+state\s+not\s+in)
            \s*\(\s*'merged'\s*,\s*'stopped'\s*\)\s*;?\s*$")
        .is_match(&sql)
        {
            continue;
        }
        let name = name.replace('"', "\"\"");
        db.execute_batch(&format!(
            r#"DROP INDEX "{name}";
               CREATE INDEX "{name}" ON dev_jobs(team) WHERE state NOT IN ('merged','stopped');"#
        ))?;
    }
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok(())
}

// Задачи из старых баз без привязки нельзя смешивать с другим режимом назначения.
pub(super) fn ensure_available(db: &Connection, team: &str, project: Option<&str>) -> Result<()> {
    #[derive(Deserialize)]
    struct Active {
        #[serde(default)]
        project: Option<String>,
        #[serde(default)]
        policy: String,
    }
    migrate_open_job_index(db)?;
    let mut query = db.prepare(
        "SELECT CAST(doc AS BLOB) FROM dev_jobs WHERE team=? AND state NOT IN ('merged','stopped')",
    )?;
    for row in query.query_map([team], |r| r.get::<_, Vec<u8>>(0))? {
        let active: Active = serde_json::from_slice(&row?)?;
        let mixed = project.is_none() != active.project.is_none();
        // Без сохранённой привязки нельзя безопасно разграничить старый
        // режим и назначения реестра.
        if mixed && active.policy.is_empty() {
            return Err(conflict(
                "Завершите старую задачу без привязки перед сменой режима проектов",
            ));
        }
    }
    Ok(())
}

pub(super) fn digest(team: &str, project: Option<&str>, p: &Policy) -> Result<String> {
    match project {
        Some(id) => Ok(hash(&json!(["development-project-v1", team, id, p]))),
        None => binding(p),
    }
}

pub(super) fn scope(team: &str, project: Option<&str>, digest: &str) -> String {
    match project {
        Some(id) => format!("project:{}", hash(&json!([team, id, digest]))),
        None => team.to_owned(),
    }
}

pub(super) fn workspace_id(j: &Job) -> String {
    match &j.project {
        Some(id) => hash(&json!(["workspace-v1", j.team, id, j.policy, j.id])),
        None => j.id.clone(),
    }
}

fn authorize(
    t: &Team,
    j: &Job,
    registry: Option<&Registry>,
    legacy: impl FnOnce() -> Result<Policy>,
) -> Result<Policy> {
    ensure!(
        t.id == j.team && !j.policy.is_empty(),
        "Нет привязки задачи"
    );
    ensure!(
        registry.is_some() == j.project.is_some(),
        "Назначение проекта отсутствует или отозвано"
    );
    if j.project.is_some() {
        ensure!(j.resources.is_some(), "Не сохранены ресурсы проекта");
    }
    let (_, p) = select(t, registry, j.project.as_deref(), legacy)?;
    ensure!(
        digest(&t.id, j.project.as_deref(), &p)? == j.policy
            && j.resources.as_ref().is_none_or(|saved| saved == &p),
        "Назначение или права проекта изменились"
    );
    evaluator::verify(t, &p, j)?;
    Ok(p)
}

// Owner opt-in only. Revalidate the old contract before adopting a new
// local runner. Never reuse results or change the job's permissions.
pub(super) fn recheck(t: &Team, j: &mut Job, p: Policy) -> Result<()> {
    ensure!(
        j.state == "paused" && !j.needs_owner()
            && matches!(j.stage, Stage::Check | Stage::Test | Stage::Critic)
            && !j.tree.is_empty() && j.pr.is_none() && j.head.is_empty()
            && j.improvement.is_none() && j.fix_check.is_none() && j.project.is_none()
            && matches!(p.merge_policy(), admission::MergePolicy::Manual {}),
        "Смена проверки доступна только на паузе до публикации с ручным слиянием"
    );
    let old = j.evaluator.as_ref().context("Нет версии проверки")?.clone();
    let mut allowed = authorize(t, j, None, || {
        j.resources.clone().context("Нет сохранённых настроек проверки")
    })?;
    ensure!(p.check_inputs.starts_with(&allowed.check_inputs),
        "Нельзя удалить зависимости исходной проверки");
    allowed.check.clone_from(&p.check);
    allowed.check_inputs.clone_from(&p.check_inputs);
    ensure!(allowed == p, "Можно изменить только команду проверки и добавить зависимости");
    let new = evaluator::fingerprint(t, &p, j.strong.as_ref())?;
    ensure!(new != old, "Проверка не изменилась");
    j.policy = binding(&p)?;
    j.resources = Some(p);
    j.evaluator = Some(new.clone());
    // Separate this mixed run from jobs executed under a single contract.
    j.profile.version = Some(hash(&json!([j.profile.version, "recheck", new]))[..12].to_owned());
    j.tests.clear();
    j.patch = None;
    j.workers.clear();
    j.stage = Stage::Check;
    j.log("system", "Обновлена проектная проверка. Повторяю скрипт и рецензирование сохранённого дерева.");
    let event = j.history.last_mut().unwrap();
    event["kind"] = json!("project_recheck");
    event["previous_evaluator"] = json!(old);
    event["evaluator"] = json!(new);
    Ok(())
}

pub(super) fn resolve(t: &Team, j: &Job) -> Result<Policy> {
    if let Some(signal) = &j.improvement {
        // Maintenance uses only the original factory policy and its own
        // independently authenticated restriction, never a project entry.
        ensure!(
            j.project.is_none(),
            "Проект не может назначать обслуживание"
        );
        let mut p = authorize(t, j, None, policy)?;
        signal.restrict(t, &mut p)?;
        return Ok(p);
    }
    let registry = registry()?;
    authorize(t, j, registry.as_ref(), policy)
}

pub(super) fn revalidate(t: &Team, j: &Job, active: &Policy) -> Result<()> {
    let current = resolve(t, j)?;
    ensure!(
        &current == active,
        "Ресурсы изменились во время выполнения задачи"
    );
    Ok(())
}

fn matches_path(rule: &str, path: &str) -> bool {
    path == rule || (rule.ends_with('/') && path.starts_with(rule))
}

pub(super) fn check_paths<'a>(p: &Policy, paths: impl IntoIterator<Item = &'a str>) -> Result<()> {
    validate_rules(p)?;
    for path in paths {
        ensure!(
            workspace::valid(path)
                && (p.whole_project() || p.paths.iter().any(|rule| matches_path(rule, path)))
                && !p.exclude.iter().any(|rule| matches_path(rule, path)),
            "Путь за пределами назначения проекта"
        );
    }
    Ok(())
}

// Workspace формирует адрес из доверенной политики. Проверяем конфигурацию
// тем же Git и в том же каталоге, включая системные и условные подключения.
// Читаем только имена параметров: значения могут содержать данные авторизации.
pub(super) fn check_remote(w: &Workspace) -> Result<()> {
    let keys = w
        .git(
            &["config", "--includes", "--null", "--name-only", "--list"],
            "",
        )
        .map_err(|_| Status(422, "Не удалось проверить назначение Git"))?;
    for key in keys.split_terminator('\0') {
        let key = key.to_ascii_lowercase();
        let rewrite = key.starts_with("url.")
            && (key.ends_with(".insteadof") || key.ends_with(".pushinsteadof"));
        let push_override = key.starts_with("remote.") && key.ends_with(".pushurl");
        ensure!(
            !rewrite && !push_override,
            "Перенаправление адреса Git запрещено политикой проекта"
        );
    }
    Ok(())
}

pub(super) fn fetch(t: &Team, j: &Job, w: &Workspace) -> Result<String> {
    revalidate(t, j, &w.policy)?;
    check_remote(w)?;
    // Publication needs enough history to prove ancestry across concurrent merges.
    let actual = w.fetch_depth(64)?;
    revalidate(t, j, &w.policy)?;
    ensure!(valid_oid(&actual), "Не получен точный коммит базовой ветки");
    Ok(actual)
}

pub(super) fn valid_oid(value: &str) -> bool {
    re!(r"^(?:[0-9a-f]{40}|[0-9a-f]{64})$").is_match(value)
}

// Проверяем обе стороны переименования и сохраняем границы имён через NUL.
pub(super) fn changed_paths(base: &str, w: &Workspace) -> Result<String> {
    let changed = w.git(
        &[
            "--no-replace-objects",
            "diff",
            "--cached",
            "--no-renames",
            "--no-ext-diff",
            "--ignore-submodules=none",
            "--name-only",
            "-z",
            base,
            "--",
        ],
        "",
    )?;
    Ok(changed)
}

fn check_index(base: &str, w: &Workspace) -> Result<()> {
    let changed = changed_paths(base, w)?;
    let paths: Vec<_> = changed.split_terminator('\0').collect();
    check_paths(&w.policy.path_rules(), paths.iter().copied())?;
    // Workspace remains authoritative for additional protected-file rules.
    for path in paths {
        w.policy.check_writable(path)?;
        // Index validation reads local files without building a model prompt.
        w.recovery_snapshot(&[path.to_owned()])?;
    }
    Ok(())
}

pub(super) fn check_tree(j: &Job, w: &Workspace) -> Result<()> {
    if matches!(j.stage, Stage::Publish | Stage::Merge) {
        check_remote(w)?;
        ensure!(
            valid_oid(&j.base) && valid_oid(&j.head) && valid_oid(&j.tree),
            "Отсутствует точная привязка коммита к проверенному дереву"
        );
        // Полные идентификаторы исключают ссылку на подвижную ветку или тег.
        let commit = w.git(
            &[
                "--no-replace-objects",
                "log",
                "-1",
                "--no-show-signature",
                "--format=%H:%T",
                &j.head,
                "--",
            ],
            "",
        )?;
        ensure!(
            commit.trim() == format!("{}:{}", j.head, j.tree)
                && w.git(&["write-tree"], "")?.trim() == j.tree,
            "Публикуемый коммит или индекс не соответствует проверенному дереву"
        );
        w.git(
            &[
                "--no-replace-objects",
                "merge-base",
                "--is-ancestor",
                &j.base,
                &j.head,
            ],
            "",
        )?;
    }
    check_index(&j.base, w)
}

// Привязка фабрики и блокировка публикации используют один ключ.
pub(super) fn project_key(repository: &str, base: &str) -> String {
    let repository = repository.to_ascii_lowercase();
    let repository = repository.strip_suffix(".git").unwrap_or(&repository);
    hash(&json!(["github.com", repository, base]))
}

fn destination(p: &Policy) -> String {
    project_key(&p.repository, &p.base)
}

// В старых базах оставляем историю копий доступной. Новые задачи
// принимает первая созданная фабрика этого назначения.
pub(super) fn owner(db: &Connection, p: &Policy) -> Result<Option<String>> {
    let key = destination(p);
    let mut statement = db.prepare("SELECT doc FROM dev_teams ORDER BY rowid")?;
    for doc in statement.query_map([], |row| row.get::<_, Vec<u8>>(0))? {
        let t: Team = serde_json::from_slice(&doc?)?;
        if project_key(&t.repository, &t.base) == key {
            return Ok(Some(t.id));
        }
    }
    Ok(None)
}

pub(super) fn destination_lock(f: &Factory, p: &Policy) -> Result<fs::File> {
    let file = fs::OpenOptions::new().create(true).append(true).open(
        f.root
            .join(format!("dev-destination-{}.lock", destination(p))),
    )?;
    file.lock()?;
    Ok(file)
}

fn expected_base(expected: &str, actual: &str) -> Result<()> {
    ensure!(
        !expected.is_empty() && expected == actual,
        "Базовая ветка изменилась. Публикация остановлена до повторной проверки"
    );
    Ok(())
}

fn protected_base_unchanged(w: &Workspace, base: &str, actual: &str) -> Result<bool> {
    if w.policy.protected.is_empty() {
        return Ok(true);
    }
    let changes = w.git(
        &[
            "--no-replace-objects",
            "diff",
            "--no-renames",
            "--no-ext-diff",
            "--ignore-submodules=none",
            "--name-only",
            "-z",
            base,
            actual,
            "--",
        ],
        "",
    )?;
    Ok(!changes
        .split_terminator('\0')
        .any(|path| w.policy.check_writable(path).is_err()))
}

pub(super) fn refresh_base(j: &mut Job, w: &Workspace, actual: &str) -> Result<()> {
    ensure!(
        matches!(j.stage, Stage::Publish | Stage::Merge),
        "Обновление базы требует проверенного коммита"
    );
    check_tree(j, w)?;
    replay_tree(j, w, actual)
}

// At Check there is no reviewed commit yet. Bind the staged candidate to
// its exact saved tree and use the same protected-path and conflict rules.
pub(super) fn prepare_check(j: &mut Job, w: &Workspace, actual: &str) -> Result<()> {
    ensure!(
        j.stage == Stage::Check && valid_oid(&j.base) && valid_oid(&j.tree)
            && w.git(&["write-tree"], "")?.trim() == j.tree,
        "Индекс не соответствует подготовленному дереву"
    );
    check_tree(j, w)?;
    replay_tree(j, w, actual)
}

fn replay_tree(j: &mut Job, w: &Workspace, actual: &str) -> Result<()> {
    ensure!(valid_oid(actual), "Не получен точный коммит новой базы");
    if actual == j.base {
        return Ok(());
    }
    let resolved = w.git(
        &[
            "--no-replace-objects",
            "rev-parse",
            "--verify",
            &format!("{actual}^{{commit}}"),
        ],
        "",
    )?;
    ensure!(resolved.trim() == actual, "Некорректный коммит новой базы");
    if !protected_base_unchanged(w, &j.base, actual)? {
        j.state = "paused".into();
        j.log("github", "В базовой ветке изменились защищённые файлы. Проверьте новые условия приёмки и запустите отдельную задачу.");
        return Ok(());
    }
    // После fetch --depth=1 Git считает новую вершину границей истории.
    // Проверяем также настоящих родителей коммита, не доверяя его сообщению.
    let mut forward = w
        .git(
            &[
                "--no-replace-objects",
                "merge-base",
                "--is-ancestor",
                &j.base,
                actual,
            ],
            "",
        )
        .is_ok();
    let mut shallow_boundary = false;
    if !forward {
        let raw = w.git(&["--no-replace-objects", "cat-file", "commit", actual], "")?;
        let mut parents = raw
            .lines()
            .take_while(|line| !line.is_empty())
            .filter_map(|line| line.strip_prefix("parent "))
            .peekable();
        let has_parent = parents.peek().is_some();
        forward = parents.any(|parent| parent == j.base.as_str());
        // У настоящего корневого коммита родителей нет и в самом объекте.
        // На границе неглубокой истории Git скрывает их только при обходе.
        if has_parent && !forward {
            shallow_boundary = w
                .git(
                    &[
                        "--no-replace-objects",
                        "rev-parse",
                        "--is-shallow-repository",
                    ],
                    "",
                )?
                .trim()
                == "true"
                && w.git(
                    &[
                        "--no-replace-objects",
                        "log",
                        "-1",
                        "--format=%P",
                        actual,
                        "--",
                    ],
                    "",
                )?
                .trim()
                .is_empty();
        }
    }
    w.git(
        &["--no-replace-objects", "read-tree", "-i", "--reset", actual],
        "",
    )?;
    let base_tree = w.git(&["write-tree"], "")?.trim().to_owned();

    // В неглубокой истории отсутствие доказанного родства не означает,
    // что изменения пересекаются. Сравниваем три дерева по явной старой
    // базе, не присоединяя вытесненную историю к будущему коммиту.
    let can_replay = forward
        || shallow_boundary
        || w.git(
            &[
                "--no-replace-objects",
                "rev-parse",
                "--verify",
                &format!("{}^{{tree}}", j.base),
            ],
            "",
        )?
        .trim()
            != base_tree;
    // Не принимаем усечённую историю за подтверждённую замену корня.
    // Переносим только однозначно разрешимые изменения трёх деревьев.
    // Если новая база уже содержит проверенное дерево, переносить нечего.
    // Даже при замене корня сохраняем требования для доработки, но не
    // считаем чужую публикацию завершением этой задачи.
    let already_applied = j.tree == base_tree;
    let clean = if already_applied {
        true
    } else if can_replay {
        w.git(
            &[
                "--no-replace-objects",
                "read-tree",
                "-i",
                "-m",
                "--aggressive",
                &j.base,
                actual,
                &j.tree,
            ],
            "",
        )?;
        w.git(&["ls-files", "--unmerged", "-z"], "")?.is_empty()
    } else {
        false
    };
    let candidate = if clean {
        Some(w.git(&["write-tree"], "")?.trim().to_owned())
    } else {
        None
    };
    let candidate = candidate.filter(|tree| tree != &base_tree);
    if candidate.is_some() {
        check_index(actual, w)?;
    } else {
        w.git(
            &["--no-replace-objects", "read-tree", "-i", "--reset", actual],
            "",
        )?;
    }

    // Меняем сохранённое состояние лишь после успешного восстановления индекса.
    j.base = actual.to_owned();
    if !forward {
        // Не возвращаем вытесненную историю после переписывания базовой ветки.
        j.head.clear();
    }
    j.updated_base = !j.head.is_empty() && j.head != j.base;
    j.tests.clear();
    j.patch = None;
    j.workers.clear();
    j.feedback.clear();
    j.retries = 0;
    j.after = 0;
    j.adaptation.rejected_tree.clear();
    if let Some(tree) = candidate {
        j.tree = tree;
        if j.stage == Stage::Check {
            j.log("github", "До начала проверок патч перенесён на актуальную базовую ветку.");
        } else {
            j.log("github", "Базовая ветка обновилась. Изменения перенесены на новую базу и будут проверены заново.");
        }
        j.stage = Stage::Check;
    } else if can_replay || already_applied {
        j.tree = base_tree;
        j.stage = Stage::Develop;
        j.adaptation.restart();
        j.feedback = if clean {
            "После обновления базы самостоятельных изменений не осталось. Проверьте выполнение требований на актуальной базе и подготовьте необходимые правки.".into()
        } else {
            "Изменения пересекаются с обновлённой базой. Заново прочитайте назначенные файлы и доработайте их с сохранением изменений базовой ветки.".into()
        };
        j.log("github", "Базовая ветка обновилась. Возвращаю задачу на доработку с сохранением требований и назначенных файлов.");
    } else {
        j.tree = base_tree;
        j.stage = Stage::Plan;
        j.adaptation.reset();
        j.files.clear();
        j.requirements.clear();
        j.feedback = "Базовая ветка изменилась. Проверьте актуальные файлы и заново спланируйте выполнение требований владельца.".into();
        j.log("github", "Базовая ветка обновилась. Безопасный перенос самостоятельного патча невозможен. Возвращаю задачу на планирование.");
    }
    Ok(())
}

fn publish_at_base(
    j: &mut Job,
    w: &Workspace,
    actual: &str,
    deliver: impl FnOnce(&mut Job) -> Result<()>,
) -> Result<()> {
    ensure!(j.stage == Stage::Publish, "Задача не готова к публикации");
    if expected_base(&j.base, actual).is_err() {
        return refresh_base(j, w, actual);
    }
    check_tree(j, w)?;
    deliver(j)
}

pub(super) fn publish(t: &Team, j: &mut Job, w: &Workspace, meter: analytics::Meter) -> Result<()> {
    // tick удерживает блокировку фактического назначения от fetch до доставки.
    let actual = fetch(t, j, w)?;
    publish_at_base(j, w, &actual, |j| {
        revalidate(t, j, &w.policy)?;
        check_remote(w)?;
        w.deliver(t, j, meter)
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod publication_tests {
    use super::*;

    #[test]
    fn legacy_open_job_index_allows_independent_projects() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE dev_jobs(
                 id TEXT PRIMARY KEY, team TEXT NOT NULL, rev INTEGER,
                 state TEXT NOT NULL, doc BLOB NOT NULL
             );
             CREATE UNIQUE INDEX dev_jobs_open_test ON dev_jobs(team)
                 WHERE state NOT IN ('merged','stopped');
             CREATE UNIQUE INDEX dev_jobs_paused_test ON dev_jobs(team)
                 WHERE state='paused';",
        )?;
        let insert = |id: &str, project: Option<&str>, state: &str| -> Result<()> {
            let doc = serde_json::to_vec(&json!({"project":project}))?;
            db.execute(
                "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES(?,'team',1,?,?)",
                params![id, state, doc],
            )?;
            Ok(())
        };
        insert("first", Some("a"), "paused")?;
        assert!(insert("second", Some("b"), "running").is_err());
        let tx = engine::transaction(&db)?;
        ensure_available(&tx, "team", Some("b"))?;
        insert("second", Some("b"), "running")?;
        tx.commit()?;
        // Посторонний частичный индекс по team должен сохранить свою семантику.
        assert!(insert("another_paused", Some("c"), "paused").is_err());
        let paused_sql: String = db.query_row(
            "SELECT sql FROM sqlite_master WHERE type='index' AND name='dev_jobs_paused_test'",
            [],
            |row| row.get(0),
        )?;
        assert!(paused_sql.contains("WHERE state='paused'"));
        insert("same-project", Some("a"), "running")?;
        // Повторная инициализация старым клиентом не возвращает ограничение.
        db.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS dev_jobs_open_test ON dev_jobs(team)
                 WHERE state NOT IN ('merged','stopped');",
        )?;
        insert("another", Some("a"), "running")?;
        assert!(ensure_available(&db, "team", None).is_err());
        Ok(())
    }

    #[test]
    fn malformed_exclusions_are_rejected_before_path_matching() -> Result<()> {
        let mut p: Policy = serde_json::from_value(json!({
            "repository":"owner/repo", "base":"main", "paths":["src/"],
            "check":["/usr/bin/true"]
        }))?;
        for rule in [
            "",
            "/src/",
            "src//private/",
            "src/private//",
            "src/../other",
            "src/*",
        ] {
            p.exclude = vec![rule.into()];
            assert!(validate_assignment(&p).is_err(), "{rule}");
            assert!(check_paths(&p, ["src/main.rs"]).is_err(), "{rule}");
        }
        Ok(())
    }

    #[test]
    fn git_redirects_are_rejected_before_network_access() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let p: Policy = serde_json::from_value(json!({
            "repository":"owner/repo", "base":"main", "paths":["src/"],
            "check":["/usr/bin/true"]
        }))?;
        let w = Workspace::open(&f, &p, "0123456789abcdef0123456789abcdef")?;
        check_remote(&w)?;
        for (key, value) in [
            ("url.file:///other/.insteadOf", "https://github.com/"),
            ("url.file:///other/.pushInsteadOf", "https://github.com/"),
            ("remote.origin.pushurl", "file:///other/repo"),
        ] {
            w.git(&["config", "--local", key, value], "")?;
            let error = check_remote(&w).unwrap_err().to_string();
            assert!(error.contains("Перенаправление"));
            assert!(!error.contains(value));
            assert!(!error.contains("file:///other"));
            w.git(&["config", "--local", "--unset-all", key], "")?;
            check_remote(&w)?;
        }
        Ok(())
    }

    #[test]
    fn competing_commits_require_independent_rechecks_and_exact_trees() -> Result<()> {
        competing_publications(false, false)
    }

    #[test]
    fn shallow_fetch_preserves_independent_patch_for_recheck() -> Result<()> {
        competing_publications(true, false)
    }

    #[test]
    fn shallow_history_gap_rechecks_patch_without_attaching_unverified_parent() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let p: Policy = serde_json::from_value(json!({
            "repository":"owner/shared", "base":"main", "paths":["src/"],
            "check":["/usr/bin/true"]
        }))?;
        let t: Team = serde_json::from_value(json!({
            "id":"team", "repository":"owner/shared", "base":"main",
            "model":{}, "prompt":"", "source":null, "title":"Фабрика", "roles":{}
        }))?;
        let mut j = Job::pinned(&f, &t, &p, Some("first".into()), "Задача".into())?;
        let w = Workspace::open(&f, &p, &workspace_id(&j))?;
        let remote = Workspace::open(&f, &p, "abcdef0123456789abcdef0123456789")?;
        let git = |ws: &Workspace, args: &[&str]| -> Result<String> {
            Ok(ws.git(args, "")?.trim().to_owned())
        };
        for ws in [&w, &remote] {
            git(ws, &["config", "--local", "user.name", "Test"])?;
            git(
                ws,
                &["config", "--local", "user.email", "test@example.invalid"],
            )?;
        }
        let source = git(&remote, &["rev-parse", "--absolute-git-dir"])?;
        let target = "refs/heads/main";
        let fetch = || -> Result<String> {
            git(
                &w,
                &[
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--depth=1",
                    &source,
                    target,
                ],
            )?;
            git(&w, &["rev-parse", "--verify", "FETCH_HEAD"])
        };
        git(&remote, &["read-tree", "--empty"])?;
        let empty = git(&remote, &["write-tree"])?;
        let base = git(&remote, &["commit-tree", &empty, "-m", "base"])?;
        git(&remote, &["update-ref", target, &base])?;
        j.base = fetch()?;
        git(&w, &["read-tree", &j.base])?;
        let path = "src/change.rs";
        let blob = w.git(&["hash-object", "-w", "--stdin"], "fn change() {}\n")?;
        git(
            &w,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                "100644",
                blob.trim(),
                path,
            ],
        )?;
        j.tree = git(&w, &["write-tree"])?;
        j.head = git(
            &w,
            &["commit-tree", &j.tree, "-p", &base, "-m", "candidate"],
        )?;
        j.files = vec![path.into()];
        j.requirements = vec!["Сохранить изменение".into()];
        j.tests = "passed".into();
        j.stage = Stage::Publish;
        let reviewed_tree = j.tree.clone();
        // Две смены вершины без изменения итогового дерева. Промежуточный
        // коммит не попадает в рабочий репозиторий при fetch --depth=1.
        let middle = git(
            &remote,
            &["commit-tree", &empty, "-p", &base, "-m", "middle"],
        )?;
        let tip = git(
            &remote,
            &["commit-tree", &empty, "-p", &middle, "-m", "tip"],
        )?;
        git(&remote, &["update-ref", target, &tip, &base])?;
        let actual = fetch()?;
        assert_eq!(actual, tip);
        assert!(git(&w, &["cat-file", "-e", &middle]).is_err());
        publish_at_base(&mut j, &w, &actual, |_| {
            bail!("Нельзя публиковать до повторной проверки")
        })?;
        assert_eq!(j.stage, Stage::Check);
        assert_eq!(j.base, tip);
        assert_eq!(j.tree, reviewed_tree);
        assert_eq!(j.files, [path]);
        assert_eq!(j.requirements, ["Сохранить изменение"]);
        assert!(j.head.is_empty());
        assert!(!j.updated_base);
        assert!(j.tests.is_empty());
        assert_eq!(git(&w, &["write-tree"])?, reviewed_tree);
        assert_eq!(
            git(&w, &["diff", "--cached", "--name-only", &j.base, "--"])?,
            path
        );
        Ok(())
    }

    #[test]
    fn independent_root_rechecks_patch_or_returns_to_development() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let p: Policy = serde_json::from_value(json!({
            "repository":"owner/shared", "base":"main", "paths":["src/"],
            "check":["/usr/bin/true"]
        }))?;
        let t: Team = serde_json::from_value(json!({
            "id":"team", "repository":"owner/shared", "base":"main",
            "model":{}, "prompt":"", "source":null, "title":"Фабрика", "roles":{}
        }))?;
        let mut j = Job::pinned(&f, &t, &p, Some("first".into()), "Задача".into())?;
        let w = Workspace::open(&f, &p, &workspace_id(&j))?;
        let git = |args: &[&str]| -> Result<String> { Ok(w.git(args, "")?.trim().to_owned()) };
        git(&["config", "--local", "user.name", "Test"])?;
        git(&["config", "--local", "user.email", "test@example.invalid"])?;
        git(&["read-tree", "--empty"])?;
        let empty = git(&["write-tree"])?;
        let base = git(&["commit-tree", &empty, "-m", "base"])?;
        let replacement = git(&["commit-tree", &empty, "-m", "replacement"])?;
        let blob = w.git(&["hash-object", "-w", "--stdin"], "fn changed() {}\n")?;
        let path = "src/change.rs";
        git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            "100644",
            blob.trim(),
            path,
        ])?;
        let reviewed = git(&["write-tree"])?;
        git(&["read-tree", "--empty"])?;
        git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            "100644",
            blob.trim(),
            "src/other.rs",
        ])?;
        let other_tree = git(&["write-tree"])?;
        let other = git(&["commit-tree", &other_tree, "-m", "independent"])?;
        for (tree, actual, expected) in [
            (&reviewed, &other, Stage::Check),
            (&empty, &replacement, Stage::Develop),
        ] {
            git(&["read-tree", tree])?;
            j.base = base.clone();
            j.tree = tree.clone();
            j.head = git(&["commit-tree", tree, "-p", &base, "-m", "candidate"])?;
            j.stage = Stage::Publish;
            j.files = vec![path.into()];
            j.requirements = vec!["Сохранить требования".into()];
            j.tests = "passed".into();
            publish_at_base(&mut j, &w, actual, |_| {
                bail!("Смена базы требует повторной проверки")
            })?;
            assert_eq!(j.stage, expected);
            assert_eq!(&j.base, actual);
            assert_eq!(j.files, [path]);
            assert_eq!(j.requirements, ["Сохранить требования"]);
            assert!(j.head.is_empty());
            assert!(!j.updated_base);
            assert!(j.tests.is_empty());
            assert!(j.merged.is_empty());
            assert_eq!(j.state, "running");
            assert_eq!(git(&["write-tree"])?, j.tree);
            let changed = git(&["diff", "--cached", "--name-only", actual, "--"])?;
            if expected == Stage::Check {
                assert_eq!(changed, path);
                assert_eq!(git(&["ls-files"])?, "src/change.rs\nsrc/other.rs");
            } else {
                assert!(changed.is_empty());
                assert_eq!(j.tree, empty);
                assert!(!j.feedback.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn rewritten_base_discards_displaced_parent_before_replanning() -> Result<()> {
        competing_publications(false, true)?;
        competing_publications(true, true)
    }

    fn competing_publications(shallow: bool, rewrite: bool) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let p: Policy = serde_json::from_value(json!({
            "repository":"owner/shared", "base":"main", "paths":["src/"],
            "check":["/usr/bin/true"]
        }))?;
        let t: Team = serde_json::from_value(json!({
            "id":"team", "repository":"owner/shared", "base":"main",
            "model":{}, "prompt":"", "source":null, "title":"Фабрика", "roles":{}
        }))?;
        let mut first = Job::pinned(&f, &t, &p, Some("first".into()), "Первая".into())?;
        let mut second = Job::pinned(&f, &t, &p, Some("second".into()), "Вторая".into())?;
        // У каждой задачи собственные объекты и индекс. Третий репозиторий
        // служит общим назначением для настоящих локальных fetch и push.
        let first_ws = Workspace::open(&f, &p, &workspace_id(&first))?;
        let second_ws = Workspace::open(&f, &p, &workspace_id(&second))?;
        let destination_ws = Workspace::open(&f, &p, "0123456789abcdef0123456789abcdef")?;
        fn local(w: &Workspace, args: &[&str]) -> Result<String> {
            Ok(w.git(args, "")?.trim().to_owned())
        }
        // Тест не зависит от глобальной конфигурации автора Git.
        for w in [&destination_ws, &first_ws, &second_ws] {
            local(w, &["config", "--local", "user.name", "Test"])?;
            local(
                w,
                &["config", "--local", "user.email", "test@example.invalid"],
            )?;
        }
        let git = |args: &[&str]| local(&destination_ws, args);
        let remote = git(&["rev-parse", "--absolute-git-dir"])?;
        assert_ne!(
            local(&first_ws, &["rev-parse", "--absolute-git-dir"])?,
            local(&second_ws, &["rev-parse", "--absolute-git-dir"])?
        );
        git(&["read-tree", "--empty"])?;
        let empty = git(&["write-tree"])?;
        let base = git(&["commit-tree", &empty, "-m", "base"])?;
        let target = "refs/heads/main";
        git(&["update-ref", target, &base])?;
        let fetch = |w: &Workspace| -> Result<String> {
            let mut args = vec!["fetch", "--quiet", "--no-tags"];
            if shallow {
                args.push("--depth=1");
            }
            args.extend([remote.as_str(), target]);
            local(w, &args)?;
            if shallow {
                assert_eq!(local(w, &["rev-parse", "--is-shallow-repository"])?, "true");
            }
            local(w, &["rev-parse", "--verify", "FETCH_HEAD"])
        };
        for (j, w, path) in [
            (&mut first, &first_ws, "src/first.rs"),
            (&mut second, &second_ws, "src/second.rs"),
        ] {
            j.base = fetch(w)?;
            assert_eq!(j.base, base);
            local(w, &["read-tree", &j.base])?;
            let blob = w.git(&["hash-object", "-w", "--stdin"], "fn example() {}\n")?;
            local(
                w,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    "100644",
                    blob.trim(),
                    path,
                ],
            )?;
            j.tree = local(w, &["write-tree"])?;
            j.head = local(w, &["commit-tree", &j.tree, "-p", &base, "-m", path])?;
            j.files = vec![path.into()];
            j.stage = Stage::Publish;
            j.tests = "passed".into();
        }
        let branch = |j: &Job| format!("refs/heads/jobs/{}", j.id);
        let publish_local = |j: &mut Job, w: &Workspace| -> Result<()> {
            let _lock = destination_lock(&f, &p)?;
            local(w, &["read-tree", &j.tree])?;
            let actual = fetch(w)?;
            publish_at_base(j, w, &actual, |j| {
                let refspec = format!("{}:{}", j.head, branch(j));
                local(w, &["push", "--quiet", &remote, &refspec])?;
                j.stage = Stage::Merge;
                Ok(())
            })
        };
        let merge_local = |j: &mut Job, w: &Workspace| -> Result<()> {
            let _lock = destination_lock(&f, &p)?;
            ensure!(j.stage == Stage::Merge, "Задача не ожидает слияния");
            check_tree(j, w)?;
            let published = git(&["rev-parse", "--verify", &branch(j)])?;
            ensure!(published == j.head, "Опубликована другая вершина");
            git(&["update-ref", target, &published, &j.base])?;
            j.merged = published;
            j.stage = Stage::Done;
            j.state = "merged".into();
            Ok(())
        };
        let reviewed = first.head.clone();
        // Коммит существует и имеет правильного родителя, но другое дерево.
        first.head = local(
            &first_ws,
            &["commit-tree", &empty, "-p", &base, "-m", "wrong tree"],
        )?;
        assert!(publish_local(&mut first, &first_ws).is_err());
        assert!(git(&["rev-parse", "--verify", &branch(&first)]).is_err());
        assert_eq!(git(&["rev-parse", target])?, base);
        first.head = reviewed;
        publish_local(&mut first, &first_ws)?;
        assert_eq!(first.stage, Stage::Merge);
        assert_eq!(git(&["rev-parse", target])?, base);
        merge_local(&mut first, &first_ws)?;
        assert_eq!(first.stage, Stage::Done);
        assert_eq!(first.state, "merged");
        assert_eq!(first.merged, first.head);
        assert_eq!(git(&["rev-parse", target])?, first.head);
        assert_eq!(second.stage, Stage::Publish);
        assert!(second.merged.is_empty());
        second.retries = 2;
        if rewrite {
            // Новая корневая вершина с тем же деревом не продолжает старую историю.
            let replacement = git(&["commit-tree", &empty, "-m", "replacement root"])?;
            assert_ne!(replacement, base);
            git(&["update-ref", target, &replacement, &first.head])?;
            let displaced = second.head.clone();
            publish_local(&mut second, &second_ws)?;
            assert_eq!(second.stage, Stage::Plan);
            assert_eq!(second.state, "running");
            assert_eq!(second.base, replacement);
            assert_eq!(second.tree, empty);
            assert!(second.head.is_empty());
            assert!(!second.updated_base);
            assert!(second.tests.is_empty());
            assert!(second.patch.is_none());
            assert!(second.files.is_empty());
            assert!(second.requirements.is_empty());
            assert!(second.merged.is_empty());
            assert_eq!(second.retries, 0);
            assert_eq!(local(&second_ws, &["write-tree"])?, empty);
            assert!(git(&["rev-parse", "--verify", &branch(&second)]).is_err());
            assert_eq!(git(&["rev-parse", target])?, replacement);
            let restored: Job = serde_json::from_slice(&serde_json::to_vec(&second)?)?;
            assert!(restored.head.is_empty());
            assert!(!restored.updated_base);
            let next = local(
                &second_ws,
                &[
                    "commit-tree",
                    &restored.tree,
                    "-p",
                    &restored.base,
                    "-m",
                    "new plan",
                ],
            )?;
            assert_eq!(
                local(&second_ws, &["log", "-1", "--format=%P", &next])?,
                replacement
            );
            assert!(
                local(
                    &second_ws,
                    &["merge-base", "--is-ancestor", &displaced, &next]
                )
                .is_err()
            );
            return Ok(());
        }
        publish_local(&mut second, &second_ws)?;
        assert_eq!(second.stage, Stage::Check);
        assert_eq!(second.state, "running");
        assert_eq!(second.retries, 0);
        assert!(second.tests.is_empty());
        assert_eq!(second.base, first.head);
        assert!(second.updated_base);
        assert!(second.merged.is_empty());
        assert!(git(&["rev-parse", "--verify", &branch(&second)]).is_err());
        assert_eq!(git(&["rev-parse", target])?, first.head);
        assert_eq!(
            local(
                &second_ws,
                &["diff", "--cached", "--name-only", &second.base, "--"]
            )?,
            "src/second.rs"
        );
        let mut restored: Job = serde_json::from_slice(&serde_json::to_vec(&second)?)?;
        assert_eq!(restored.stage, Stage::Check);
        assert!(publish_local(&mut restored, &second_ws).is_err());
        check_tree(&restored, &second_ws)?;
        assert!(!second_ws.diff(&restored.base)?.is_empty());
        // После повторной проверки создаётся новый коммит, как на этапе Critic.
        restored.head = local(
            &second_ws,
            &[
                "commit-tree",
                &restored.tree,
                "-p",
                &restored.head,
                "-p",
                &restored.base,
                "-m",
                "reviewed again",
            ],
        )?;
        restored.updated_base = false;
        restored.stage = Stage::Publish;
        publish_local(&mut restored, &second_ws)?;
        assert_eq!(restored.stage, Stage::Merge);
        assert_ne!(restored.head, first.head);
        assert_eq!(git(&["rev-parse", target])?, first.head);
        merge_local(&mut restored, &second_ws)?;
        assert_eq!(restored.stage, Stage::Done);
        assert_eq!(restored.state, "merged");
        assert_eq!(restored.merged, restored.head);
        assert_ne!(restored.merged, first.merged);
        assert_eq!(git(&["rev-parse", &branch(&first)])?, first.merged);
        assert_eq!(git(&["rev-parse", &branch(&restored)])?, restored.merged);
        assert_eq!(git(&["rev-parse", target])?, restored.head);
        assert_eq!(
            git(&["ls-tree", "-r", "--name-only", target])?,
            "src/first.rs\nsrc/second.rs"
        );
        Ok(())
    }
}
