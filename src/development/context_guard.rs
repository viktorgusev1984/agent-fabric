use super::*;

pub(super) struct LeadProject {
    pub(super) inventory: BTreeMap<String, usize>,
    pub(super) directory: Option<tempfile::TempDir>,
}

// Never include an untrusted path, matching line or rejected value in an error.
impl Workspace<'_> {
    // A policy may list individual files. Do not reintroduce a rejected
    // indexed path via the list of allowed destinations sent to the lead.
    pub(super) fn planning_paths(&self, inventory: &BTreeMap<String, usize>) -> Result<Vec<&str>> {
        let indexed = self.files()?;
        Ok(self
            .policy
            .paths
            .iter()
            .filter(|p| {
                self.safe(p).is_ok() && (!indexed.contains(p) || inventory.contains_key(*p))
            })
            .map(String::as_str)
            .collect())
    }

    pub(super) fn lead_directory(&self, tree: &str) -> Result<Option<tempfile::TempDir>> {
        if self.policy.whole_project() {
            return Ok(self.research_project(Some(tree))?.directory);
        }
        Ok(None)
    }

    // The coordinator owns an index, not a checked-out working tree. Never
    // share its .git directory, credentials, or another task's checkout.
    pub(super) fn lead_project(&self, model: &V) -> Result<LeadProject> {
        if model["kind"] == "qwen-code" && self.policy.whole_project() {
            let tree = self.git(&["write-tree"], "")?;
            return self.research_project(Some(tree.trim()));
        }
        let directory = (model["kind"] == "qwen-code")
            .then(tempfile::tempdir)
            .transpose()?;
        let mut allowed = BTreeMap::new();
        self.visit_sources(110000, |path, size, body| {
            if let Some(dir) = &directory {
                let file = dir.path().join(&path);
                fs::create_dir_all(file.parent().unwrap())?;
                fs::File::create_new(file)?.write_all(body.as_bytes())?;
            }
            allowed.insert(path, size);
            Ok(())
        })?;
        Ok(LeadProject {
            inventory: allowed,
            directory,
        })
    }

    // Never share the planner directory with the lead or the coordinator index.
    pub(super) fn planner_project(&self) -> Result<tempfile::TempDir> {
        self.research_project(None)?.directory.context("Нет снимка для планировщика")
    }

    // The planner uses the scoped index. For a repository-wide lead, read
    // both names and blobs from one immutable tree, even during parallel work.
    fn research_project(&self, tree: Option<&str>) -> Result<LeadProject> {
        let dir = tempfile::tempdir()?;
        let mut inventory = BTreeMap::new();
        let rules = self.policy.path_rules();
        let mut unavailable = BTreeMap::new();
        let mut sources = Vec::new();
        let files = match tree {
            Some(oid) => self.tree_inventory(oid)?,
            None => self.inventory()?,
        };
        for (path, size) in files {
            if tree.is_none() && projects::check_paths(&rules, [&*path]).is_err() {
                continue;
            }
            if size > workspace::SOURCE_BYTES {
                unavailable.insert(path, "too large");
            } else {
                let reason = "binary or withheld by data policy";
                unavailable.insert(path.clone(), reason);
                sources.push((path, size));
            }
        }
        self.visit_tree_text(tree.unwrap_or_default(), &sources, &mut |path, size, body| {
            let file = dir.path().join(&path);
            fs::create_dir_all(file.parent().unwrap())?;
            fs::File::create_new(file)?.write_all(body.as_bytes())?;
            unavailable.remove(&path);
            if size > self.editable_bytes()
                || self.policy.check_writable(&path).is_err()
                || projects::check_paths(&rules, [path.as_str()]).is_err()
            {
                unavailable.insert(path, "read only");
            } else if tree.is_some() {
                inventory.insert(path, size);
            }
            Ok(())
        })?;
        // A dot-prefixed name can never collide with an approved source.
        let mut index = fs::File::create_new(dir.path().join(".fabric-availability"))?;
        for (path, reason) in unavailable {
            writeln!(index, "{path}  {reason}")?;
        }
        Ok(LeadProject { directory: Some(dir), inventory })
    }

    pub(super) fn developer_sources(&self, tree: &str) -> Result<temporary_workers::Files> {
        if !self.policy.whole_project() {
            return self.session_sources();
        }
        let mut files = BTreeMap::new();
        let paths: Vec<_> = self.tree_inventory(tree)?.into_iter()
            .filter(|(_, size)| *size <= workspace::SOURCE_BYTES)
            .collect();
        self.visit_tree_text(tree, &paths, &mut |path, _, body| {
            files.insert(path, body);
            Ok(())
        })?;
        Ok(files)
    }

    // One checked snapshot for the whole wave, before any sibling can edit the index.
    pub(super) fn session_sources(&self) -> Result<temporary_workers::Files> {
        if self.policy.whole_project() {
            return self.developer_sources(self.git(&["write-tree"], "")?.trim());
        }
        let mut files = BTreeMap::new();
        self.visit_sources(self.editable_bytes(), |path, _, body| {
            files.insert(path, body);
            Ok(())
        })?;
        Ok(files)
    }

    fn visit_sources(
        &self,
        limit: usize,
        mut visit: impl FnMut(String, usize, String) -> Result<()>,
    ) -> Result<()> {
        let rules = self.policy.path_rules();
        let paths: Vec<_> = self
            .inventory()?
            .into_iter()
            .filter(|(path, size)| {
                *size <= limit && projects::check_paths(&rules, [path.as_str()]).is_ok()
            })
            .collect();
        self.visit_tree_text("", &paths, &mut visit)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn factory_ui_and_tests_can_be_assigned_together_under_the_local_filter() -> Result<()> {
        let d = tempfile::tempdir()?;
        let f = Factory::open(d.path().into())?;
        let p: Policy = serde_json::from_value(json!({
            "repository":"a/b","base":"main","paths":["web/","tests/"],
            "check":["/usr/bin/true"],"exclude":["nessy","dp-auth","/Users/","/private/tmp/","tgpt/","deepseek"]
        }))?;
        let w = Workspace::open(&f, &p, "ui")?;
        let names = [
            "web/factories.ts",
            "web/factories.html",
            "web/timeline.ts",
            "tests/timeline.test.ts",
        ]
        .map(String::from);
        for name in &names {
            let body = fs::read_to_string(name)?;
            w.safe(&body).with_context(|| name.clone())?;
            let blob = w.git(&["hash-object", "-w", "--stdin"], &body)?;
            w.git(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{},{name}", blob.trim()),
                ],
                "",
            )?;
        }
        let project = w.lead_project(&V::Null)?;
        assert!(names.iter().all(|n| project.inventory.contains_key(n)));
        let snapshot = w.recovery_snapshot(&names)?;
        assert_eq!(snapshot, w.session_sources()?);
        assert!(w.safe("private dp-auth configuration").is_err());
        Ok(())
    }

    #[test]
    fn mixed_index_keeps_text_after_non_utf8_and_nul_blobs() -> Result<()> {
        let d = tempfile::tempdir()?;
        let f = Factory::open(d.path().into())?;
        let p: Policy = serde_json::from_value(json!({
            "repository":"a/b","base":"main","paths":["src/"],"check":["/usr/bin/true"],
            "protected":["src/Z.txt"]
        }))?;
        let w = Workspace::open(&f, &p, "mixed")?;
        let binary = d.path().join("blob");
        for (path, body) in [
            ("src/image.png", &b"\x89PNG\r\n\x1a\n"[..]),
            ("src/zero", b"x\0y"),
            ("src/z.txt", b"first\nsecond\n"),
        ] {
            fs::write(&binary, body)?;
            let blob = w.git(&["hash-object", "-w", "--", binary.to_str().unwrap()], "")?;
            w.git(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{},{path}", blob.trim()),
                ],
                "",
            )?;
        }
        let large = "x".repeat(workspace::FILE_CONTEXT_BYTES + 1);
        let blob = w.git(&["hash-object", "-w", "--stdin"], &large)?;
        w.git(&["update-index", "--add", "--cacheinfo",
            &format!("100644,{},src/reference.ts", blob.trim())], "")?;
        let snapshot = w.planner_project()?;
        assert_eq!(fs::read_to_string(snapshot.path().join("src/reference.ts"))?, large);
        let index = fs::read_to_string(snapshot.path().join(".fabric-availability"))?;
        assert!(index.contains("src/reference.ts  read only"));
        assert!(index.contains("src/z.txt  read only"));
        assert!(index.contains("src/image.png") && index.contains("src/zero"));
        assert!(!snapshot.path().join("src/image.png").exists());
        let project = w.lead_project(&json!({"kind":"qwen-code"}))?;
        assert_eq!(project.inventory.keys().collect::<Vec<_>>(), ["src/z.txt"]);
        let dir = project.directory.unwrap();
        assert_eq!(fs::read_dir(dir.path().join("src"))?.count(), 1);
        assert_eq!(
            fs::read_to_string(dir.path().join("src/z.txt"))?,
            "first\nsecond\n"
        );
        assert_eq!(
            w.session_sources()?.keys().collect::<Vec<_>>(),
            ["src/z.txt"]
        );
        assert!(w.read(&["src/image.png".into()]).is_err());
        Ok(())
    }
    #[test]
    fn lead_reads_pinned_sources_outside_edit_scope_without_widening_assignments() -> Result<()> {
        let d = tempfile::tempdir()?;
        let f = Factory::open(d.path().into())?;
        let policy: Policy = serde_json::from_value(json!({
            "repository":"a/b","base":"main","paths":["src/"],"check":["/usr/bin/true"],
            "protected":["src/reference.ts"],"exclude":["internal/"]
        }))?;
        let w = Workspace::open(&f, &policy, "lead")?;
        let add = |path: &str, body: &str| -> Result<()> {
            let blob = w.git(&["hash-object","-w","--stdin"], body)?;
            w.git(&["update-index","--add","--cacheinfo",
                &format!("100644,{},{path}", blob.trim())], "")?;
            Ok(())
        };
        add("src/main.ts","code")?;
        add("src/reference.ts","guide")?;
        add("scripts/check.ts","original")?;
        add("package.json","{}")?;
        add("internal/notes.md","excluded")?;
        add(".local/settings.json","{}")?;
        add("docs/private.md","password=example")?;
        add("docs/large.md",&"x".repeat(150000))?;
        let tree = w.git(&["write-tree"], "")?;
        add("scripts/check.ts","changed")?;
        let project = w.research_project(Some(tree.trim()))?;
        assert_eq!(project.inventory.keys().collect::<Vec<_>>(), ["src/main.ts"]);
        let dir = project.directory.unwrap();
        let root = dir.path();
        assert_eq!(fs::read_to_string(root.join("scripts/check.ts"))?, "original");
        for name in ["src/reference.ts", "package.json", "docs/large.md"] {
            assert!(root.join(name).is_file());
        }
        for name in ["internal/notes.md", "docs/private.md", ".local", ".git"] {
            assert!(!root.join(name).exists());
        }
        let index = fs::read_to_string(root.join(".fabric-availability"))?;
        assert!(index.contains("scripts/check.ts  read only"));
        assert!(index.contains("docs/private.md  binary or withheld"));
        assert!(!index.contains("internal/notes") && !index.contains("password"));
        assert!(w.read(&["scripts/check.ts".into()]).is_err());
        assert!(!w.session_sources()?.contains_key("scripts/check.ts"));
        assert!(!w.planner_project()?.path().join("scripts/check.ts").exists());
        assert!(w.lead_directory(tree.trim())?.is_none());
        let mut all = policy.clone();
        all.paths = vec!["*".into()];
        let full = Workspace::open(&f, &all, "lead")?;
        let sources = full.developer_sources(tree.trim())?;
        assert_eq!(sources["scripts/check.ts"], "original");
        assert_eq!(sources["docs/large.md"].len(), 150000);
        assert!(sources.contains_key("src/reference.ts"));
        assert!(!sources.contains_key("docs/private.md"));
        for path in [".local/settings.json", "internal/notes.md"] {
            assert!(!sources.contains_key(path));
        }
        let lead = full.lead_directory(tree.trim())?.unwrap();
        assert_eq!(fs::read_to_string(lead.path().join("scripts/check.ts"))?, "original");
        let research = full.planner_project()?;
        for dir in [research.path(), lead.path()] {
            assert!(dir.join("scripts/check.ts").exists());
            assert!(!dir.join("docs/private.md").exists());
            let manifest = fs::read_to_string(dir.join(".fabric-availability"))?;
            assert!(manifest.contains("docs/private.md  binary or withheld") && !manifest.contains("docs/large.md"));
        }
        assert!(full.recovery_snapshot(&["docs/private.md".into()]).is_err());
        assert!(!full.session_sources()?.contains_key("docs/private.md"));
        assert_eq!(full.recovery_snapshot(&["docs/large.md".into()])?["docs/large.md"].len(), 150000);
        Ok(())
    }

    #[test]
    fn protected_source_is_never_sent_or_overwritten() -> Result<()> {
        let d = tempfile::tempdir()?;
        let f = Factory::open(d.path().into())?;
        let p = Policy {
            repository: "a/b".into(),
            base: "main".into(),
            paths: vec!["src/".into()],
            check: vec!["/usr/bin/true".into()],
            git_auth: false,
            merge: None,
            protected: vec![],
            max_iterations: None,
            check_inputs: vec![],
            fix_checks: BTreeMap::new(),
            budget: None,
            exclude: vec!["excluded-value".into()],
        };
        let w = Workspace::open(&f, &p, "context")?;
        let blocked = "src/parser.rs";
        let public = "src/ok.rs";
        let sample = r#"s.strip_prefix("password=")"#;
        let secret = "password=example";
        ensure!(
            provider::check(&json!(sample)).is_err(),
            "reproduction failed"
        );
        for (path, body) in [
            (blocked, sample),
            (public, "pub fn ok() {}"),
            ("src/fixture.rs", secret),
            ("src/private.rs", "excluded-value"),
            ("src/schema.rs", "let password_field = value;"),
        ] {
            let blob = w.git(&["hash-object", "-w", "--stdin"], body)?;
            w.git(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{},{path}", blob.trim()),
                ],
                "",
            )?;
        }
        let project = w.lead_project(&json!({"kind":"qwen-code"}))?;
        let research = w.planner_project()?;
        let index = fs::read_to_string(research.path().join(".fabric-availability"))?;
        assert!(index.contains(blocked));
        assert!(!index.contains("password") && !index.contains("excluded-value"));
        assert!(!research.path().join(blocked).exists());
        assert!(!research.path().join(".git").exists());
        assert_eq!(fs::read_dir(research.path().join("src"))?.count(), 1);
        assert_eq!(fs::read_to_string(research.path().join(public))?, "pub fn ok() {}");
        assert_eq!(project.inventory.keys().collect::<Vec<_>>(), [public]);
        assert_eq!(w.session_sources()?.keys().collect::<Vec<_>>(), [public]);
        let dir = project.directory.unwrap();
        assert_eq!(
            fs::read_to_string(dir.path().join(public))?,
            "pub fn ok() {}"
        );
        assert!(!dir.path().join(".git").exists());
        assert_eq!(fs::read_dir(dir.path().join("src"))?.count(), 1);
        assert!(w.lead_project(&V::Null)?.directory.is_none());
        let paths = vec![public.into(), "src/new.rs".into()];
        let safe = w.read(&paths)?;
        assert!(!json!(safe).to_string().contains("password"));
        assert!(w.read(&[blocked.into()]).is_err());
        let mut mixed = paths.clone();
        mixed.extend([
            blocked.into(),
            "src/private.rs".into(),
            "src/excluded-value.rs".into(),
        ]);
        assert_eq!(w.requested_files(&mixed)?, paths);
        assert!(w.requested_files(&mixed[2..])?.is_empty());
        assert!(w.requested_files(&["../src/ok.rs".into()]).is_err());
        let outside = ["Cargo.toml".into(), public.into()];
        assert_eq!(w.requested_files(&outside)?, [public]);
        assert!(w.read(&outside).is_err());
        assert!(w.read(&mixed).is_err());
        w.safe(include_str!("workspace.rs"))?;
        assert!(
            w.edit(
                &[blocked.into()],
                &json!([{"path":blocked,"old":sample,"new":"oops"}])
            )
            .is_err()
        );
        let base = w.git(&["write-tree"], "")?;
        assert!(
            w.edit(
                &paths,
                &json!([{"path":"src/new.rs","old":"","new":secret}])
            )
            .is_err()
        );
        assert_eq!(base, w.git(&["write-tree"], "")?);
        for forbidden in [
            secret,
            "excluded-value",
            "Bearer syntheticonly",
            "authorization: synthetic",
        ] {
            let err = w
                .edit(&paths, &json!([{"path":public,"old":"ok","new":forbidden}]))
                .unwrap_err();
            assert!(!err.to_string().contains(forbidden));
            assert_eq!(base, w.git(&["write-tree"], "")?);
        }
        w.edit(&paths, &json!([{"path":public,"old":"ok","new":"ready"}]))?;
        assert!(w.diff(base.trim())?.contains("ready"));
        assert_eq!(w.git(&["show", &format!(":{blocked}")], "")?, sample);
        Ok(())
    }
}
