use super::*;

pub(super) fn enqueue(f: &Factory, b: &V, studio: Option<u64>) -> Result<V> {
    let key = text(&b["external"])?;
    ensure!(
        key.len() <= 160 && re!(r"^[A-Z][A-Z0-9_]*-[1-9][0-9]*$").is_match(key),
        "Нужен ключ Jira, например DEMO-17"
    );
    let team = text(&b["team"]).context("Выберите команду из factory_list")?;
    let origin = Origin {
        studio,
        adapter: "jira".into(),
        external: key.into(),
        binding: hash(&json!(["jira", team, b.get("project")])),
    };
    let mut args = b.clone();
    args["message"] = json!(format!("{key} · {}", message(b)?));
    command_from(f, "start", &args, Some(origin))
}
