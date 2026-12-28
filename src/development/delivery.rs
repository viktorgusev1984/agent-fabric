use super::*;
use std::process::{Command, Stdio};

impl Workspace<'_> {
    // Only the configured GitHub repository is reachable. No model output
    // becomes arguments, public metadata, URLs or merge instructions.
    fn api(&self, method: &str, path: &str, data: &V) -> Result<V> {
        let mut cmd = Command::new("gh");
        cmd.env("GH_PROMPT_DISABLED", "1")
            .env_remove("GH_DEBUG")
            .args([
                "api",
                "--hostname",
                "github.com",
                "--method",
                method,
                &format!("repos/{}/{path}", self.policy.repository),
            ])
            .stderr(Stdio::null());
        if self.policy.git_auth {
            let mut auth = Command::new("git");
            auth.env("GIT_TERMINAL_PROMPT", "0")
                .env("GCM_INTERACTIVE", "never")
                .args(["credential", "fill"])
                .stderr(Stdio::null());
            let (ok, out) = workspace::run(auth, &format!("url={}\n\n", self.remote()), 30)?;
            let token = out
                .lines()
                .find_map(|s| s.strip_prefix("password="))
                .filter(|s| ok && !s.is_empty())
                .context("Нужна авторизация GitHub")?;
            cmd.env("GH_TOKEN", token);
        }
        let mut body = String::new();
        if !data.is_null() {
            cmd.args(["--input", "-"]);
            body = data.to_string();
        }
        let (ok, s) = workspace::run(cmd, &body, 60)?;
        ensure!(
            ok,
            "GitHub · {method} {}. Проверьте авторизацию, сеть и правила ветки",
            path.split('/').next().unwrap_or_default()
        );
        parse(&s)
    }
    pub fn deliver(&self, t: &Team, j: &mut Job, meter: analytics::Meter) -> Result<()> {
        let mut operations = Vec::new();
        let mut call = |method: &str, path: &str, data: &V| {
            let (response, op) = meter.measure("github", "github", || self.api(method, path, data));
            operations.push(op);
            response
        };
        let outcome = if j.stage == Stage::Publish {
            self.publish(t, j, &mut call)
        } else {
            self.merge(j, &mut call, |j| projects::revalidate(t, j, self.policy))
        };
        j.pending_operations.extend(operations);
        outcome
    }
    fn publish(
        &self,
        t: &Team,
        j: &mut Job,
        call: &mut impl FnMut(&str, &str, &V) -> Result<V>,
    ) -> Result<()> {
        let branch = format!("factory/{}", j.id);
        let head = format!(
            "{}:{branch}",
            self.policy.repository.split('/').next().unwrap()
        );
        let meta = call(
            "GET",
            &format!("pulls?state=all&head={head}&base={}", self.policy.base),
            &V::Null,
        )?;
        let existing = list(&meta)?.first();
        if let Some(pr) = existing {
            ensure!(
                pr["state"] == "open" && pr["head"]["repo"]["full_name"] == self.policy.repository,
                "PR закрыт или подменён"
            );
            j.pr = Some(pr["number"].as_u64().context("Нет номера PR")?);
        } else {
            ensure!(j.pr.is_none(), "PR не найден");
        }
        self.diff(&j.base)?;
        ensure!(
            self.git(&["rev-parse", &format!("{}^{{tree}}", j.head)], "")?
                .trim()
                == j.tree,
            "Изменилось проверенное дерево"
        );
        projects::revalidate(t, j, self.policy)?;
        if j.task_expired()? {
            return Ok(());
        }
        self.git(
            &[
                "push",
                &self.remote(),
                &format!("{}:refs/heads/{branch}", j.head),
            ],
            "",
        )?;
        if j.pr.is_none() {
            projects::revalidate(t, j, self.policy)?;
            if j.task_expired()? {
                return Ok(());
            }
            let pr = call(
                "POST",
                "pulls",
                &json!({"head":branch,"base":self.policy.base,
                "title":format!("Development task {}", &j.id[..8]),
                "body":"Automated change. The configured local checks passed. Independent testing and review covered the acceptance criteria."}),
            )?;
            j.pr = Some(pr["number"].as_u64().context("Нет номера PR")?);
        }
        j.stage = Stage::Merge;
        let now = Utc::now().timestamp();
        j.merge_deadline = self
            .policy
            .merge_policy()
            .timeout()
            .map(|limit| now + limit);
        j.after = now + 1;
        j.log("github", "PR открыт. Проверяю ветку и результаты GitHub.");
        Ok(())
    }

    fn observe_pr(&self, j: &mut Job, pr: &V) -> Result<bool> {
        ensure!(
            pr["head"]["sha"] == j.head
                && pr["head"]["repo"]["full_name"] == self.policy.repository
                && pr["head"]["ref"] == format!("factory/{}", j.id)
                && pr["base"]["ref"] == self.policy.base,
            "Не совпадает ветка или проверенный коммит PR"
        );
        if pr["merged"] == true {
            j.record_merge(text(&pr["merge_commit_sha"])?)?;
            return Ok(false);
        }
        ensure!(
            pr["state"] == "open" && pr["merged"] == false,
            "PR закрыт или состояние неизвестно"
        );
        if self.policy.merge_policy().timeout().is_none() {
            j.pause_merge("Автослияние отключено. Проверьте и слейте PR в GitHub, затем продолжите задачу для сверки.");
            return Ok(false);
        }
        if j.task_expired()? || j.merge_expired() {
            return Ok(false);
        }
        if pr["base"]["sha"] != j.base {
            let base = self.fetch_depth(64)?;
            ensure!(pr["base"]["sha"] == base, "Базовая ветка обновляется");
            projects::refresh_base(j, self, &base)?;
            return Ok(false);
        }
        Ok(true)
    }

    fn merge(
        &self,
        j: &mut Job,
        call: &mut impl FnMut(&str, &str, &V) -> Result<V>,
        authorize: impl FnOnce(&Job) -> Result<()>,
    ) -> Result<()> {
        use admission::Decision;
        let path = format!("pulls/{}", j.pr.context("Нет PR")?);
        // Even after expiry, reconcile an already merged PR before any new write.
        let pr = call("GET", &path, &V::Null)?;
        if !self.observe_pr(j, &pr)? {
            return Ok(());
        }
        let rules = self.policy.merge_policy().checks();
        let changed = projects::changed_paths(&j.base, self)?;
        let paths: Vec<_> = changed.split_terminator('\0').collect();
        ensure!(!paths.is_empty(), "Нет изменений для проверки");
        let mut required = Vec::new();
        for check in rules {
            if check.applies(&paths) {
                required.push(check);
            } else {
                j.note_once(&format!(
                    "{} не требуется для этого набора файлов · {}",
                    check.label(),
                    j.head
                ));
            }
        }
        let checks = call(
            "GET",
            &format!("commits/{}/check-runs?per_page=100", j.head),
            &V::Null,
        );
        let decision = match checks {
            Ok(checks) => match call("GET", &format!("commits/{}/status", j.head), &V::Null) {
                Ok(status) => admission::evaluate(&j.head, &required, &checks, &status),
                Err(_) => Decision::Wait("статус коммита недоступен".into()),
            },
            Err(_) => Decision::Wait("список проверок GitHub недоступен".into()),
        };
        match decision {
            Decision::Wait(reason) => return j.wait_ci(&reason),
            Decision::Block(reason) => {
                j.pause_merge(&format!(
                    "{reason}. Проверьте результаты в GitHub и повторите проверку."
                ));
                return Ok(());
            }
            Decision::Ready => {}
        }
        if pr["mergeable"].is_null() {
            return j.wait_ci("GitHub рассчитывает возможность слияния");
        }
        let current = call("GET", &path, &V::Null)?;
        if !self.observe_pr(j, &current)? {
            return Ok(());
        }
        if current["mergeable"].is_null() {
            return j.wait_ci("GitHub повторно проверяет ветку");
        }
        if current["mergeable"] != true || current["mergeable_state"] != "clean" {
            j.pause_merge("GitHub блокирует слияние. Проверьте ревью и требования ветки.");
            return Ok(());
        }
        authorize(j)?;
        if j.task_expired()? || j.merge_expired() {
            return Ok(());
        }
        let result = call(
            "PUT",
            &format!("{path}/merge"),
            &json!({"sha":j.head,"merge_method":"merge"}),
        )?;
        ensure!(result["merged"] == true, "GitHub не подтвердил слияние");
        j.record_merge(text(&result["sha"])?)
    }
}

impl Job {
    fn record_merge(&mut self, sha: &str) -> Result<()> {
        ensure!(projects::valid_oid(sha), "GitHub не вернул SHA слияния");
        self.merged = sha.into();
        self.stage = Stage::Done;
        self.state = "merged".into();
        self.log("github", "GitHub подтвердил слияние.");
        Ok(())
    }

    fn pause_merge(&mut self, reason: &str) {
        self.state = "paused".into();
        self.log("github", reason);
    }

    fn note_once(&mut self, message: &str) {
        if !self
            .history
            .iter()
            .rev()
            .take_while(|e| e["role"] == "github")
            .any(|e| e["text"] == message)
        {
            self.log("github", message);
        }
    }

    fn task_expired(&mut self) -> Result<bool> {
        if budget::Guard::for_job(self)?.expired() {
            self.pause_merge("Истёк общий срок задачи. Проверьте ветку и PR вручную.");
            return Ok(true);
        }
        Ok(false)
    }

    fn merge_expired(&mut self) -> bool {
        if self
            .merge_deadline
            .is_some_and(|end| Utc::now().timestamp() < end)
        {
            return false;
        }
        self.pause_merge("Срок ожидания CI истёк или не задан. Проверьте PR вручную в GitHub. После слияния продолжите задачу для сверки.");
        true
    }

    fn wait_ci(&mut self, reason: &str) -> Result<()> {
        if !self.merge_expired() {
            let deadline = self.merge_deadline.context("Нет срока ожидания CI")?;
            self.after = (Utc::now().timestamp() + 20).min(deadline);
            self.note_once(&format!(
                "Ожидаю CI · {reason} · до {}",
                DateTime::from_timestamp(deadline, 0).context("Неверный срок CI")?
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recheck_authority_head_and_receipt_before_writing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let mut p = maintenance_boundary::sample_policy();
        p.merge = Some(admission::MergePolicy::Local {});
        let w = Workspace::open(&f, &p, "job")?;
        let base = w.git(&["write-tree"], "")?.trim().to_owned();
        w.edit(
            &["src/main.rs".into()],
            &json!([{"path":"src/main.rs","old":"","new":"fn main() {}"}]),
        )?;
        let head = "a".repeat(40);
        let receipt = "b".repeat(40);
        let t: Team =
            serde_json::from_value(json!({"id":"team","repository":p.repository,"base":p.base,
            "model":{},"prompt":"","source":null,"title":"Test","roles":{}}))?;
        f.db()?.execute(
            "INSERT INTO dev_teams VALUES(?,?)",
            params![t.id, serde_json::to_vec(&t)?],
        )?;
        let mut j = Job::new(&f, &t, &p, "test".into())?;
        j.stage = Stage::Merge;
        j.pr = Some(7);
        j.base = base;
        j.head = head.clone();
        let pr = json!({"head":{"sha":head,"ref":format!("factory/{}",j.id),"repo":{"full_name":p.repository}},
            "base":{"ref":p.base,"sha":j.base},"state":"open","merged":false,"mergeable":true,"mergeable_state":"clean"});
        j.merge_deadline = Some(Utc::now().timestamp() + 120);
        j.save(&f.db()?)?;
        let mut restored = job(&f.db()?, &j.id)?;
        assert_eq!(restored.merge_deadline, j.merge_deadline);
        // Expiry must stop a fresh write but allow a lost receipt to be recovered.
        let mut late = job(&f.db()?, &j.id)?;
        late.resources.as_mut().unwrap().budget =
            Some(serde_json::from_value(json!({"seconds":1}))?);
        late.profile.started = Some("2020-01-01T00:00:00Z".into());
        let mut current = pr.clone();
        for merged in [false, true] {
            current["merged"] = json!(merged);
            current["merge_commit_sha"] = json!(receipt);
            late.state = "running".into();
            w.merge(
                &mut late,
                &mut |method, path, _| {
                    assert_eq!((method, path), ("GET", "pulls/7"));
                    Ok(current.clone())
                },
                |_| panic!("no write after deadline"),
            )?;
            assert_eq!(late.state, if merged { "merged" } else { "paused" });
        }
        let mut writes = 0;
        for scenario in [
            "head changed",
            "permissions revoked",
            "lost response",
            "recover",
        ] {
            let mut reads = 0;
            let result = w.merge(
                &mut restored,
                &mut |method, path, data| {
                    if method == "PUT" {
                        writes += 1;
                        assert_eq!(scenario, "lost response");
                        assert_eq!(data["sha"], head);
                        bail!("lost response");
                    }
                    if path == "pulls/7" {
                        reads += 1;
                        let mut current = pr.clone();
                        if scenario == "head changed" && reads == 2 {
                            current["head"]["sha"] = json!("changed");
                        }
                        if scenario == "recover" {
                            current["merged"] = json!(true);
                            current["merge_commit_sha"] = json!(receipt);
                        }
                        return Ok(current);
                    }
                    if path.ends_with("/status") {
                        return Ok(json!({"total_count":0,"sha":head,"state":"pending"}));
                    }
                    Ok(json!({"total_count":0,"check_runs":[]}))
                },
                |_| {
                    ensure!(scenario != "permissions revoked", "revoked");
                    Ok(())
                },
            );
            assert_eq!(result.is_ok(), scenario == "recover", "{scenario}");
        }
        assert_eq!(writes, 1);
        assert_eq!(restored.merged, receipt);
        Ok(())
    }
}
