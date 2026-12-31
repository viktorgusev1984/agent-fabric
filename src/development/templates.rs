//! One server-owned catalog for Studio and MCP. A template never selects a
//! repository, profile or delivery policy. Re-read access on every creation.
use super::*;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Template {
    pub id: String,
    title: String,
    description: String,
    example: String,
    result: String,
    roles: BTreeMap<String, String>,
    #[serde(default)]
    setups: specialists::Setups,
}

fn register(items: &mut Vec<Template>, raw: &str) -> Result<()> {
    let mut batch: Vec<Template> = serde_json::from_str(raw)?;
    ensure!(items.len() + batch.len() <= 32, "Слишком много шаблонов");
    let mut ids: HashSet<_> = items.iter().map(|t| t.id.clone()).collect();
    for t in &mut batch {
        ensure!(
            re!("^[a-z][a-z0-9_-]{0,63}$").is_match(&t.id) && ids.insert(t.id.clone()),
            "Проверьте идентификаторы шаблонов"
        );
        ensure!(
            [&t.description, &t.example, &t.result]
                .iter()
                .all(|v| !v.trim().is_empty() && v.len() <= 2048),
            "Нужны описание, пример и результат шаблона"
        );
        validate_team(&t.title, &t.roles)?;
        t.setups = specialists::provision(&t.roles, std::mem::take(&mut t.setups))?;
        outbound::check(&json!(t))?;
    }
    items.extend(batch);
    Ok(())
}

fn catalog() -> Result<(Vec<Template>, Option<&'static str>)> {
    let mut items = vec![];
    register(&mut items, include_str!("../../templates/factories.json"))?;
    // Only the operator can extend this instance. Never read a caller-supplied path.
    if let Some(path) = std::env::var_os("FABRIC_TEMPLATES_FILE") {
        let load = || -> Result<String> { read_limited(fs::File::open(path)?, 128 * 1024) };
        if load().and_then(|raw| register(&mut items, &raw)).is_err() {
            return Ok((
                items,
                Some("Дополнительные шаблоны недоступны. Проверьте FABRIC_TEMPLATES_FILE."),
            ));
        }
    }
    Ok((items, None))
}

fn blocker(p: Option<&Policy>, registry: bool, occupied: bool) -> Option<&'static str> {
    if registry {
        return Some("В режиме каталога проектов используйте назначенную фабрику.");
    }
    let Some(p) = p else {
        return Some("Настройте проект, базовую ветку и проверку в FABRIC_DEVELOPMENT_FILE.");
    };
    if occupied {
        return Some("У проекта уже есть фабрика. Откройте её или подключите другой проект.");
    }
    if !harness::program(Path::new(&p.check[0])) {
        return Some("Проверьте путь и права на запуск программы проверки проекта.");
    }
    if p.check_inputs
        .iter()
        .any(|path| !Path::new(path).is_file() || fs::File::open(path).is_err())
    {
        return Some("Проверьте наличие зависимостей check_inputs и права на чтение.");
    }
    None
}

pub(super) fn preview(p: Option<&Policy>, registry: bool, occupied: bool) -> Result<V> {
    let profiles = harness::clients().unwrap_or(V::Null);
    let clients: Vec<_> = profiles["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| {
            v["client"]
                .as_str()
                .is_some_and(|id| id == "http" || harness::available(id))
        })
        .map(|v| json!({"client":v["client"], "model":v["model"]}))
        .collect();
    let blocked = blocker(p, registry, occupied).or_else(|| {
        clients
            .is_empty()
            .then_some("Настройте профиль модели в FABRIC_CLIENTS_FILE или FABRIC_LLM_MODEL и FABRIC_LLM_BASE_URL. Проверьте права на запуск клиента.")
    });
    let (items, warning) = catalog()?;
    let check = p
        .and_then(|p| Path::new(&p.check[0]).file_name())
        .and_then(|s| s.to_str());
    Ok(
        json!({"items":items, "warning":warning, "check":check, "default":profiles["default"], "clients":clients, "blocked":blocked,
        "requirements":"Нужны профиль модели, доступ к репозиторию, разрешённые пути и программа проверки. Публикация зависит от правил проекта. Доступ к внешним сервисам проверяется при работе."}),
    )
}

pub(super) fn resolve(b: &V, p: &Policy, model: &V) -> Result<V> {
    ensure!(
        b.get("agent").is_none() && b.get("message").is_none(),
        "Выберите готовый шаблон или опишите свою команду"
    );
    let id = text(&b["template"])?;
    let template = catalog()?
        .0
        .into_iter()
        .find(|t| t.id == id)
        .ok_or(Status(422, "Шаблон недоступен"))?;
    if let Some(reason) = blocker(Some(p), projects::registry()?.is_some(), false) {
        bail!(reason);
    }
    ensure!(
        doctor::profile(model),
        "Проверьте профиль и права на запуск клиента"
    );
    Ok(json!(template))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_rejects_invalid_or_ambiguous_templates_atomically() -> Result<()> {
        let raw = include_str!("../../templates/factories.json");
        let mut items = vec![];
        register(&mut items, raw)?;
        assert!(items.len() >= 2);
        let count = items.len();
        assert!(register(&mut items, raw).is_err());
        for key in [
            "title",
            "description",
            "example",
            "result",
            "repository",
            "client",
            "paths",
        ] {
            let mut item = json!(items[0]);
            item["id"] = json!("custom");
            item[key] = json!(" ");
            assert!(register(&mut items, &json!([item]).to_string()).is_err());
        }
        let mut item = json!(items[0]);
        item["id"] = json!("custom");
        item["setups"]["lead"]["tools"] = json!(["read_file", "edit"]);
        assert!(register(&mut items, &json!([item]).to_string()).is_err());
        assert_eq!(items.len(), count);
        Ok(())
    }
}
