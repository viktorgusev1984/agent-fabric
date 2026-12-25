use super::*;
use patterns::*;
use releases::{check_units, clean, example};
use unicode_normalization::UnicodeNormalization;
fn add(o: &mut V, k: &str, v: V) -> Result<()> {
    ensure!(
        o.get(k).is_none_or(|x| x == &v),
        "Противоречивые правила в одном сообщении"
    );
    o[k] = v;
    Ok(())
}
fn rules(raw: &str) -> Result<Option<V>> {
    if raw.chars().count() > 16384
        || raw
            .lines()
            .any(|l| l.trim_start().starts_with(['>', '@', '/']))
    {
        return Ok(None);
    }
    let s = raw
        .nfkc()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if re!(ONCE).is_match(&s) || s.contains(['?', '<']) || s.contains("\x60\x60\x60") {
        return Ok(None);
    }
    let mut found = json!({});
    for c in re!(HEADER).captures_iter(&s) {
        if re!(r"(?i)\b(?:не|не меняй|не называй|не переименовывай|do not|don[’']t) $")
            .is_match(&s[..c.get(0).unwrap().start()])
        {
            continue;
        }
        let h = clean(&c[1])?;
        check_units(&h)?;
        ensure!(
            re!(r"^[\w ,.()/–—-]+$").is_match(&h)
                && re!(r"(?i)\b(?:ч|часы|часов|часа|длительность|время|hours?|hrs?|h|duration)\b")
                    .is_match(&h),
            "Уточните заголовок длительности"
        );
        add(&mut found, "header", h.into())?;
    }
    let remaining = re!(HEADER).replace_all(&s, " ");
    for c in re!(BOTS).captures_iter(&remaining) {
        let verb = c
            .name("verb")
            .or_else(|| c.name("post"))
            .map(|m| m.as_str().to_lowercase());
        let exclude = matches!(
            verb.as_deref(),
            Some(
                "исключи"
                    | "исключить"
                    | "исключай"
                    | "убери"
                    | "пропускай"
                    | "exclude"
                    | "ignore"
                    | "skip"
            )
        ) || c.name("without").is_some();
        add(
            &mut found,
            "exclude_bots",
            json!(exclude ^ (c.name("neg").is_some() || c.name("postneg").is_some())),
        )?;
    }
    Ok(Some(found))
}
pub fn learn(
    f: &Factory,
    raw: &str,
    spec: Option<&str>,
    sample: Option<&V>,
    approval: Option<&str>,
) -> Result<V> {
    let db = f.db()?;
    let base = engine::active(&db)?;
    let m = engine::release(&db, base)?;
    releases::verify(&m)?;
    let before = fields(&m, &["exclude_bots", "header"]);
    let mut owner = before.clone();
    let (fmt, first, turns) = session::read(raw, spec)?;
    let last = first + turns.len() - 1;
    let mut evidence = json!({});
    let mut skipped = vec![];
    let mut observations = vec![];
    let mut scope = false;
    for (i, t) in turns.into_iter().enumerate() {
        let n = i + first;
        scope |= re!(REPORT).is_match(&t.owner) && re!(DOMAIN).is_match(&t.owner);
        if !scope {
            skipped.push(n);
            continue;
        }
        let Some(values) = rules(&t.owner)? else {
            skipped.push(n);
            continue;
        };
        for (k, v) in values.as_object().unwrap() {
            owner[k] = v.clone();
            evidence[k] = n.into();
            observations.clear()
        }
        observations.extend(t.observations);
    }
    ensure!(scope, "Не найден отчёт по GitLab MR");
    ensure!(
        evidence != json!({}),
        "Нет постоянных правил для ботов или заголовка длительности"
    );
    let bots = owner["exclude_bots"] == true;
    let mut verified = 0;
    let mut cache = HashMap::new();
    for (key, m) in observations {
        if key.is_none() && sample.is_none() {
            continue;
        }
        pipeline::summary(&m)?;
        if !cache.contains_key(&key) {
            let p = match &key {
                Some(n) => example(n)?,
                None => sample.unwrap().clone(),
            };
            cache.insert(key.clone(), pipeline::evaluate(&p, bots)?.1);
        }
        ensure!(
            pipeline::equal(&cache[&key], &m),
            "Результат MCP расходится с пересчётом"
        );
        verified += 1;
    }
    let source = json!({"format":fmt,"first":first,"last":last,"evidence":evidence,"skipped":skipped,"verified_reports":verified,"sample":if sample.is_some(){"provided"}else{"fixture"}});
    let default = example("gitlab")?;
    let p = sample.unwrap_or(&default);
    let baseline = pipeline::evaluate(p, before["exclude_bots"] == true)?.1;
    let mut task = example("task")?;
    task["owner"] = owner.clone();
    task["expected"] = pipeline::evaluate(p, bots)?.1;
    let mut manifest = releases::compile(&task, p)?;
    manifest["learning"] = source.clone();
    manifest["learning"]["adapter"] = "cli/v1".into();
    let token = hash(&json!([base, digest(raw), manifest]));
    let mut result = json!({"base":base,"before":before,"baseline":baseline,"task":task,"source":source,"changed":owner!=before,"checks":manifest["checks"],"approval":token});
    if let Some(a) = approval {
        if a != token || engine::active(&db)? != base {
            return Err(conflict(
                "Изменились сессия, выборка или выпуск. Повторите предпросмотр",
            ));
        }
        result["version"] = if owner != before {
            f.revise(base, &manifest, "Обучение из сессии CLI")?
        } else {
            base
        }
        .into();
    }
    Ok(result)
}
