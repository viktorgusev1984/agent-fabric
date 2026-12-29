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

    // The coordinator owns an index, not a checked-out working tree. Never
    // share its .git directory, credentials, or another task's checkout.
    pub(super) fn lead_project(&self, model: &V) -> Result<LeadProject> {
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

    // One checked snapshot for the whole wave, before any sibling can edit the index.
    pub(super) fn session_sources(&self) -> Result<temporary_workers::Files> {
        let mut files = BTreeMap::new();
        self.visit_sources(workspace::FILE_CONTEXT_BYTES, |path, _, body| {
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
        let mut inventory = self.inventory()?;
        inventory.retain(|_, n| *n <= limit);
        // Test the actual indexed contents before offering paths to the planner.
        // Each read/edit/diff is independently checked again.
        let rules = self.policy.path_rules();
        for (path, size) in inventory {
            if projects::check_paths(&rules, [path.as_str()]).is_err() {
                continue;
            }
            let body = self.git(&["show", &format!(":{path}")], "")?;
            if body.len() == size && !body.contains('\0') && self.safe(&body).is_ok() {
                visit(path, size, body)?;
            }
        }
        Ok(())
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
