use super::*;

pub(super) fn default_limit() -> usize {
    3
}

impl Job {
    pub(super) fn configure_returns(&mut self, body: &V) -> Result<()> {
        if let Some(value) = body.get("adaptive_recovery") {
            self.adaptive_recovery = value.as_bool().context("Укажите режим восстановления")?;
        }
        if let Some(value) = body.get("return_limit") {
            let limit = value
                .as_u64()
                .filter(|n| (1..=100).contains(n))
                .context("Лимит возвратов должен быть целым числом от 1 до 100")?;
            self.return_limit = limit as usize;
        }
        Ok(())
    }

    // Only an owner's message opens another window. Replanning, new trees,
    // successful intermediate checks and replacement workers do not.
    pub(super) fn returns(&self) -> impl Iterator<Item = &V> {
        self.history
            .iter()
            .rev()
            .take_while(|e| e["role"] != "owner")
            .filter(|e| {
                matches!(
                    e["kind"].as_str(),
                    Some("rework" | "redirect" | "retry_reassignment")
                )
            })
    }

    pub(super) fn needs_owner(&self) -> bool {
        if self.history.last().is_some_and(|e| e["kind"] == "advisory_question") {
            return true;
        }
        self.improvement.is_none()
            && !matches!(self.stage, Stage::Publish | Stage::Merge)
            && self.returns().count() >= self.return_limit
    }

    pub(super) fn pause_for_owner(&mut self) -> bool {
        if self.state != "running" || !self.needs_owner() {
            return false;
        }
        let count = self.returns().count();
        let latest = self
            .returns()
            .next()
            .and_then(|e| e["text"].as_str())
            .unwrap_or_default();
        let reason: String = latest.chars().take(360).collect();
        let question = format!(
            "Нужно уточнение владельца. Возвратов без вашего ответа — {count} из {}. Какой результат считать правильным в спорном случае? Укажите ожидаемое поведение или пример для проверки. Последнее замечание — {reason}",
            self.return_limit
        );
        self.adaptation.running.clear();
        self.workers.clear();
        self.state = "paused".into();
        self.log("system", &question);
        let event = self.history.last_mut().unwrap();
        event["kind"] = json!("owner_clarification");
        event["returns"] = json!(count);
        event["limit"] = json!(self.return_limit);
        true
    }

    pub(super) fn show_returns(&self, view: &mut V) {
        if self.improvement.is_some() {
            view.as_object_mut().unwrap().remove("return_limit");
            view.as_object_mut().unwrap().remove("adaptive_recovery");
            return;
        }
        view["returns_used"] = json!(self.returns().count());
        if self.state == "paused" && self.needs_owner() {
            view["needs_clarification"] = json!(true);
        }
    }
}
