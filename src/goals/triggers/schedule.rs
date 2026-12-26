//! Calendar arithmetic is local. Identity and reporting periods use the planned UTC instant.
use super::*;
use chrono::{Datelike, NaiveDate, NaiveTime, TimeZone};
use chrono_tz::{GapInfo, Tz};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Schedule {
    timezone: String,
    time: String,
    weekday: Option<u32>,
    catch_up: String,
    period: String,
    start_at: Option<V>,
}

struct Calendar {
    spec: Schedule,
    tz: Tz,
    time: NaiveTime,
}

struct Slot {
    date: NaiveDate,
    at: DateTime<Utc>,
    gap: bool,
}
impl Calendar {
    fn parse(doc: &V) -> Result<Self> {
        let spec: Schedule =
            serde_json::from_value(doc["schedule"].clone()).context("Проверьте поля расписания")?;
        let tz = spec
            .timezone
            .parse::<Tz>()
            .map_err(|_| anyhow!("Неизвестный часовой пояс IANA"))?;
        ensure!(
            spec.weekday.is_none_or(|n| (1..=7).contains(&n))
                && matches!(spec.catch_up.as_str(), "latest" | "skip")
                && matches!(spec.period.as_str(), "previous_week" | "fixed")
                && re!("^[0-9]{2}:[0-9]{2}$").is_match(&spec.time),
            "Проверьте расписание"
        );
        let time = NaiveTime::parse_from_str(&spec.time, "%H:%M").context("Нужно время ЧЧ:ММ")?;
        Ok(Self { spec, tz, time })
    }
    fn slot(&self, date: NaiveDate) -> Result<Slot> {
        let local = date.and_time(self.time);
        // Fall back once at the earlier instant. Spring gaps have no runnable slot.
        let first = self.tz.from_local_datetime(&local).earliest();
        let at = first
            .or_else(|| GapInfo::new(&local, &self.tz)?.end)
            .context("Не удалось определить время перехода")?
            .to_utc();
        Ok(Slot {
            date,
            at,
            gap: first.is_none(),
        })
    }
    fn next(&self, date: NaiveDate) -> Result<Slot> {
        self.slot(date + chrono::Duration::days(if self.spec.weekday.is_some() { 7 } else { 1 }))
    }
}

fn cursor(doc: &mut V, slot: &Slot) {
    doc["next_date"] = json!(slot.date);
    doc["next_at"] = json!(slot.at);
}

pub(super) fn init(doc: &mut V, at: DateTime<Utc>) -> Result<()> {
    let c = Calendar::parse(doc)?;
    let start = c
        .spec
        .start_at
        .as_ref()
        .map(pipeline::instant)
        .transpose()?
        .unwrap_or(at);
    ensure!(
        start >= at - chrono::Duration::days(366) && start <= at + chrono::Duration::days(3660),
        "Начало должно быть в пределах года назад или десяти лет вперёд"
    );
    let mut date = start.with_timezone(&c.tz).date_naive();
    while c
        .spec
        .weekday
        .is_some_and(|n| date.weekday().number_from_monday() != n)
    {
        date += chrono::Duration::days(1);
    }
    let mut slot = c.slot(date)?;
    if slot.at < start {
        slot = c.next(date)?;
    }
    cursor(doc, &slot);
    Ok(())
}

pub(super) fn advance(f: &Factory, db: &Connection, doc: &mut V, at: DateTime<Utc>) -> Result<()> {
    let c = Calendar::parse(doc)?;
    let mut slot = c.slot(serde_json::from_value(doc["next_date"].clone())?)?;
    let mut due = vec![];
    while slot.at <= at {
        let next = c.next(slot.date)?;
        due.push(slot);
        slot = next;
    }
    cursor(doc, &slot);
    let latest = due.iter().rposition(|s| !s.gap);
    for (i, s) in due.into_iter().enumerate() {
        let mut goal = doc["goal"].clone();
        if c.spec.period == "previous_week" {
            goal["period"] = json!(
                (s.at - chrono::Duration::weeks(1))
                    .format("%G-W%V")
                    .to_string()
            );
        }
        let reason = if s.gap {
            Some("dst_gap")
        } else if Some(i) != latest {
            Some("superseded")
        } else if c.spec.catch_up == "skip" && at - s.at >= chrono::Duration::minutes(1) {
            Some("missed")
        } else {
            None
        };
        let key = if s.gap {
            format!("gap:{}", s.date)
        } else {
            format!("slot:{}", s.at.timestamp())
        };
        let event = json!({"event":key,"planned":s.at,"local_date":s.date,"kind":"schedule","period_mode":c.spec.period});
        dispatch(f, db, doc, goal, event, reason)?;
    }
    db.execute(
        "UPDATE goal_triggers SET next_at=?, doc=? WHERE id=?",
        params![
            slot.at.timestamp(),
            serde_json::to_vec(doc)?,
            text(&doc["id"])?
        ],
    )?;
    Ok(())
}

pub(super) fn poll(f: &Factory, db: &Connection, at: DateTime<Utc>) -> Result<()> {
    if !db
        .prepare("SELECT 1 FROM goal_triggers WHERE next_at<=?")?
        .exists([at.timestamp()])?
    {
        return Ok(());
    }
    let tx = engine::transaction(db)?;
    let ids = tx
        .prepare("SELECT id FROM goal_triggers WHERE next_at<=? ORDER BY next_at,id")?
        .query_map([at.timestamp()], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        let mut doc = load(&tx, &id)?;
        advance(f, &tx, &mut doc, at)?;
    }
    tx.commit()?;
    Ok(())
}
