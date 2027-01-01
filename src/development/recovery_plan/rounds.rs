use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Summary {
    reason: String,
    strategies: Vec<String>,
    no_progress: bool,
    repeated_refusal: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    available_for_request: Vec<String>,
}

pub(super) fn feedback(input: &str) -> String {
    // Preserve the tail of a failed check, including the failing test name.
    if input.len() <= 4096 {
        return input.to_owned();
    }
    let head: String = input.chars().take(500).collect();
    let tail: String = input
        .chars()
        .rev()
        .take(520)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}\n…\n{tail}")
}

impl RecoveryPlan {
    fn rollover(&mut self, hints: Vec<String>) -> Option<i64> {
        if self.attempts.len() != MAX_ATTEMPTS
            || (self.attempts.last()?.strategy == "pause" && hints.is_empty())
        {
            return None;
        }
        let reason = self.paused.take()?;
        self.previous_round = Some(Summary {
            reason,
            strategies: self.attempts.iter().map(|a| a.strategy.clone()).collect(),
            no_progress: self.attempts.iter().any(|a| a.no_progress),
            repeated_refusal: self.attempts.iter().any(|a| a.repeated_refusal),
            available_for_request: hints,
        });
        self.attempts.clear();
        let delay = (5_i64 << (self.round.max(1) - 1).min(6)).min(300);
        self.round = self.round.max(1).saturating_add(1);
        // Keep recent evidence, without retaining successive copies of proposals.
        self.history.drain(..self.history.len().saturating_sub(24));
        self.history
            .push(json!({"event":"recovery_retry","round":self.round,"delay":delay}));
        Some(delay)
    }

    pub(super) fn renew(&mut self, j: &mut Job, hints: Vec<String>) -> bool {
        if j.improvement.is_some()
            || j.stage != Stage::Develop
            || !matches!(j.state.as_str(), "running" | "paused")
        {
            return false;
        }
        let Some(delay) = self.rollover(hints) else {
            return false;
        };
        j.state = "running".into();
        j.retries = 0;
        j.profile.retries += 1;
        j.after = Utc::now().timestamp() + delay;
        j.log(
            "lead",
            &format!(
                "{} Продолжаю с сохранёнными предложениями. Раунд {} через {delay} с.",
                self.previous_round.as_ref().unwrap().reason,
                self.round
            ),
        );
        let event = j.history.last_mut().unwrap();
        event["kind"] = json!("retry");
        event["round"] = json!(self.round);
        true
    }

    // Only the lead's structured request may change the selection. Never
    // change the policy, a completed part or an active parallel assignment.
    pub(super) fn select_files(&mut self, j: &mut Job, w: &Workspace) -> Result<()> {
        let paths = std::mem::take(&mut self.selection);
        if !j.adaptation.completed.is_empty()
            || !j.adaptation.running.is_empty()
            || self.files != j.files
            || paths.iter().any(|p| !self.available_bytes.contains_key(p))
            || !available(j, w, &paths)?
        {
            self.attempts
                .last_mut()
                .unwrap()
                .refusals
                .push("scope:unavailable".into());
            j.log(
                "lead",
                "Запрошенные файлы недоступны. Сохраняю текущие границы.",
            );
            return Ok(());
        }
        for path in &paths {
            if let Some(part) = j.adaptation.parts.iter_mut().min_by_key(|part| part.len()) {
                part.push(path.clone());
            }
        }
        j.files.extend(paths.iter().cloned());
        self.files.clone_from(&j.files);
        j.log(
            "lead",
            &format!(
                "Добавил проверенные файлы проекта в план — {}.",
                paths.join(", ")
            ),
        );
        Ok(())
    }
}

fn available(j: &Job, w: &Workspace, paths: &[String]) -> Result<bool> {
    if j.files.len() + paths.len() > 24
        || paths.iter().any(|p| j.files.contains(p))
        || projects::check_paths(&w.policy.path_rules(), paths.iter().map(String::as_str)).is_err()
        || !valid_scope(paths, &w.files()?)
    {
        return Ok(false);
    }
    Ok(w.requested_files(paths).is_ok_and(|safe| safe == paths))
}

// A pre-round job may have stopped on a selection narrower than project
// policy. Only offer verified names for reconsideration, never grant access
// from free text. Explicit pauses from the new planner always stay paused.
fn legacy_hints(j: &Job, w: &Workspace, reason: &str) -> Result<Vec<String>> {
    if !j.adaptation.completed.is_empty() || !reason.contains("списк") || !reason.contains("файл")
    {
        return Ok(vec![]);
    }
    let names = reason
        .split(|c: char| !c.is_alphanumeric() && !matches!(c, '/' | '_' | '-' | '.'))
        .map(|s| s.trim_end_matches('.'))
        .filter(|s| s.contains('/') && !j.files.iter().any(|p| p == s))
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    Ok(if available(j, w, &names)? {
        names
    } else {
        vec![]
    })
}

fn restore(f: &Factory, db: &Connection, id: &str) -> Result<()> {
    let mut j = job(db, id)?;
    let Some(mut plan) = j.recovery.take() else {
        return Ok(());
    };
    let Some(reason) = plan.paused.as_deref() else {
        return Ok(());
    };
    if j.state != "paused"
        || j.stage != Stage::Develop
        || j.improvement.is_some()
        || plan.round != 0
        || plan.attempts.len() != MAX_ATTEMPTS
        || j.feedback.trim().is_empty()
        || j.history
            .last()
            .is_none_or(|e| e["role"] != "lead" || e["text"] != reason)
        || plan.criteria != j.requirements
        || !j.adaptation.running.is_empty()
    {
        return Ok(());
    }
    let Some(_claim) = claim_job(f, id)? else {
        return Ok(());
    };
    if job(db, id)?.rev != j.rev {
        return Ok(());
    }
    let t = team(db, &j.team)?;
    let p = projects::resolve(&t, &j)?;
    let w = Workspace::open(f, &p, &projects::workspace_id(&j))?;
    w.git(&["read-tree", &j.tree], "")?;
    projects::check_paths(&p.path_rules(), j.files.iter().map(String::as_str))?;
    projects::check_tree(&j, &w)?;
    let hints = if plan.attempts.last().unwrap().strategy == "pause" {
        legacy_hints(&j, &w, reason)?
    } else {
        vec![]
    };
    if plan.renew(&mut j, hints) {
        j.recovery = Some(plan);
        let tx = engine::transaction(db)?;
        emergency::allowed(&tx)?;
        queue::admit(&tx, &mut j)?;
        j.save(&tx)?;
        tx.commit()?;
    }
    Ok(())
}

pub(in crate::development) fn restore_exhausted(f: &Factory) -> Result<()> {
    let db = f.db()?;
    if emergency::read(&db)?.blocked {
        return Ok(());
    }
    let ids = db
        .prepare("SELECT id FROM dev_jobs WHERE state='paused'")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        if let Err(e) = restore(f, &db, &id) {
            eprintln!("Не удалось продолжить восстановление — {e}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> Result<RecoveryPlan> {
        Ok(serde_json::from_value(json!({
            "criteria":["Fix"],"files":["src/a.rs"],"temporary":[{
                "assignment":{"role":"developer","slot":1,"files":["src/a.rs"],"instructions":"fix","reason":"test"},
                "outcome":{"status":"proposed","summary":"change","edits":[{"path":"src/a.rs","old":"a","new":"b"}]}
            }]
        }))?)
    }

    fn exhausted(strategy: &str) -> Result<Vec<Attempt>> {
        let attempt: Attempt = serde_json::from_value(json!({
            "input":"same","before":"initial","after":"same","strategy":strategy,
            "refusals":["failure"],"repeated_refusal":true,"no_progress":true
        }))?;
        Ok(vec![attempt; MAX_ATTEMPTS])
    }

    #[test]
    fn restored_round_preserves_proposals_and_bounds_delay_and_evidence() -> Result<()> {
        let mut plan = plan()?;
        let original = json!(plan.temporary);
        for delay in [5, 10, 20, 40, 80, 160, 300, 300] {
            plan.attempts = exhausted("invalid")?;
            plan.pause_exhausted();
            plan.history.extend(vec![json!({"event":"evidence"}); 6]);
            assert_eq!(plan.rollover(vec![]), Some(delay));
            plan = serde_json::from_value(json!(plan))?;
            assert_eq!(json!(plan.temporary), original);
            assert!(plan.paused.is_none() && plan.attempts.is_empty());
            assert!(plan.previous_round.as_ref().unwrap().repeated_refusal);
            assert!(plan.history.len() <= 25);
            assert_eq!(plan.rollover(vec![]), None);
        }
        Ok(())
    }

    #[test]
    fn explicit_pause_and_incomplete_round_do_not_roll_over() -> Result<()> {
        let mut plan = plan()?;
        plan.attempts = exhausted("pause")?;
        plan.paused = Some("Owner decision".into());
        let original = json!(plan);
        assert!(plan.rollover(vec![]).is_none());
        assert_eq!(json!(plan), original);
        plan.attempts = exhausted("assign")?;
        plan.attempts.pop();
        assert!(plan.rollover(vec![]).is_none());
        Ok(())
    }

    #[test]
    fn feedback_keeps_the_failing_test_and_fits_the_lead_budget() {
        let report = feedback(&format!("failure {} failing_test", "🐞".repeat(4096)));
        assert!(report.starts_with("failure") && report.ends_with("failing_test"));
        assert!(valid_text(&report));
    }
}
