//! Project limits survive re-planning, restarts and eviction of replay frames.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<Price>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Price {
    total_micros: u64,
    reserve_micros: u64,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Guard {
    deadline: Option<i64>,
    model: Option<Price>,
}

struct Balance {
    available: u64,
    reserved: u64,
    unknown: bool,
}

impl Limits {
    pub(super) fn validate(self) -> Result<()> {
        ensure!(
            self.seconds.is_some() || self.model.is_some(),
            "Задайте срок или бюджет модели"
        );
        ensure!(
            self.seconds != Some(0),
            "Срок задачи должен быть положительным"
        );
        if let Some(price) = self.model {
            ensure!(
                (1..=price.total_micros).contains(&price.reserve_micros)
                    && price.total_micros <= 9_007_199_254_740_991,
                "Проверьте бюджет и резерв на одно обращение"
            );
        }
        Ok(())
    }
}

impl Price {
    fn balance(self, db: &Connection, job: &str) -> Result<Balance> {
        let reserved: u64 = db.query_row(
            "SELECT COALESCE(SUM(micros),0) FROM dev_reservations WHERE job=?",
            [job],
            |row| row.get(0),
        )?;
        let mut available = self.total_micros.saturating_sub(reserved);
        let mut unknown = false;
        let mut stmt = db.prepare("SELECT doc FROM dev_usage WHERE job=?")?;
        for bytes in stmt.query_map([job], |r| r.get::<_, Vec<u8>>(0))? {
            let op: V = serde_json::from_slice(&bytes?)?;
            if op["name"] == "model" {
                if let Some(cost) = op["cost_micros"].as_u64() {
                    available = available.saturating_sub(cost);
                } else {
                    unknown = true;
                }
            }
        }
        Ok(Balance {
            available,
            reserved,
            unknown,
        })
    }
}

impl Guard {
    // A one-request monetary reservation cannot cover an autonomous session.
    pub(super) fn allows_session(self) -> bool {
        self.model.is_none()
    }

    pub(super) fn for_job(j: &Job) -> Result<Self> {
        let Some(limits) = j.resources.as_ref().and_then(|p| p.budget) else {
            return Ok(Self::default());
        };
        let deadline = if let Some(seconds) = limits.seconds.filter(|_| j.state != "queued") {
            let start = DateTime::parse_from_rfc3339(
                j.profile
                    .started
                    .as_deref()
                    .context("Нет времени начала задачи")?,
            )?;
            Some(start.timestamp_millis() + j.wait_ms + i64::from(seconds) * 1000)
        } else {
            None
        };
        Ok(Self {
            deadline,
            model: limits.model,
        })
    }

    pub(super) fn expired(self) -> bool {
        self.deadline
            .is_some_and(|end| Utc::now().timestamp_millis() >= end)
    }

    pub(super) fn show(self, db: &Connection, id: &str, v: &mut V) -> Result<()> {
        if let Some(end) = self.deadline {
            v["deadline_ms"] = json!(end);
            v["remaining_seconds"] =
                json!(((end - Utc::now().timestamp_millis()).max(0) + 999) / 1000);
        }
        if let Some(price) = self.model {
            let _snapshot = db.is_autocommit().then(|| db.unchecked_transaction()).transpose()?;
            let balance = price.balance(db, id)?;
            v["reserved_micros"] = json!(balance.reserved);
            v["remaining_micros"] = if balance.unknown {
                V::Null
            } else {
                json!(balance.available)
            };
        }
        Ok(())
    }

    // Only the claimant can reach this point. Reservations still open at
    // stage entry belong to interrupted requests with no confirmed price.
    pub(super) fn pause(self, db: &Connection, j: &mut Job) -> Result<bool> {
        let reason = if self.expired() {
            "Истёк общий срок задачи."
        } else if let Some(price) = self.model {
            let balance = price.balance(db, &j.id)?;
            if balance.unknown || balance.reserved > 0 || j.profile.incomplete {
                "Расход неизвестен. Проверьте незавершённые вызовы и отчёт поставщика модели."
            } else if matches!(
                j.stage,
                Stage::Assess | Stage::Plan | Stage::Develop | Stage::Test | Stage::Critic
            ) && balance.available < price.reserve_micros
            {
                "Остатка бюджета не хватает на следующее обращение к модели."
            } else {
                return Ok(false);
            }
        } else {
            return Ok(false);
        };
        j.state = "paused".into();
        j.workers.clear();
        j.adaptation.running.clear();
        j.log(
            "system",
            &format!("{reason} Проверьте результат перед запуском новой задачи."),
        );
        Ok(true)
    }

    // Reserve BEFORE dispatch, without keeping any DB lock during model I/O.
    pub(super) fn reserve(self, f: &Factory, job: &str) -> Result<Option<String>> {
        ensure!(!self.expired(), "Истёк общий срок задачи");
        let Some(price) = self.model else {
            return Ok(None);
        };
        let db = f.db()?;
        let tx = engine::transaction(&db)?;
        let balance = price.balance(&tx, job)?;
        ensure!(
            !balance.unknown && balance.available >= price.reserve_micros,
            "Нельзя зарезервировать бюджет на следующее обращение к модели"
        );
        let id = uuid::Uuid::new_v4().simple().to_string();
        ensure!(!self.expired(), "Истёк общий срок задачи");
        tx.execute(
            "INSERT INTO dev_reservations(id,job,micros) VALUES(?,?,?)",
            params![id, job, price.reserve_micros],
        )?;
        tx.commit()?;
        Ok(Some(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> Guard {
        Guard {
            deadline: None,
            model: Some(Price {
                total_micros: 10,
                reserve_micros: 6,
            }),
        }
    }

    #[test]
    fn limits_require_a_positive_duration_or_a_safe_reservation() -> Result<()> {
        for value in [
            json!({}),
            json!({"seconds":0}),
            json!({"model":{"total_micros":20,"reserve_micros":0}}),
            json!({"model":{"total_micros":20,"reserve_micros":21}}),
            json!({"model":{"total_micros":9_007_199_254_740_992_u64,"reserve_micros":1}}),
        ] {
            assert!(serde_json::from_value::<Limits>(value)?.validate().is_err());
        }
        serde_json::from_value::<Limits>(json!({"model":{"total_micros":1,"reserve_micros":1}}))?
            .validate()
    }

    #[test]
    fn concurrent_calls_share_one_reservation_even_across_restart() -> Result<()> {
        let home = tempfile::tempdir()?;
        let f = Factory::open(home.path().into())?;
        let guard = guard();
        let meter = analytics::Meter::new(&f, "job", Stage::Develop, None, 0).with_budget(guard);
        let (first, _) = meter.measure("developer#1", "model", || {
            let other = Factory::open(home.path().into())?;
            assert!(guard.reserve(&other, "job").is_err());
            let mut view = json!({});
            guard.show(&other.db()?, "job", &mut view)?;
            assert_eq!(view["remaining_micros"], 4);
            assert_eq!(view["reserved_micros"], 6);
            overview::reported(Some(20), Some(3));
            Ok(())
        });
        first?;
        let (second, _) = meter.measure("developer#2", "model", || {
            overview::reported(Some(40), Some(5));
            Ok(())
        });
        second?;
        let (blocked, _) = meter.measure::<()>("developer#3", "model", || panic!("over budget"));
        assert!(blocked.is_err());
        let resumed = Factory::open(home.path().into())?;
        let mut view = json!({});
        guard.show(&resumed.db()?, "job", &mut view)?;
        assert_eq!(view["remaining_micros"], 2);
        assert_eq!(view["reserved_micros"], 0);
        assert!(guard.reserve(&resumed, "another")?.is_some());
        Ok(())
    }

    #[test]
    fn missing_price_and_expired_deadline_stop_before_next_request() -> Result<()> {
        let home = tempfile::tempdir()?;
        let f = Factory::open(home.path().into())?;
        let guard = guard();
        let meter = analytics::Meter::new(&f, "job", Stage::Plan, None, 0).with_budget(guard);
        meter.measure("lead", "model", || Ok(())).0?;
        assert!(guard.reserve(&f, "job").is_err());
        let mut view = json!({});
        guard.show(&f.db()?, "job", &mut view)?;
        assert_eq!(view.get("remaining_micros"), Some(&V::Null));
        let expired = Guard {
            deadline: Some(1),
            model: None,
        };
        let blocked = meter
            .with_budget(expired)
            .measure::<()>("lead", "model", || panic!("expired"));
        assert!(blocked.0.is_err());
        Ok(())
    }
}
