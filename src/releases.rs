use super::*;
use unicode_normalization::UnicodeNormalization;
pub fn example(name: &str) -> Result<V> {
    parse(match name {
        "gitlab" => include_str!("../examples/gitlab.json"),
        "s3" => include_str!("../examples/s3.json"),
        "empty" => include_str!("../examples/empty.json"),
        "task" => include_str!("../examples/task.json"),
        _ => bail!("Нет такого примера"),
    })
}
pub fn clean(label: &str) -> Result<String> {
    let s = label.nfkc().collect::<String>().trim().to_owned();
    ensure!(
        (1..=64).contains(&s.chars().count())
            && !s.starts_with(['=', '+', '-', '@'])
            && !re!(r"[\p{C}\p{Zl}\p{Zp}]").is_match(&s),
        "Недопустимый заголовок"
    );
    Ok(s)
}
pub fn check_units(s: &str) -> Result<()> {
    ensure!(!re!(r"(?i)рабоч|трудозатрат|чел[. -]|минут|секунд|дн[яеией]|день|сут[оак]|недел|\b(мин|сек|д|с|мс|ms|s|m|work\w*|business|minutes?|min|seconds?|days?)\b").is_match(s),"Расчёт в календарных часах несовместим с единицами колонки");
    Ok(())
}
fn description(bots: bool, header: &str) -> String {
    let rule = if bots {
        "Исключаем"
    } else {
        "Учитываем"
    };
    format!(
        "{rule} ботов. Убираем черновики и дубли по проекту и номеру MR. «{header}» — календарные часы от первого коммита до слияния в UTC. Пропуски не входят в среднее. Неделя определяется по дате слияния."
    )
}
fn graph() -> V {
    json!({"T":["V"],"V":["D","F"],"D":["X","L","E","F"],"X":["J","F"],"L":["J","F"],"E":["J","F"],"J":["S","F"],"S":["A","F"],"F":[],"A":[]})
}
fn runtime() -> V {
    static R: std::sync::LazyLock<V> = std::sync::LazyLock::new(|| {
        json!({"fabric":env!("CARGO_PKG_VERSION"),"components":{
 "pipeline.rs":digest(include_bytes!("pipeline.rs")),"engine.rs":digest(include_bytes!("engine.rs")),
 "workbook.rs":digest(include_bytes!("workbook.rs")),"releases.rs":digest(include_bytes!("releases.rs")),
 "Cargo.lock":digest(include_bytes!("../Cargo.lock"))}})
    });
    R.clone()
}
fn control(bots: bool) -> V {
    if bots {
        json!({"merged_count":3,"missing_duration_count":1,"avg_hours":6.0})
    } else {
        json!({"merged_count":4,"missing_duration_count":1,"avg_hours":16./3.})
    }
}
pub fn compile(task: &V, sample: &V) -> Result<V> {
    let owner = &task["owner"];
    ensure!(
        exact(task, &["agent", "contract", "trace", "owner", "expected"])
            && task["agent"] == "weekly-report"
            && task["contract"] == "mr_rows/v1"
            && task["trace"] == example("task")?["trace"]
            && exact(owner, &["header", "exclude_bots"]),
        "Неверная запись задачи weekly-report"
    );
    let bots = owner["exclude_bots"]
        .as_bool()
        .context("Укажите exclude_bots")?;
    let header = clean(text(&owner["header"])?)?;
    check_units(&header)?;
    let (rows, m) = pipeline::evaluate(sample, bots)?;
    ensure!(
        pipeline::equal(&m, &task["expected"]),
        "Результат не совпал с контрольным примером владельца"
    );
    let direct = pipeline::evaluate(&example("gitlab")?, bots)?;
    ensure!(
        direct.1 == control(bots) && direct == pipeline::evaluate(&example("s3")?, bots)?,
        "Не пройдена сверка источников"
    );
    ensure!(
        pipeline::evaluate(&example("empty")?, bots)? == (vec![], pipeline::metrics(&[])),
        "Неверная обработка пустой выборки"
    );
    workbook::make(&rows, &m, &pipeline::summary(&m)?, &header)?;
    Ok(
        json!({"agent":"weekly-report","contract":"mr_rows/v1","exclude_bots":bots,"header":header,"description":description(bots,&header),"runtime":runtime(),"graph":graph(),"trace":task["trace"],"sample_hash":hash(sample),"checks":{"owner":m,"control":control(bots),"sources_equal":true,"empty":true}}),
    )
}
pub fn verify(m: &V) -> Result<()> {
    let bots = m["exclude_bots"].as_bool().context("Нет правила")?;
    let h = text(&m["header"])?;
    ensure!(
        m["description"] == description(bots, h)
            && m["graph"] == graph()
            && m["runtime"] == runtime()
            && clean(h)? == h,
        "Сборка устарела. Выполните build с контрольным примером"
    );
    check_units(h)
}
pub fn candidate(bots: bool, header: &str) -> Result<V> {
    let mut t = example("task")?;
    t["owner"] = json!({"exclude_bots":bots,"header":header});
    t["expected"] = control(bots);
    compile(&t, &example("gitlab")?)
}
