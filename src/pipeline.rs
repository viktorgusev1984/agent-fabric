use super::*;
use chrono::{Datelike, NaiveDate, Weekday};
use serde::{Deserialize, Serialize};

pub fn week(s: &str) -> Result<NaiveDate> {
    ensure!(
        re!(r"^[0-9]{4}-W[0-9]{2}$").is_match(s) && !s.starts_with("0000"),
        "Нужна ISO-неделя ГГГГ-WНН"
    );
    NaiveDate::from_isoywd_opt(s[..4].parse()?, s[6..].parse()?, Weekday::Mon)
        .context("Такой ISO-недели нет")
}
pub fn instant(v: &V) -> Result<DateTime<Utc>> {
    let s = text(v)?;
    ensure!(re!(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-5][0-9](\.[0-9]{1,6})?(Z|[+-]([01][0-9]|2[0-3]):[0-5][0-9])$").is_match(s),"Нужна дата ISO 8601 с часовым поясом");
    let dt = DateTime::parse_from_rfc3339(s)?.to_utc();
    ensure!((1..=9999).contains(&dt.year()), "Недопустимый год");
    Ok(dt)
}
pub fn id(v: &V) -> Result<u64> {
    v.as_u64()
        .filter(|n| (1..1_000_000_000_000_000).contains(n))
        .context("Неверный ID GitLab")
}
fn gitlab(p: &V) -> Result<Vec<V>> {
    let bots = list(&p["bot_ids"])?
        .iter()
        .map(id)
        .collect::<Result<HashSet<_>>>()?;
    let pages = list(&p["pages"])?;
    ensure!(
        (1..=100).contains(&pages.len()),
        "Нужно от 1 до 100 страниц"
    );
    let mut rows = vec![];
    for (i, page) in pages.iter().enumerate() {
        let next = if i + 1 < pages.len() {
            json!(i + 2)
        } else {
            V::Null
        };
        ensure!(
            page["cursor"] == i + 1 && page.get("next") == Some(&next),
            "Разрыв цепочки страниц GitLab"
        );
        for e in list(&page["items"])? {
            ensure!(
                e.get("first_commit_at").is_some() && e.get("merged_at").is_some(),
                "Неполные данные MR"
            );
            rows.push(json!({"project":e["project_id"],"mr":e["iid"],"draft":e["draft"],"bot":bots.contains(&id(&e["author"]["id"])?),"first":e["first_commit_at"],"merged":e["merged_at"]}));
        }
    }
    Ok(rows)
}
fn reference(v: &V) -> Result<(&str, &str)> {
    let key = text(&v["key"])?;
    let ver = text(&v["version"])?;
    ensure!(
        !key.trim().is_empty() && !ver.trim().is_empty(),
        "Нет ключа или версии S3"
    );
    Ok((key, ver))
}
fn s3(p: &V) -> Result<Vec<V>> {
    let m = &p["manifest"];
    let parts = list(&m["parts"])?;
    ensure!(
        m["contract"] == "mr_rows/v1"
            && !text(&m["version"])?.trim().is_empty()
            && !parts.is_empty(),
        "Неверный манифест S3"
    );
    let mut index = HashMap::new();
    let mut seen = HashSet::new();
    let mut rows = vec![];
    for obj in list(&p["objects"])? {
        ensure!(
            index.insert(reference(obj)?, &obj["jsonl"]).is_none(),
            "Повтор объекта S3"
        )
    }
    for (i, part) in parts.iter().enumerate() {
        let key = reference(part)?;
        ensure!(seen.insert(key.0), "Повтор ключа в манифесте");
        let body = text(
            index
                .get(&key)
                .with_context(|| format!("Часть S3 №{} — нет закреплённой версии", i + 1))?,
        )?;
        ensure!(
            part["size"] == body.len()
                && part["sha256"] == digest(body)
                && part["rows"] == body.lines().count(),
            "Часть S3 №{} повреждена",
            i + 1
        );
        for line in body.lines() {
            rows.push(parse(line)?)
        }
    }
    Ok(rows)
}
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub project: u64,
    pub mr: u64,
    pub first: Option<DateTime<Utc>>,
    pub merged: DateTime<Utc>,
    pub hours: Option<f64>,
}
impl Row {
    pub fn duration(&self) -> Option<f64> {
        self.first
            .map(|t| (self.merged - t).num_microseconds().unwrap() as f64 / 3_600_000_000.)
    }
}
pub fn evaluate(p: &V, bots: bool) -> Result<(Vec<Row>, V)> {
    let w = week(text(&p["period"])?)?.iso_week();
    let data = match p["source"].as_str() {
        Some("gitlab") => gitlab(p)?,
        Some("s3") => s3(p)?,
        _ => bail!("Неизвестный источник MR"),
    };
    let mut unique = BTreeMap::new();
    for r in data {
        ensure!(
            exact(&r, &["project", "mr", "draft", "bot", "first", "merged"]),
            "Нарушена схема mr_rows/v1"
        );
        let key = (id(&r["project"])?, id(&r["mr"])?);
        let draft = r["draft"].as_bool().context("Нужен draft")?;
        let bot = r["bot"].as_bool().context("Нужен bot")?;
        let first = (!r["first"].is_null())
            .then(|| instant(&r["first"]))
            .transpose()?;
        if r["merged"].is_null() {
            continue;
        }
        let merged = instant(&r["merged"])?;
        ensure!(
            first.is_none_or(|t| t <= merged),
            "Первый коммит позже слияния"
        );
        if merged.iso_week() != w {
            continue;
        }
        let item = (draft, bot, first, merged);
        ensure!(
            unique.insert(key, item).is_none_or(|old| old == item),
            "Противоречивые данные одного MR"
        );
    }
    let mut rows = vec![];
    for ((project, mr), (draft, bot, first, merged)) in unique {
        if draft || (bot && bots) {
            continue;
        }
        let mut row = Row {
            project,
            mr,
            first,
            merged,
            hours: None,
        };
        row.hours = row.duration();
        rows.push(row);
    }
    let totals = metrics(&rows);
    Ok((rows, totals))
}
pub fn metrics(rows: &[Row]) -> V {
    let mut count = 0;
    let mut total = 0.;
    let mut compensation = 0.;
    for h in rows.iter().filter_map(|r| r.hours) {
        count += 1;
        let y = h - compensation;
        let next = total + y;
        compensation = (next - total) - y;
        total = next;
    }
    json!({"merged_count":rows.len(),"missing_duration_count":rows.len()-count,"avg_hours":(count>0).then(||total/count as f64)})
}
pub fn equal(a: &V, b: &V) -> bool {
    exact(b, &["merged_count", "missing_duration_count", "avg_hours"])
        && a["merged_count"] == b["merged_count"]
        && a["missing_duration_count"] == b["missing_duration_count"]
        && (a["avg_hours"] == b["avg_hours"]
            || a["avg_hours"].is_number() && a["avg_hours"].as_f64() == b["avg_hours"].as_f64())
}
pub fn summary(m: &V) -> Result<String> {
    let err = "Нарушен контракт агрегатов";
    ensure!(
        exact(m, &["merged_count", "missing_duration_count", "avg_hours"]),
        err
    );
    let n = m["merged_count"].as_u64().context(err)?;
    let missing = m["missing_duration_count"].as_u64().context(err)?;
    ensure!(missing <= n && n < 1_000_000_000_000_000, err);
    if n == missing {
        ensure!(m["avg_hours"].is_null(), err);
        return Ok(if n == 0 {
            "За выбранную неделю нет подходящих MR."
        } else {
            "Время первого коммита неизвестно для всех MR. Среднее не рассчитано."
        }
        .into());
    }
    let avg = m["avg_hours"]
        .as_f64()
        .filter(|x| (0.0..1e15).contains(x))
        .context(err)?;
    let s = format!("{avg:.2}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .replace('.', ",");
    Ok(format!(
        "В среднем до слияния прошло {s} ч. В расчёт вошло {} из {n} MR.",
        n - missing
    ))
}
