use super::*;
use std::io::Seek;
use std::process::{Command, Stdio};

pub(super) const FILE_CONTEXT_BYTES: usize = 125_000;
pub(super) const PATCH_BYTES: usize = 110_000;
pub(super) const PATCH_FILE_BYTES: usize = 64_000;

pub(super) struct CheckReport {
    pub ok: bool,
    pub summary: String,
    pub complete: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct PatchSize {
    total: usize,
    files: BTreeMap<String, usize>,
}

impl PatchSize {
    pub(super) fn measure(diff: &str, paths: &[String]) -> Self {
        let files = diff
            .split("\ndiff --git ")
            .filter_map(|chunk| {
                let (_, path) = chunk.lines().next()?.split_once(" b/")?;
                paths
                    .iter()
                    .find(|p| p.as_str() == path)
                    .map(|p| (p.clone(), chunk.len()))
            })
            .collect();
        Self {
            total: diff.len(),
            files,
        }
    }

    pub(super) fn exceeds_limit(&self) -> bool {
        self.total > PATCH_BYTES || self.files.values().any(|&size| size > PATCH_FILE_BYTES)
    }
}

pub struct Workspace<'a> {
    root: PathBuf,
    pub policy: &'a Policy,
}
pub fn valid(name: &str) -> bool {
    name.len() <= 240
        && name
            .split('/')
            .all(|s| re!(r"^[A-Za-z0-9_][a-zA-Z0-9._-]*$").is_match(s))
        && !name.to_lowercase().ends_with(".jsonl")
}
pub fn run(cmd: Command, input: &str, timeout: u64) -> Result<(bool, String)> {
    let (code, output) = run_status(cmd, input, timeout)?;
    Ok((code == Some(0), output))
}
fn run_status(mut cmd: Command, input: &str, timeout: u64) -> Result<(Option<i32>, String)> {
    let mut check_stop = emergency::check_process()?;
    let mut data = tempfile::tempfile()?;
    data.write_all(input.as_bytes())?;
    data.rewind()?;
    let mut output = tempfile::tempfile()?;
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    check_stop()?;
    let mut child = cmd
        .stdin(data)
        .stdout(output.try_clone()?)
        .spawn()
        .context("Не удалось запустить локальную команду")?;
    let start = std::time::Instant::now();
    loop {
        if let Some(s) = child.try_wait()? {
            output.rewind()?;
            return Ok((s.code(), read_limited(output, LIMIT)?));
        }
        let owner = check_stop();
        if owner.is_err() || start.elapsed().as_secs() >= timeout || output.metadata()?.len() > LIMIT as u64 {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            owner?;
            bail!("Превышено время или объём ответа команды")
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}
impl<'a> Workspace<'a> {
    pub fn open(f: &Factory, p: &'a Policy, id: &str) -> Result<Self> {
        let root = f.root.join("development").join(id);
        fs::create_dir_all(&root)?;
        let w = Self { root, policy: p };
        if !w.root.join(".git").exists() {
            w.git(&["init", "-q"], "")?;
        }
        Ok(w)
    }
    pub fn remote(&self) -> String {
        format!("https://github.com/{}.git", self.policy.repository)
    }
    pub fn git(&self, args: &[&str], data: &str) -> Result<String> {
        self.git_with_index(args, data, None)
    }
    fn git_with_index(&self, args: &[&str], data: &str, index: Option<&Path>) -> Result<String> {
        let mut cmd = Command::new("git");
        cmd.current_dir(&self.root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GCM_INTERACTIVE", "never")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .stderr(Stdio::null());
        for key in [
            "GIT_DIR",
            "GIT_INDEX_FILE",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ] {
            cmd.env_remove(key);
        }
        if let Some(path) = index {
            cmd.env("GIT_INDEX_FILE", path);
        }
        let (ok, s) = run(cmd, data, 120)?;
        ensure!(ok, "Git · {}. Проверьте доступ и состояние ветки", args[0]);
        Ok(s)
    }
    pub fn fetch(&self) -> Result<String> {
        self.fetch_depth(1)
    }
    pub(super) fn fetch_depth(&self, depth: usize) -> Result<String> {
        self.git(
            &[
                "fetch",
                "--no-tags",
                &format!("--depth={depth}"),
                &self.remote(),
                &self.policy.base,
            ],
            "",
        )?;
        Ok(self
            .git(&["rev-parse", "FETCH_HEAD"], "")?
            .trim()
            .to_owned())
    }
    fn allowed(&self, s: &str) -> bool {
        valid(s)
            && self
                .policy
                .paths
                .iter()
                .any(|a| s == a || a.ends_with('/') && s.starts_with(a))
    }
    pub fn safe(&self, s: &str) -> Result<()> {
        let lower = s.to_lowercase();
        for word in &self.policy.exclude {
            let marker = word.to_lowercase();
            if lower.contains(&marker) {
                // Never echo the configured marker or the rejected line to a worker.
                if lower.contains(&format!(".{}", marker.trim_start_matches('.'))) {
                    bail!(
                        "В публичной правке упомянут локальный скрытый каталог или файл. Не перечисляйте локальные имена даже в списке исключений. Для теста копируйте только необходимые файлы проекта по явному списку."
                    );
                }
                bail!("Запрещённые данные в изменениях");
            }
        }
        outbound::check(&json!(s))
    }
    pub fn files(&self) -> Result<Vec<String>> {
        self.index_files(None)
    }
    fn index_files(&self, path: Option<&Path>) -> Result<Vec<String>> {
        let index = self.git_with_index(&["ls-files", "-s"], "", path)?;
        let mut result = vec![];
        for line in index.lines() {
            ensure!(
                line.starts_with("100644 ") || line.starts_with("100755 "),
                "Ссылки и подмодули не поддерживаются"
            );
            if let Some((_, s)) = line.split_once('\t')
                && self.allowed(s)
            {
                result.push(s.into());
            }
        }
        Ok(result)
    }
    pub fn inventory(&self) -> Result<BTreeMap<String, usize>> {
        let files = self.files()?;
        let tree = self.git(&["write-tree"], "")?;
        let mut inventory = BTreeMap::new();
        for row in self.git(&["ls-tree", "-lr", tree.trim()], "")?.lines() {
            if let Some((info, path)) = row.split_once('\t')
                && files.iter().any(|f| f == path)
            {
                if self.safe(path).is_err() {
                    continue;
                }
                let bytes = info
                    .split_whitespace()
                    .last()
                    .context("Нет размера файла")?
                    .parse()?;
                inventory.insert(path.to_owned(), bytes);
            }
        }
        Ok(inventory)
    }
    pub fn read(&self, paths: &[String]) -> Result<BTreeMap<String, String>> {
        let data = self.collect_files(paths, false)?;
        ensure!(
            serde_json::to_vec(&data)?.len() <= FILE_CONTEXT_BYTES,
            "Выберите меньше файлов для изменения"
        );
        Ok(data)
    }
    // The local snapshot is never a prompt. Each recovery worker receives
    // only its own bounded assignment, even after parallel edits grow the tree.
    pub(super) fn recovery_snapshot(&self, paths: &[String]) -> Result<BTreeMap<String, String>> {
        ensure!(paths.len() <= 24, "Слишком много файлов для восстановления");
        self.collect_files(paths, false)
    }
    // Filter optional handoffs before the lead sees any file names.
    pub(super) fn handoff_files(&self, paths: &[String]) -> Result<BTreeMap<String, String>> {
        self.collect_files(paths, true)
    }
    // A missing entry must never look like an empty new file to the editor.
    pub(super) fn requested_files(&self, paths: &[String]) -> Result<Vec<String>> {
        // Only names leave this method. The dispatcher checks the encoded
        // context size and can ask the lead to narrow an oversized selection.
        let safe = self.collect_files(paths, true)?;
        Ok(paths
            .iter()
            .filter(|p| safe.contains_key(*p))
            .cloned()
            .collect())
    }
    fn collect_files(&self, paths: &[String], optional: bool) -> Result<BTreeMap<String, String>> {
        let mut data = BTreeMap::new();
        let files = self.files()?;
        for s in paths {
            if optional && valid(s) && !self.allowed(s) {
                continue;
            }
            ensure!(self.allowed(s), "Файл за пределами проекта");
            if let Err(e) = self.safe(s) {
                if optional {
                    continue;
                }
                return Err(e);
            }
            let body = if files.contains(s) {
                self.git(&["show", &format!(":{s}")], "")?
            } else {
                String::new()
            };
            if let Err(e) = self.safe(&body) {
                if optional {
                    continue;
                }
                return Err(e)
                    .context("Файл контекста защищён. Используйте другие доступные файлы");
            }
            if optional && body.len() > FILE_CONTEXT_BYTES {
                continue;
            }
            ensure!(
                body.len() <= FILE_CONTEXT_BYTES,
                "Файл слишком большой для изменения"
            );
            data.insert(s.clone(), body);
        }
        Ok(data)
    }
    // Only the tree ID committed to SQLite is reused. Unfinished edits never
    // survive an interrupted stage or a concurrent change of instructions.
    pub fn edit(&self, files: &[String], edits: &V) -> Result<String> {
        let mut data = self.recovery_snapshot(files)?;
        let edits = list(edits)?;
        ensure!((1..=64).contains(&edits.len()), "Нужны конкретные правки");
        let mut changed = HashSet::new();
        for e in edits {
            let path = text(&e["path"])?;
            self.policy.check_writable(path)?;
            let s = data.get_mut(path).context("Сначала запросите файл")?;
            let old = text(&e["old"])?;
            let new = text(&e["new"])?;
            ensure!(
                old != new
                    && (old.is_empty() && s.is_empty()
                        || !old.is_empty() && s.matches(old).count() == 1),
                "Искомый фрагмент должен встречаться ровно один раз"
            );
            *s = s.replacen(old, new, 1);
            changed.insert(path);
        }
        for path in changed {
            let s = &data[path];
            self.safe(s)?;
            let sha = self.git(&["hash-object", "-w", "--stdin"], s)?;
            let mode = if self
                .git(&["ls-files", "-s", "--", path], "")?
                .starts_with("100755")
            {
                "100755"
            } else {
                "100644"
            };
            self.git(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("{mode},{},{path}", sha.trim()),
                ],
                "",
            )?;
        }
        Ok(self.git(&["write-tree"], "")?.trim().to_owned())
    }
    fn raw_diff(&self, base: &str) -> Result<String> {
        self.git(
            &[
                "diff",
                "--cached",
                "--no-ext-diff",
                "--no-textconv",
                base,
                "--",
            ],
            "",
        )
    }
    pub(super) fn patch_size(&self, base: &str, paths: &[String]) -> Result<PatchSize> {
        Ok(PatchSize::measure(&self.raw_diff(base)?, paths))
    }
    pub fn diff(&self, base: &str) -> Result<String> {
        let s = self.raw_diff(base)?;
        ensure!(
            !s.is_empty()
                && s.len() <= PATCH_BYTES
                && s.split("\ndiff --git ")
                    .all(|file| file.len() <= PATCH_FILE_BYTES),
            "Нужен непустой патч до 110 КБ и до 64 КБ на один файл"
        );
        self.safe(&s)?;
        Ok(s)
    }
    // A separate index outside the export keeps both the accepted patch and
    // the baseline untouched, even if the runner edits its working copy.
    pub(super) fn probe(&self, revision: &str, runner: &str) -> Result<(Option<i32>, String)> {
        let dir = self.checkout(revision)?;
        Self::local_check(dir.path(), &[runner.to_owned()])
    }

    fn checkout(&self, revision: &str) -> Result<tempfile::TempDir> {
        let scratch = tempfile::tempdir()?;
        let index = scratch.path().join("index");
        let index = Some(index.as_path());
        self.git_with_index(&["read-tree", revision], "", index)?;
        self.index_files(index)?;
        let dir = tempfile::tempdir()?;
        let prefix = format!("--prefix={}/", dir.path().display());
        self.git_with_index(&["checkout-index", "-a", &prefix], "", index)?;
        Ok(dir)
    }

    // Always use the wave's original tree, even if a sibling has already
    // updated the coordinator index. Never execute in the agent's directory.
    pub(super) fn check_draft(&self, tree: &str, files: &V, edits: &V) -> Result<CheckReport> {
        let dir = self.checkout(tree)?;
        let assigned = files.as_object().context("Нет файлов назначения")?;
        for edit in list(edits)? {
            let name = text(&edit["path"])?;
            projects::check_paths(&self.policy.path_rules(), [name])?;
            self.policy.check_writable(name)?;
            self.safe(name)?;
            let old = text(assigned.get(name).context("Файл вне назначения")?)?;
            let new = text(&edit["new"])?;
            self.safe(old)?;
            self.safe(new)?;
            let path = dir.path().join(name);
            let actual = match fs::read_to_string(&path) {
                Ok(body) => body,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(e.into()),
            };
            ensure!(
                actual == old && new.len() <= FILE_CONTEXT_BYTES,
                "Недопустимый черновик"
            );
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, new)?;
        }
        self.run_check(dir.path())
    }

    fn local_check(dir: &Path, args: &[String]) -> Result<(Option<i32>, String)> {
        let mut cmd = Command::new(&args[0]);
        cmd.args(&args[1..])
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", dir)
            .env("CI", "1")
            .stderr(Stdio::null());
        run_status(cmd, "", 900)
    }
    pub fn check(&self) -> Result<CheckReport> {
        self.files()?;
        let dir = tempfile::tempdir()?;
        let prefix = format!("--prefix={}/", dir.path().display());
        self.git(&["checkout-index", "-a", &prefix], "")?;
        self.run_check(dir.path())
    }

    fn run_check(&self, dir: &Path) -> Result<CheckReport> {
        let (code, s) = Self::local_check(dir, &self.policy.check)?;
        Ok(self.check_report(code == Some(0), &s, dir))
    }

    fn check_report(&self, ok: bool, output: &str, dir: &Path) -> CheckReport {
        // Redacting the checkout path can shorten a truncated diagnostic.
        // Determine completeness before replacing it.
        let mut tail = output.chars().rev();
        let summary = tail
            .by_ref()
            .take(3000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
            .replace(&dir.display().to_string(), ".");
        if self.safe(&summary).is_err() {
            return CheckReport {
                ok,
                summary:
                    "Вывод тестов скрыт локальным фильтром. Ориентируйтесь на статус выполнения."
                        .into(),
                complete: false,
            };
        }
        CheckReport {
            ok,
            summary,
            complete: tail.next().is_none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patch_budget_counts_the_entire_diff_but_only_names_eligible_files() {
        let diff = format!(
            "diff --git a/a b/a\n+{}\ndiff --git a/b b/b\n+{}",
            "x".repeat(56_000),
            "y".repeat(56_000)
        );
        let size = PatchSize::measure(&diff, &["b".into()]);
        assert_eq!(size.total, diff.len());
        assert_eq!(size.files.len(), 1);
        assert_eq!(size.files["b"], "a/b b/b\n+".len() + 56_000);
        assert!(size.exceeds_limit());
        let one = format!("diff --git a/b b/b\n+{}", "я".repeat(32_000));
        assert!(PatchSize::measure(&one, &["b".into()]).exceeds_limit());
        assert!(!PatchSize::measure("", &[]).exceeds_limit());
    }

    #[test]
    fn only_selected_public_files_enter_the_reviewed_tree() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let factory = Factory::open(dir.path().into())?;
        let p = Policy {
            repository: "example/project".into(),
            base: "main".into(),
            paths: vec!["web/".into()],
            check: vec!["/bin/cat".into(), "web/index.ts".into()],
            git_auth: false,
            merge: None,
            protected: vec![],
            max_iterations: None,
            check_inputs: vec![],
            fix_checks: BTreeMap::new(),
            budget: None,
            exclude: vec!["private-marker".into()],
        };
        let w = Workspace::open(&factory, &p, "job")?;
        for path in [
            "web/../config",
            "web/.env",
            "web/trace.jsonl",
            "web2/file",
            "/tmp/file",
            "web/a\\b",
        ] {
            assert!(w.read(&[path.into()]).is_err());
        }
        let files = ["web/index.ts".into()];
        let change = |path: &str, old: &str, new: &str| {
            w.edit(&files, &json!([{"path":path,"old":old,"new":new}]))
        };
        assert!(change("web/other.ts", "", "other").is_err());
        assert!(change(&files[0], "", "private-marker").is_err());
        let rejected = change(&files[0], "", "const ignored = ['.Private-Marker'];")
            .unwrap_err()
            .to_string();
        assert!(rejected.contains("явному списку"));
        assert!(!rejected.to_lowercase().contains("private-marker"));
        assert!(!rejected.contains("ignored"));
        assert!(
            w.read(&["web/.private-marker/settings.json".into()])
                .is_err()
        );
        assert!(w.inventory()?.is_empty());
        let tree = change(&files[0], "", "aa")?;
        assert!(change(&files[0], "a", "b").is_err());
        assert_eq!(w.inventory()?["web/index.ts"], 2);
        let updated = change(&files[0], "aa", "updated")?;
        let draft = |path: &str, body: &str| {
            w.check_draft(&tree, &json!({"web/index.ts":"aa"}), &json!([{"path":path,"new":body}]))
        };
        let report = draft("web/index.ts", "draft")?;
        assert!(report.ok);
        assert_eq!(report.summary, "draft");
        assert!(draft("web/other.ts", "other").is_err());
        assert!(draft("web/index.ts", "private-marker").is_err());
        assert!(draft("../index.ts", "other").is_err());
        assert_eq!(w.git(&["write-tree"], "")?.trim(), updated);
        w.git(&["read-tree", &tree], "")?;
        let report = w.check()?;
        assert!(report.ok && report.complete);
        assert_eq!(report.summary, "aa");
        let output = format!(
            "{}\n{}/web/index.ts(1,1): error TS123: bad",
            "x".repeat(3000),
            dir.path().display()
        );
        let report = w.check_report(false, &output, dir.path());
        assert!(report.summary.chars().count() < 3000);
        assert!(!report.complete);
        Ok(())
    }
}
