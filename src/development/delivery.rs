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
    pub fn deliver(&self, j: &mut Job, meter: analytics::Meter) -> Result<()> {
        let mut operations = Vec::new();
        let mut call = |method: &str, path: &str, data: &V| {
            let (response, op) = meter.measure("github", "github", || self.api(method, path, data));
            operations.push(op);
            response
        };
        let outcome = if j.stage == Stage::Publish {
            self.publish(j, &mut call)
        } else {
            self.merge(j, &mut call)
        };
        j.pending_operations.extend(operations);
        outcome
    }
    fn publish(
        &self,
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
        self.git(
            &[
                "push",
                &self.remote(),
                &format!("{}:refs/heads/{branch}", j.head),
            ],
            "",
        )?;
        if j.pr.is_none() {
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
        j.after = Utc::now().timestamp() + 5;
        j.log("github", "PR открыт. Проверяю ветку и результаты GitHub.");
        Ok(())
    }
    fn merge(&self, j: &mut Job, call: &mut impl FnMut(&str, &str, &V) -> Result<V>) -> Result<()> {
        let path = format!("pulls/{}", j.pr.context("Нет PR")?);
        let p = call("GET", &path, &V::Null)?;
        ensure!(
            p["head"]["sha"] == j.head
                && p["head"]["repo"]["full_name"] == self.policy.repository
                && p["head"]["ref"] == format!("factory/{}", j.id)
                && p["base"]["ref"] == self.policy.base,
            "Не совпадает ветка или проверенный коммит PR"
        );
        if p["merged"] == true {
            j.merged = text(&p["merge_commit_sha"])?.into();
            j.stage = Stage::Done;
            j.state = "merged".into();
            j.log("github", "GitHub подтвердил слияние. Все критерии приняты.");
            return Ok(());
        }
        ensure!(p["state"] == "open", "PR закрыт");
        if p["base"]["sha"] != j.base {
            let base = self.fetch()?;
            ensure!(p["base"]["sha"] == base, "Базовая ветка обновляется");
            // Rebuild on the new base. Keep the existing PR branch as the
            // other parent to avoid force pushes and stale review results.
            // A small maintenance patch can guide the next plan. It is
            // never applied directly or treated as an approval on the new base.
            let previous = if j.improvement.is_some() && self.policy.paths.len() == 1 {
                Some(self.diff(&j.base)?).filter(|diff| diff.len() <= 8192)
            } else {
                None
            };
            j.tree = base.clone();
            j.base = base;
            j.updated_base = true;
            j.workers.clear();
            j.adaptation.reset();
            j.tests.clear();
            j.requirements.clear();
            j.files.clear();
            j.stage = Stage::Plan;
            j.feedback = previous.map(|diff| format!(
                "Базовая ветка обновилась. Адаптируй предыдущие изменения к текущему коду и проверь заново. Предыдущий патч для справки\n{diff}"
            )).unwrap_or_default();
            j.log(
                "github",
                "Базовая ветка изменилась. Повторяю разработку и проверки на новой версии.",
            );
            return Ok(());
        }
        let checks = call(
            "GET",
            &format!("commits/{}/check-runs?per_page=100", j.head),
            &V::Null,
        )?;
        let status = call("GET", &format!("commits/{}/status", j.head), &V::Null)?;
        let runs = list(&checks["check_runs"])?;
        ensure!(
            checks["total_count"] == runs.len(),
            "Получены не все проверки"
        );
        let failed = runs.iter().any(|r| {
            r["status"] == "completed"
                && !matches!(
                    r["conclusion"].as_str(),
                    Some("success" | "skipped" | "neutral")
                )
        }) || matches!(status["state"].as_str(), Some("failure" | "error"));
        if failed {
            j.rework(
                "github",
                "Проверки GitHub не прошли. Исправь код с учётом обязательных проверок.",
            );
            return Ok(());
        }
        if runs.iter().any(|r| r["status"] != "completed")
            || status["total_count"] != 0 && status["state"] != "success"
            || p["mergeable"].is_null()
        {
            j.after = Utc::now().timestamp() + 20;
            return Ok(());
        }
        ensure!(
            p["mergeable"] == true && p["mergeable_state"] == "clean",
            "GitHub блокирует слияние. Проверьте ревью и требования ветки"
        );
        let result = call(
            "PUT",
            &format!("{path}/merge"),
            &json!({"sha":j.head,"merge_method":"merge"}),
        )?;
        ensure!(result["merged"] == true, "GitHub не подтвердил слияние");
        j.merged = text(&result["sha"])?.into();
        j.stage = Stage::Done;
        j.state = "merged".into();
        j.log("github", "GitHub подтвердил слияние. Все критерии приняты.");
        Ok(())
    }
}
