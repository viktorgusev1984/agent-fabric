//! Local preflight only. Never invoke a checker, client, tool or model.
use super::*;

pub(super) fn profile(model: &V) -> bool {
    if model.is_null() {
        return false;
    }
    let id = model["client"].as_str().unwrap_or("http");
    harness::select(Some(id)).is_ok_and(|current| current == *model)
        && (id == "http" || harness::available(id))
}

fn check(items: &mut Vec<V>, what: &str, ok: bool, action: &str) {
    items.push(json!({"name":what, "ok":ok, "action":if ok { "" } else { action }}));
}

fn report(items: Vec<V>, roles: V) -> V {
    let ok = items.iter().all(|i| i["ok"] == true);
    json!({"at":now(),"local_ok":ok,"checks":items,"roles":roles,
        "unknown":["Доступ к внешним сервисам и срок авторизации MCP","Результат сборки и обязательных проверок","Свободная память на момент запуска"]})
}

// Optional, operator-owned offline observations. Never accept these from
// request bodies or use them as authorization to run an agent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    team: Option<String>,
    project: Option<String>,
    agent: Option<String>,
    role: Option<String>,
    at: chrono::DateTime<Utc>,
    valid_until: chrono::DateTime<Utc>,
    cli_compatible: Option<bool>,
    mcp_until: Option<chrono::DateTime<Utc>>,
    memory_mib: Option<u64>,
    required_mib: Option<u64>,
    checks_passed: Option<bool>,
}

fn evidence(items: &mut Vec<V>, rows: &[Evidence], b: &V, now: chrono::DateTime<Utc>) {
    for row in rows {
        if row.team.as_deref() != b["team"].as_str()
            || row.agent.as_deref() != b["agent"].as_str()
            || row
                .project
                .as_deref()
                .is_some_and(|id| Some(id) != b["project"].as_str())
            || matches!((row.role.as_deref(), b["role"].as_str()), (Some(a),Some(b)) if a!=b)
        {
            continue;
        }
        let start = items.len();
        if row.at > now || row.valid_until <= now {
            check(
                items,
                "Срок наблюдения",
                false,
                "Обновите локальные наблюдения для этой конфигурации",
            );
        } else {
            if let Some(ok) = row.cli_compatible {
                check(
                    items,
                    "Совместимость CLI",
                    ok,
                    "Установите совместимую версию и обновите наблюдение",
                );
            }
            if let Some(end) = row.mcp_until {
                check(
                    items,
                    "Срок доступа MCP",
                    end > now,
                    "Обновите доступ и повторите проверку подключения",
                );
            }
            if let Some(required) = row.required_mib {
                check(
                    items,
                    "Запас памяти",
                    row.memory_mib.is_some_and(|free| free >= required),
                    "Освободите память и обновите замер",
                );
            }
            if let Some(ok) = row.checks_passed {
                check(
                    items,
                    "Обязательные проверки",
                    ok,
                    "Получите успешную квитанцию обязательной проверки",
                );
            }
        }
        for item in &mut items[start..] {
            item["observed_at"] = json!(row.at);
            item["valid_until"] = json!(row.valid_until);
            if let Some(role) = row
                .role
                .as_deref()
                .filter(|r| matches!(*r, "developer" | "lead" | "tester" | "critic"))
            {
                item["role"] = json!(role);
            }
        }
    }
}

fn observations(items: &mut Vec<V>, b: &V) {
    if let Some(file) = std::env::var_os("FABRIC_DOCTOR_FILE") {
        let read = || -> Result<Vec<Evidence>> {
            Ok(serde_json::from_value(parse(&read_limited(
                fs::File::open(file)?,
                131072,
            )?)?)?)
        };
        match read() {
            Ok(rows) => evidence(items, &rows, b, Utc::now()),
            Err(_) => check(
                items,
                "Локальные наблюдения",
                false,
                "Проверьте FABRIC_DOCTOR_FILE и формат данных",
            ),
        }
    }
}

pub(crate) fn inspect(root: &Path, b: &V) -> Result<V> {
    let id = b.get("team").map(text).transpose()?;
    let choice = b.get("project").map(text).transpose()?;
    let role = b.get("role").map(text).transpose()?;
    ensure!(
        id.is_some() || (choice.is_none() && role.is_none()),
        "Укажите команду"
    );
    let mut items = vec![];
    if id.is_none() {
        observations(&mut items, b);
    }
    let db = Connection::open_with_flags(
        root.join("fabric.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .and_then(|db| {
        db.prepare("SELECT id,rev,state FROM dev_jobs LIMIT 0")?;
        db.prepare("SELECT id,doc FROM dev_teams LIMIT 0")?;
        Ok(db)
    });
    check(
        &mut items,
        "Локальная база",
        db.is_ok(),
        "Проверьте каталог Studio и версию схемы",
    );
    if let Some(name) = b.get("agent").map(text).transpose()? {
        ensure!(id.is_none(), "Выберите команду или агента");
        if let Ok(db) = db {
            let tx = db.unchecked_transaction()?;
            let active = catalog::head(&tx, name).ok().and_then(|(rev, id)| {
                let doc = catalog::load(&tx, &id).ok()?;
                Some((rev, id, doc))
            });
            check(
                &mut items,
                "Активная версия агента",
                active.is_some(),
                "Сверьте имя агента и опубликуйте проверенную версию",
            );
            if let Some((rev, plan_id, doc)) = active {
                let valid =
                    plan::validate_bound(&doc["plan"], &doc["source"]["turns"], &doc).is_ok();
                check(
                    &mut items,
                    "Контракт плана",
                    valid,
                    "Пересоберите план и повторите проверку",
                );
                check(
                    &mut items,
                    "Клиент, инструменты и привязки",
                    catalog::check_model(&tx, &doc).is_ok(),
                    "Сверьте версии CLI, проекта, модели и выданных разрешений MCP",
                );
                let verified = tx
                    .query_row(
                        "SELECT EXISTS(
                    SELECT 1 FROM agent_activations a JOIN agent_checks c USING(attempt)
                    JOIN agent_trials t ON t.id=a.attempt AND t.plan_id=a.plan_id
                    WHERE a.name=? AND a.revision=? AND a.plan_id=? AND t.status='succeeded'
                    AND c.case_count>0 AND c.failures=0)",
                        params![name, rev, plan_id],
                        |r| r.get(0),
                    )
                    .unwrap_or(false);
                check(
                    &mut items,
                    "Приёмка активной версии",
                    verified,
                    "Повторите независимую проверку и проверьте квитанцию активации",
                );
            }
        }
        return Ok(report(items, json!({})));
    }
    let Some(id) = id else {
        check(
            &mut items,
            "Основной профиль",
            harness::select(None).is_ok_and(|m| profile(&m)),
            "Проверьте профиль по умолчанию и доступность его программы или HTTP-настройки",
        );
        return Ok(report(items, json!({})));
    };
    let team = db.as_ref().ok().and_then(|db| team(db, id).ok());
    check(
        &mut items,
        "Команда и разрешения",
        team.is_some(),
        "Проверьте идентификатор команды и настройки её ролей",
    );
    let (Ok(db), Some(t)) = (db, team) else {
        return Ok(report(items, json!({})));
    };
    let mut roles = json!({});
    if let Some(role) = role {
        ensure!(t.roles.contains_key(role), "Нет такой роли в команде");
    }
    for key in t.roles.keys().filter(|key| role.is_none_or(|r| r == *key)) {
        roles[key] = serde_json::to_value(t.setup(key))?;
    }
    check(
        &mut items,
        "Профиль команды",
        profile(&t.model),
        "Сверьте установленный клиент, модель и привязку профиля",
    );
    let developer = orchestration::developer_profile();
    if !matches!(developer, Ok(None)) {
        check(
            &mut items,
            "Профиль разработчика",
            developer.as_ref().is_ok_and(|m| m.as_ref().is_some_and(profile)),
            "Проверьте клиент и модель разработчика",
        );
    }
    let strong = orchestration::strong_profile();
    check(
        &mut items,
        "Усиленный профиль",
        strong
            .as_ref()
            .is_ok_and(|m| m.as_ref().is_none_or(profile)),
        "Проверьте настройки усиленного профиля руководителя",
    );
    let selection = projects::registry().and_then(|registry| {
        let (project, p) = projects::select(&t, registry.as_ref(), choice, policy)?;
        ensure!(
            registry.is_some() || projects::owner(&db, &p)?.as_ref() == Some(&t.id),
            "Недоступно"
        );
        Ok((project, p))
    });
    check(
        &mut items,
        "Проект и правила допуска",
        selection.is_ok(),
        "Выберите назначенный проект и проверьте его политику",
    );
    if let Ok((project, p)) = selection {
        let mut target = b.clone();
        target["project"] = json!(project);
        observations(&mut items, &target);
        let ok = p
            .check
            .first()
            .is_some_and(|s| harness::program(Path::new(s)))
            && strong.is_ok_and(|s| evaluator::fingerprint(&t, &p, s.as_ref()).is_ok());
        check(
            &mut items,
            "Программа проверки и зависимости",
            ok,
            "Проверьте права на запуск, check_inputs и профиль оценщика",
        );
    }
    Ok(report(items, roles))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn evidence_is_scoped_and_expires() -> Result<()> {
        let now = Utc::now();
        let data = json!([{"team":"t","project":"p","role":"developer","at":now,
            "valid_until":now+chrono::Duration::minutes(5),"mcp_until":now,
            "memory_mib":1024,"required_mib":2048,"checks_passed":false,"cli_compatible":false}]);
        let rows: Vec<Evidence> = serde_json::from_value(data)?;
        let mut items = vec![];
        evidence(
            &mut items,
            &rows,
            &json!({"team":"t","project":"other"}),
            now,
        );
        assert!(items.is_empty());
        let target = json!({"team":"t","project":"p"});
        evidence(&mut items, &rows, &target, now);
        assert_eq!(items.len(), 4);
        assert!(
            items
                .iter()
                .all(|i| i["ok"] == false && i["role"] == "developer")
        );
        items.clear();
        evidence(
            &mut items,
            &rows,
            &target,
            now + chrono::Duration::minutes(6),
        );
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["ok"], false);
        Ok(())
    }

    #[test]
    fn preflight_never_initializes_a_missing_home() -> Result<()> {
        let root = tempfile::tempdir()?;
        let absent = root.path().join("missing");
        let value = inspect(&absent, &json!({"team":"secret-input"}))?;
        assert_eq!(value["local_ok"], false);
        assert!(!value.to_string().contains("secret-input"));
        assert!(!absent.exists());
        Ok(())
    }
}
