use super::*;

pub(super) fn make(id: &str) -> Result<Job> {
    Ok(serde_json::from_value(json!({
        "id":id,"team":"t","state":"running","stage":"plan","rev":0,
        "resources":{"repository":"org/name","base":"main","paths":["src/"],"check":["/bin/true"],"budget":{"seconds":60}},
        "profile":{"started":now()},
        "origin":{"adapter":"inbox","external":id,"binding":"test"},
        "tree":"","base":"","head":"","merged":"","feedback":"","tests":"","iteration":0,
        "retries":0,"after":0,"messages":["request"],"requirements":[],"files":[],"history":[]
    }))?)
}

pub(super) fn submit(db: &Connection, j: &mut Job) -> Result<()> {
    let tx = engine::transaction(db)?;
    queue::admit(&tx, j)?;
    j.save(&tx)?;
    tx.commit()?;
    Ok(())
}

#[test]
fn queued_resume_goes_last_and_restarts_preserve_admission_and_budget() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let db = f.db()?;
    db.execute("INSERT INTO dev_teams VALUES('t',x'00')", [])?;
    queue::change(&f, &json!({"limit":2,"rev":0}))?;
    let (mut a, mut b, mut c) = (make("A")?, make("B")?, make("C")?);
    submit(&db, &mut a)?;
    submit(&db, &mut b)?;
    queue::change(&f, &json!({"limit":1,"rev":1}))?;
    submit(&db, &mut c)?;
    assert_eq!(queue::summary(&db)?["running"], 2);
    assert_eq!(c.state, "queued");
    c.queued_at = Some(Utc::now().timestamp_millis() - 90000);
    c.profile.started = Some((Utc::now() - chrono::Duration::seconds(90)).to_rfc3339());
    c.save(&db)?;
    a.state = "paused".into();
    a.save(&db)?;
    a.state = "running".into();
    submit(&db, &mut a)?;
    queue::promote(&db)?;
    assert_eq!(queue::summary(&db)?["pending"], json!(["C", "A"]));
    drop(db);
    drop(f);
    let f = Factory::open(dir.path().into())?;
    let db = f.db()?;
    b.state = "stopped".into();
    b.save(&db)?;
    queue::promote(&db)?;
    let c = job(&db, "C")?;
    assert_eq!(c.state, "running");
    assert!(!budget::Guard::for_job(&c)?.expired());
    assert_eq!(queue::summary(&db)?["pending"], json!(["A"]));
    queue::change(&f, &json!({"limit":2,"rev":2}))?;
    queue::promote(&db)?;
    assert_eq!(queue::summary(&db)?["running"], 2);
    let kinds = db
        .prepare("SELECT kind FROM dev_events WHERE job='A' ORDER BY id")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(kinds, ["started", "paused", "queued", "resumed"]);
    Ok(())
}

#[test]
fn checkpoints_and_board_events_commit_together_and_distinguish_pr_from_merge() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let db = f.db()?;
    db.execute("INSERT INTO dev_teams VALUES('t',x'00')", [])?;
    let mut j = make("A")?;
    submit(&db, &mut j)?;
    {
        let tx = engine::transaction(&db)?;
        j.stage = Stage::Test;
        j.save(&tx)?;
        tx.rollback()?;
    }
    let mut j = job(&db, "A")?;
    assert_eq!(j.stage, Stage::Plan);
    for stage in [
        Stage::Develop,
        Stage::Check,
        Stage::Test,
        Stage::Critic,
        Stage::Develop,
        Stage::Publish,
    ] {
        j.stage = stage;
        j.save(&db)?;
        j.save(&db)?;
    }
    j.stage = Stage::Merge;
    j.pr = Some(7);
    j.save(&db)?;
    j.state = "paused".into();
    j.save(&db)?;
    j.state = "merged".into();
    j.stage = Stage::Done;
    j.save(&db)?;
    let events = db
        .prepare("SELECT kind FROM dev_events ORDER BY id")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(
        events,
        [
            "started",
            "development",
            "checking",
            "testing",
            "review",
            "rework",
            "pr_opened",
            "paused",
            "merged"
        ]
    );
    Ok(())
}

#[test]
fn custom_sources_cannot_replace_jira_or_accept_credentials() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let source = json!({"id":"work","team":"t","kind":"agent"});
    for adapters in [
        json!([source, source]),
        json!([{"id":"../x","team":"t","kind":"agent"}]),
        json!([{"id":"jira","team":"t","kind":"agent"}]),
        json!([{"id":"x","team":"t","kind":"jira","token":"invalid"}]),
        json!([{"id":"x","team":"t","kind":"agent","token":"invalid"}]),
    ] {
        fs::write(
            f.root.join("intake.json"),
            json!({"adapters":adapters}).to_string(),
        )?;
        assert!(config(&f).is_err());
    }
    Ok(())
}
