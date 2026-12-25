use super::*;
const MAX: usize = 128 * 1024;
const SLOT: &str = r"\{\{([a-z][a-z0-9_]{0,47})\}\}";

pub fn bounded(data: &V, max: usize) -> Result<()> {
    fn depth(v: &V, n: usize) -> bool {
        n <= 16
            && match v {
                V::Array(a) => a.iter().all(|v| depth(v, n + 1)),
                V::Object(o) => o.values().all(|v| depth(v, n + 1)),
                _ => true,
            }
    }
    ensure!(
        depth(data, 0) && data.to_string().len() <= max,
        "Превышен размер или глубина данных агента"
    );
    Ok(())
}
pub fn check_inputs(plan: &V, data: &V) -> Result<()> {
    bounded(data, MAX)?;
    let inputs = list(&plan["inputs"])?;
    ensure!(
        data.as_object().is_some_and(|o| o.len() == inputs.len()),
        "Укажите в точности все входы агента"
    );
    for i in inputs {
        let v = &data[text(&i["name"])?];
        let kind = match v {
            V::Array(_) => "array",
            V::Object(_) => "object",
            V::Bool(_) => "boolean",
            V::String(_) => "text",
            V::Number(_) => "number",
            _ => bail!("Отсутствует обязательный вход"),
        };
        ensure!(i["type"] == kind, "Неверный тип входа агента");
    }
    Ok(())
}
fn key(v: &V) -> Result<&str> {
    let name = text(v)?;
    ensure!(
        re!(r"^[a-z][a-z0-9_]{0,47}$").is_match(name),
        "Неверное имя поля"
    );
    Ok(name)
}
fn label(v: &V, max: usize) -> Result<&str> {
    let s = text(v)?;
    ensure!(
        !s.trim().is_empty() && s.chars().count() <= max,
        "Неверная длина строки плана"
    );
    Ok(s)
}
pub fn validate(p: &V, turns: &V) -> Result<bool> {
    bounded(p, 48 * 1024)?;
    ensure!(
        p.get("unsupported").is_none(),
        "Для задачи нужны недоступные действия"
    );
    ensure!(
        exact(
            p,
            &["name", "purpose", "inputs", "steps", "output", "example"]
        ),
        "Неверная схема агента"
    );
    label(&p["name"], 240)?;
    label(&p["purpose"], 800)?;
    let inputs = list(&p["inputs"])?;
    let steps = list(&p["steps"])?;
    ensure!(
        (1..=12).contains(&inputs.len()) && (1..=16).contains(&steps.len()),
        "Неверное число входов или шагов"
    );
    let mut kinds = HashMap::new();
    for i in inputs {
        ensure!(
            exact(i, &["name", "type", "description"]),
            "Неверная схема входа"
        );
        label(&i["description"], 240)?;
        ensure!(
            kinds.insert(key(&i["name"])?, text(&i["type"])?).is_none(),
            "Повтор входа"
        );
    }
    let mut used = HashSet::new();
    let mut calls = 0;
    for step in steps {
        let id = key(&step["id"])?;
        let op = text(&step["op"])?;
        let sources = list(&step["sources"])?;
        let refs = sources.iter().map(key).collect::<Result<HashSet<_>>>()?;
        ensure!(
            !kinds.contains_key(id)
                && (1..=16).contains(&refs.len())
                && refs.len() == sources.len()
                && refs.iter().all(|k| kinds.contains_key(k)),
            "Повтор, цикл или неизвестная ссылка"
        );
        let evidence = list(&step["evidence"])?;
        let available = list(turns)?;
        ensure!(
            (1..=32).contains(&evidence.len())
                && evidence.iter().all(|i| i.is_u64() && available.contains(i)),
            "Реплика вне выборки"
        );
        used.extend(refs.iter().copied());
        if !matches!(op, "bundle" | "llm" | "render") {
            let expected = if op == "pick" { "object" } else { "array" };
            let kind = kinds[text(&sources[0])?];
            ensure!(
                refs.len() == 1 && (kind == expected || kind == "unknown"),
                "Шагу нужен один вход {expected}"
            );
        }
        let mut keys = vec!["id", "op", "sources", "evidence"];
        if matches!(op, "pick" | "pluck" | "filter" | "sort" | "group_count") {
            keys.push("field");
            label(&step["field"], 240)?;
        }
        let result = match op {
            "pick" => "unknown",
            "sum" | "count" => "number",
            "bundle" | "group_count" => "object",
            "sort" | "pluck" | "unique" => "array",
            "filter" => {
                keys.extend(["compare", "value"]);
                ensure!(
                    matches!(
                        text(&step["compare"])?,
                        "eq" | "ne" | "gt" | "ge" | "lt" | "le"
                    ) && !step["value"].is_object()
                        && !step["value"].is_array(),
                    "Неверный фильтр"
                );
                "array"
            }
            "llm" => {
                calls += 1;
                keys.extend(["instruction", "returns"]);
                label(&step["instruction"], 4000)?;
                let k = text(&step["returns"])?;
                ensure!(matches!(k, "text" | "object"), "Неверный тип ответа");
                k
            }
            "render" => {
                keys.push("template");
                let s = label(&step["template"], 4000)?;
                let rest = re!(SLOT).replace_all(s, "");
                let slots = re!(SLOT)
                    .captures_iter(s)
                    .map(|c| c.get(1).unwrap().as_str())
                    .collect::<HashSet<_>>();
                ensure!(
                    slots == refs && !rest.contains("{{") && !rest.contains("}}"),
                    "Шаблон должен ссылаться ровно на свои входы"
                );
                "text"
            }
            _ => bail!("Недоступная операция"),
        };
        ensure!(exact(step, &keys), "Неверная схема шага");
        kinds.insert(id, result);
    }
    ensure!(calls <= 4, "Допустимо не более четырёх шагов LLM");
    ensure!(
        p["output"] == steps.last().unwrap()["id"] && used.len() + 1 == kinds.len(),
        "Все входы и шаги должны вести к последнему шагу output"
    );
    check_inputs(p, &p["example"])?;
    Ok(calls > 0)
}
fn render(s: &str, args: &V) -> Result<V> {
    let values: HashMap<_, _> = args
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| {
            (
                k.as_str(),
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string()),
            )
        })
        .collect();
    ensure!(
        re!(SLOT)
            .captures_iter(s)
            .map(|c| values[&c[1]].len())
            .sum::<usize>()
            <= MAX,
        "Результат шаблона слишком велик"
    );
    Ok(json!(re!(SLOT).replace_all(s, |c: &regex::Captures| {
        values[&c[1]].as_str()
    })))
}
fn number(v: &V) -> Result<f64> {
    v.as_f64().context("Требуется число")
}
fn compare(a: &V, op: &str, b: &V) -> Result<bool> {
    if matches!(op, "eq" | "ne") {
        let equal = a == b || (a.is_f64() || b.is_f64()) && a.as_f64() == b.as_f64();
        return Ok(equal == (op == "eq"));
    }
    let (x, y) = (number(a)?, number(b)?);
    Ok(match op {
        "ge" => x >= y,
        "gt" => x > y,
        "lt" => x < y,
        "le" => x <= y,
        _ => bail!("Неверное сравнение"),
    })
}
fn perform(s: &V, args: V, model: &V) -> Result<V> {
    let op = text(&s["op"])?;
    match op {
        "bundle" => return Ok(args),
        "llm" => {
            return provider::infer(
                model,
                text(&s["instruction"])?,
                &args,
                s["returns"] == "object",
            );
        }
        "render" => return render(text(&s["template"])?, &args),
        _ => (),
    }
    let v = &args[text(&s["sources"][0])?];
    let field = s["field"].as_str().unwrap_or("").trim();
    fn get<'a>(v: &'a V, k: &str) -> Result<&'a V> {
        v.get(k).context("В данных отсутствует обязательное поле")
    }
    if op == "pick" {
        return Ok(get(v, field)?.clone());
    }
    let a = list(v)?;
    match op {
        "count" => Ok(json!(a.len())),
        "sum" => {
            if a.iter().all(|v| v.is_i64()) {
                let n = a.iter().map(|v| v.as_i64().unwrap() as i128).sum::<i128>();
                return Ok(serde_json::to_value(n)?);
            }
            let n = a.iter().map(number).sum::<Result<f64>>()?;
            ensure!(n.is_finite(), "Переполнение");
            Ok(json!(n))
        }
        "unique" => {
            let mut seen = HashSet::new();
            Ok(V::Array(
                a.iter()
                    .filter(|x| seen.insert(x.to_string()))
                    .cloned()
                    .collect(),
            ))
        }
        "filter" => {
            let mut out = vec![];
            for row in a {
                if compare(get(row, field)?, text(&s["compare"])?, &s["value"])? {
                    out.push(row.clone())
                }
            }
            Ok(V::Array(out))
        }
        "pluck" => Ok(V::Array(
            a.iter()
                .map(|r| get(r, field).cloned())
                .collect::<Result<_>>()?,
        )),
        "group_count" => {
            let mut groups = BTreeMap::new();
            for row in a {
                *groups.entry(text(get(row, field)?)?).or_insert(0) += 1;
            }
            Ok(json!(groups))
        }
        "sort" => {
            let mut rows = a.clone();
            if a.iter().all(|r| r[field].is_string()) {
                rows.sort_by(|x, y| x[field].as_str().cmp(&y[field].as_str()))
            } else {
                ensure!(
                    a.iter().all(|r| r[field].is_number()),
                    "Несовместимые типы полей"
                );
                rows.sort_by(|x, y| x[field].as_f64().partial_cmp(&y[field].as_f64()).unwrap())
            }
            Ok(V::Array(rows))
        }
        _ => bail!("Недоступная операция"),
    }
}
pub fn execute(plan: &V, data: &V, model: &V) -> Result<V> {
    check_inputs(plan, data)?;
    let mut values = data.clone();
    let mut trace = vec![];
    for s in list(&plan["steps"])? {
        let id = text(&s["id"])?;
        let names = list(&s["sources"])?
            .iter()
            .map(text)
            .collect::<Result<Vec<_>>>()?;
        let args = fields(&values, &names);
        bounded(&args, MAX)?;
        let value = perform(s, args, model).map_err(|e| anyhow!("Шаг {id}: {e}"))?;
        bounded(&value, MAX)?;
        values[id] = value;
        trace.push(fields(s, &["op", "id"]));
    }
    Ok(json!({"result":values[text(&plan["output"])?],"trace":trace}))
}
