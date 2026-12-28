use super::*;

/// Only these aggregates cross job boundaries. Assignments are always per job.
#[derive(Default, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub(super) struct Experience {
    pub(super) learned: Vec<String>,
    samples: usize,
    saved: usize,
    reviewed: usize,
}
impl Experience {
    fn path(f: &Factory, team: &str) -> PathBuf {
        f.root
            .join("development")
            .join(format!("{}.json", hash(&json!(team))))
    }
    pub(super) fn load(f: &Factory, team: &str) -> Self {
        fs::File::open(Self::path(f, team))
            .ok()
            .and_then(|file| read_limited(file, 1024 * 1024).ok())
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }
    fn save(&self, f: &Factory, team: &str) -> Result<()> {
        let path = Self::path(f, team);
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(tmp.as_file_mut(), self)?;
        tmp.persist(path)?;
        Ok(())
    }
}
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Adaptation {
    pub(super) parts: Vec<Vec<String>>,
    pub(super) depends_on: Vec<Vec<usize>>,
    pub(super) parallel_tests: bool,
    pub(super) strong_parts: Vec<usize>,
    // current remains the completed count for existing clients and learning.
    pub(super) current: usize,
    pub(super) completed: Vec<usize>,
    pub(super) running: Vec<usize>,
    pub(super) failed: Vec<usize>,
    // A new local failure gets a direct retry even after unrelated setbacks.
    pub(super) retry_failed: bool,
    pub(super) setbacks: usize,
    pub(super) experience: Experience,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) learning_version: Option<usize>,
    pub(super) switches: usize,
    pub(super) context_limited: bool,
    // Only a change of strategy after solo difficulties is evidence for learning.
    pub(super) delegated_after_stall: bool,
    pub(super) rejected_tree: String,
}
impl Adaptation {
    pub(super) fn restart(&mut self) {
        self.current = 0;
        self.completed.clear();
        self.running.clear();
        self.failed.clear();
        self.retry_failed = false;
    }
    pub(super) fn reset(&mut self) {
        self.parts.clear();
        self.parallel_tests = false;
        self.depends_on.clear();
        self.strong_parts.clear();
        self.restart();
        self.setbacks = 0;
        self.switches = 0;
        self.context_limited = false;
        self.delegated_after_stall = false;
        self.rejected_tree.clear();
    }

    /// Назначает части по явному плану руководителя.
    ///
    /// Требуются от 2 до 4 непустых групп; объединение путей групп после
    /// сортировки должно в точности совпадать с отсортированными выбранными
    /// файлами без дубликатов. Иначе части не меняются, возвращается ошибка.
    pub(super) fn assign(&mut self, files: &[String], groups: Vec<Vec<String>>) -> Result<()> {
        ensure!(
            (2..=4).contains(&groups.len()),
            "ожидается от 2 до 4 групп, получено {}",
            groups.len()
        );
        ensure!(
            groups.iter().all(|g| !g.is_empty()),
            "группы не должны быть пустыми"
        );
        let mut flat: Vec<&String> = groups.iter().flatten().collect();
        ensure!(
            flat.iter().collect::<std::collections::HashSet<_>>().len() == flat.len(),
            "пути в группах не должны повторяться"
        );
        flat.sort();
        let mut selected: Vec<&String> = files.iter().collect();
        selected.sort();
        ensure!(
            flat == selected,
            "набор путей групп должен в точности совпадать с выбранными файлами"
        );
        self.depends_on.clear();
        self.strong_parts.clear();
        self.parts = groups;
        self.restart();
        self.delegated_after_stall = false;
        Ok(())
    }

    // File count and historical overlap are hints for the lead, not evidence
    // of independent work. A replacement inherits the entire assignment.
    pub(super) fn plan(&mut self, files: &[String], requested: bool) -> bool {
        if files.is_empty() || !self.parts.is_empty() {
            return false;
        }
        if requested && files.len() > 1 {
            let mid = files.len().div_ceil(2);
            self.parts = vec![files[..mid].to_vec(), files[mid..].to_vec()];
            self.strong_parts.clear();
        } else if self.setbacks >= 2 {
            self.parts = vec![files.to_vec()];
        } else {
            return false;
        }
        self.delegated_after_stall = self.setbacks >= 2;
        self.depends_on.clear();
        self.restart();
        true
    }

    // Pack adjacent paths using actual JSON sizes (including escapes).
    // Greedy maximal prefixes minimize the number of order-preserving groups.
    pub(super) fn fit_context(
        &mut self,
        paths: &[String],
        sources: &BTreeMap<String, String>,
    ) -> Result<bool> {
        let mut groups = Vec::new();
        let mut group = Vec::new();
        let mut bytes = 2; // {}
        for path in paths {
            let body = sources.get(path).context("Нет файла назначения")?;
            let entry = serde_json::to_vec(path)?.len() + 1 + serde_json::to_vec(body)?.len();
            ensure!(
                entry + 2 <= workspace::FILE_CONTEXT_BYTES,
                "Файл превышает лимит контекста"
            );
            if bytes + usize::from(!group.is_empty()) + entry > workspace::FILE_CONTEXT_BYTES {
                groups.push(std::mem::take(&mut group));
                bytes = 2;
            }
            bytes += usize::from(!group.is_empty()) + entry;
            group.push(path.clone());
        }
        if groups.is_empty() {
            return Ok(false);
        }
        groups.push(group);
        ensure!(groups.len() <= 4, "Выберите меньше файлов для изменения");
        let strong = self.strong_parts.contains(&1);
        self.assign(paths, groups)?;
        if strong {
            self.strong_parts = (1..=self.parts.len()).collect();
        }
        self.delegated_after_stall = self.setbacks >= 2 || self.switches >= 3;
        Ok(true)
    }

    /// '#' cannot collide with a permanent specialist's identifier.
    pub(super) fn role(&self, index: usize) -> String {
        if self.parts.is_empty() {
            return "developer".to_string();
        }
        let base = if self.parts.len() == 1 { 2 } else { 1 };
        format!("developer#{}", base + index)
    }
}

// No job, model request, or write lock on the project database.
// Merged jobs are immutable. Restarting also rebuilds missing snapshots.
pub(super) fn background(f: Factory) {
    std::thread::spawn(move || {
        let mut seen = None;
        loop {
            if let Err(e) = refresh(&f, &mut seen) {
                eprintln!("Фоновый анализ фабрик — {e}");
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}

fn refresh(f: &Factory, seen: &mut Option<i64>) -> Result<()> {
    let db = f.db()?;
    db.busy_timeout(Duration::ZERO)?;
    let count = db.query_row(
        "SELECT count(*) FROM dev_jobs WHERE state='merged'",
        [],
        |row| row.get(0),
    )?;
    if *seen == Some(count) {
        return Ok(());
    }
    let teams = db
        .prepare("SELECT DISTINCT team FROM dev_jobs WHERE state='merged'")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for team in teams {
        // Retain the newest twenty outcomes independently for each pinned
        // assignment. Equal repository paths do not imply shared experience.
        #[derive(Deserialize)]
        struct Assignment {
            #[serde(default)]
            project: Option<String>,
            #[serde(default)]
            policy: String,
        }
        let mut recent: BTreeMap<String, Vec<Vec<u8>>> = BTreeMap::new();
        {
            let mut query = db.prepare(
                "SELECT doc FROM dev_jobs WHERE team=? AND state='merged' ORDER BY rowid DESC",
            )?;
            for row in query.query_map([&team], |row| row.get::<_, Vec<u8>>(0))? {
                let doc = row?;
                let Ok(assignment) = serde_json::from_slice::<Assignment>(&doc) else {
                    continue;
                };
                if assignment.project.is_some() && assignment.policy.is_empty() {
                    continue;
                }
                let scope =
                    projects::scope(&team, assignment.project.as_deref(), &assignment.policy);
                let docs = recent.entry(scope).or_default();
                if docs.len() < 20 {
                    docs.push(doc);
                }
            }
        }
        for (scope, docs) in recent {
            let experience = evaluate(&docs);
            if Experience::load(f, &scope) != experience {
                experience.save(f, &scope)?;
            }
        }
    }
    *seen = Some(count);
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Outcome {
    files: Vec<String>,
    adaptation: Adaptation,
}

// Replay the peak file count per developer, not elapsed time.
// A later clean solo completion supersedes a prior preference for splitting.
fn evaluate(docs: &[Vec<u8>]) -> Experience {
    let mut result = Experience::default();
    let mut decisions = BTreeMap::new();
    for doc in docs {
        let Ok(Outcome {
            files,
            adaptation: a,
        }) = serde_json::from_slice(doc)
        else {
            continue;
        };
        result.reviewed += 1;
        if a.parts.is_empty() && a.setbacks == 0 && files.len() > 1 {
            for file in files {
                decisions.entry(file).or_insert(false);
            }
            continue;
        }
        if a.current != a.parts.len() || a.parts.len() < 2 || !a.delegated_after_stall {
            continue;
        }
        let largest = a.parts.iter().map(Vec::len).max().unwrap_or(0);
        if largest == 0 || largest >= files.len() {
            continue;
        }
        if Adaptation::default().assign(&files, a.parts).is_err() {
            continue;
        }
        result.samples += 1;
        result.saved += files.len() - largest;
        for file in files {
            decisions.entry(file).or_insert(true);
        }
    }
    result.learned = decisions
        .into_iter()
        .filter_map(|(path, use_split)| use_split.then_some(path))
        .collect();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_learns_from_merges_without_changing_active_work() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let db = f.db()?;
        let mut seen = None;
        for team in ["a", "b"] {
            db.execute("INSERT INTO dev_teams VALUES(?,?)", params![team, b"{}"])?;
        }
        let mut merged = json!({"messages":["private"],"files":["a","b"],"adaptation":{"parts":[["a"],["b"]],"current":2,"setbacks":2}});
        assert!(evaluate(&[serde_json::to_vec(&merged)?]).learned.is_empty());
        merged["adaptation"]["delegated_after_stall"] = true.into();
        let insert = |id: &str, team: &str, state: &str, doc: &V| {
            db.execute(
                "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES(?,?,1,?,?)",
                params![id, team, state, serde_json::to_vec(doc).unwrap()],
            )
        };
        insert("1", "a", "merged", &merged)?;
        insert("2", "b", "running", &merged)?;
        insert("3", "a", "running", &merged)?;
        assert_eq!(Experience::load(&f, "a"), Experience::default());
        refresh(&f, &mut seen)?;
        let learned = Experience::load(&f, "a");
        assert_eq!(learned.learned, ["a", "b"]);
        assert_eq!(learned.saved, 1);
        assert!(!serde_json::to_string(&learned)?.contains("private"));
        assert_eq!(Experience::load(&f, "b"), Experience::default());
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM dev_jobs WHERE state='running' AND rev=1",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        let mut next = Adaptation {
            experience: learned,
            ..Default::default()
        };
        assert!(!next.plan(&["c".into(), "d".into()], false));
        assert!(!next.plan(&["a".into(), "d".into()], false));
        insert("4", "a", "merged", &json!({"files":["a","b"]}))?;
        refresh(&f, &mut seen)?;
        assert!(Experience::load(&f, "a").learned.is_empty());
        assert!(next.parts.is_empty());
        assert_eq!(next.experience.learned, ["a", "b"]);
        Ok(())
    }

    #[test]
    fn merged_experience_is_partitioned_even_for_identical_paths() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let db = f.db()?;
        db.execute("INSERT INTO dev_teams VALUES(?,?)", params!["team", b"{}"])?;
        let merged = json!({
            "project":"first", "policy":"first-binding", "files":["a","b"],
            "adaptation":{"parts":[["a"],["b"]],"current":2,"delegated_after_stall":true}
        });
        db.execute(
            "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES('first','team',1,'merged',?)",
            params![serde_json::to_vec(&merged)?],
        )?;
        for n in 0..21 {
            let other = json!({
                "project":"second", "policy":"second-binding", "files":["a","b"]
            });
            db.execute(
                "INSERT INTO dev_jobs(id,team,rev,state,doc) VALUES(?,'team',1,'merged',?)",
                params![format!("other{n}"), serde_json::to_vec(&other)?],
            )?;
        }
        refresh(&f, &mut None)?;
        let first = projects::scope("team", Some("first"), "first-binding");
        let second = projects::scope("team", Some("second"), "second-binding");
        let reassigned = projects::scope("team", Some("first"), "new-binding");
        assert_eq!(Experience::load(&f, &first).learned, ["a", "b"]);
        assert!(Experience::load(&f, &second).learned.is_empty());
        assert_eq!(Experience::load(&f, &second).reviewed, 20);
        assert_eq!(Experience::load(&f, &reassigned), Experience::default());
        assert_eq!(Experience::load(&f, "team"), Experience::default());
        Ok(())
    }

    #[test]
    fn hires_are_bounded_and_reset_on_replan() {
        let mut a = Adaptation::default();
        let paths: Vec<_> = (0..24).map(|i| format!("file{i}")).collect();
        assert!(!a.plan(&paths[..1], true));
        assert!(!a.plan(&paths[..3], false));
        assert!(!a.plan(&paths, false));
        a.reset();
        a.setbacks = 2;
        assert!(a.plan(&paths[..3], false));
        assert_eq!(a.parts, [paths[..3].to_vec()]);
        assert_eq!(a.role(0), "developer#2");
        assert!(a.delegated_after_stall);
        a.reset();
        a.switches = 3;
        assert!(!a.plan(&paths[..2], false));
        a.reset();
        assert!(!a.delegated_after_stall);
        assert!(a.parts.is_empty());
        assert_eq!(a.setbacks, 0);
        for n in 2..=24 {
            a.reset();
            assert!(a.plan(&paths[..n], true));
            assert_eq!(a.parts.len(), 2);
            assert_eq!(a.parts.concat(), paths[..n]);
        }
    }

    #[test]
    fn context_groups_preserve_related_files_and_count_json_escapes() -> Result<()> {
        let mut a = Adaptation::default();
        let paths = ["module", "tests", "other", "docs"].map(String::from);
        let mut sources: BTreeMap<_, _> = paths
            .iter()
            .map(|p| (p.clone(), "a".repeat(30_000)))
            .collect();
        assert!(!a.fit_context(&paths, &sources)?);
        sources.insert(paths[0].clone(), "\n".repeat(40_000));
        assert!(a.fit_context(&paths, &sources)?);
        assert_eq!(a.parts, [paths[..2].to_vec(), paths[2..].to_vec()]);
        Ok(())
    }

    #[test]
    fn assign_groups_valid_and_invalid() {
        let files = ["a".to_string(), "b".to_string(), "c".to_string()];
        let mut a = Adaptation::default();
        let valid = vec![files[..2].to_vec(), files[2..].to_vec()];
        a.assign(&files, valid.clone()).unwrap();
        for groups in [
            vec![files.to_vec()],
            vec![files.to_vec(), vec![]],
            vec![files.to_vec(), vec!["d".into()]],
            vec![files[..1].to_vec(), files[2..].to_vec()],
            vec![files[..1].to_vec(), files.to_vec()],
        ] {
            assert!(a.assign(&files, groups).is_err());
            assert_eq!(a.parts, valid);
        }
    }
}
