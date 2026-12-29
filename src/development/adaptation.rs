use super::*;

/// Only these aggregates cross job boundaries. Assignments are always per job.
#[derive(Default, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub(super) struct Experience {
    pub(super) learned: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) sources: BTreeMap<String, String>,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) specialists: Vec<specialists::Guest>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) rule_origin: Option<learning::Origin>,
    pub(super) switches: usize,
    pub(super) context_limited: bool,
    // Only a change of strategy after solo difficulties is evidence for learning.
    pub(super) delegated_after_stall: bool,
    pub(super) rejected_tree: String,
    pub(super) awaiting_lead: bool,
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
        self.specialists.clear();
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
        self.awaiting_lead = false;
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

    // A single saved group is a legacy solo retry, not a second developer.
    pub(super) fn role(&self, index: usize) -> String {
        if self.parts.len() <= 1 {
            return "developer".into();
        }
        format!("developer#{}", index + 1)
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
    id: String,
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
            id,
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
            if let std::collections::btree_map::Entry::Vacant(slot) = decisions.entry(file.clone()) {
                slot.insert(true);
                if !id.is_empty() {
                    result.sources.insert(file, id.clone());
                }
            }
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
        let mut merged = json!({"id":"source","messages":["private"],"files":["a","b"],"adaptation":{"parts":[["a"],["b"]],"current":2,"setbacks":2}});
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
        assert_eq!(learned.sources["a"], "source");
        let solo = serde_json::to_vec(&json!({"id":"later","files":["a","z"]}))?;
        let newer = evaluate(&[solo, serde_json::to_vec(&merged)?]);
        assert!(!newer.sources.contains_key("a"));
        assert_eq!(newer.sources["b"], "source");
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
        let next = Adaptation {
            experience: learned,
            ..Default::default()
        };
        assert_eq!(next.role(0), "developer");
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
    fn only_explicit_groups_number_developers() -> Result<()> {
        let mut a = Adaptation::default();
        let paths = ["module", "tests", "other", "docs"].map(String::from);
        a.parts = vec![paths.to_vec()];
        assert_eq!(a.role(0), "developer");
        a.assign(&paths, vec![paths[..2].to_vec(), paths[2..].to_vec()])?;
        assert_eq!(a.role(0), "developer#1");
        assert_eq!(a.role(1), "developer#2");
        a.reset();
        assert_eq!(a.role(0), "developer");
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
