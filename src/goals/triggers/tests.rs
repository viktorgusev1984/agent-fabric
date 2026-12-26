use super::*;

fn at(s: &str) -> DateTime<Utc> {
    pipeline::instant(&json!(s)).unwrap()
}

fn install(db: &Connection, start: &str, schedule: V, goal: V) -> Result<()> {
    let mut doc = json!({"id":"calendar","goal":goal,"schedule":schedule,"paused":false,"allow_choice":false});
    schedule::init(&mut doc, at(start))?;
    db.execute(
        "INSERT INTO goal_triggers(id,next_at,doc) VALUES('calendar',?,?)",
        params![
            pipeline::instant(&doc["next_at"])?.timestamp(),
            serde_json::to_vec(&doc)?
        ],
    )?;
    Ok(())
}

#[test]
fn downtime_uses_planned_week_and_commits_cursor_with_queue() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let db = f.db()?;
    install(
        &db,
        "2026-01-01T00:00:00Z",
        json!({"time":"09:00","timezone":"Europe/Moscow",
        "weekday":5,"catch_up":"latest","period":"previous_week"}),
        super::super::tests::goal(),
    )?;
    let monday = at("2026-01-12T00:00:00Z");
    db.execute_batch(
        "CREATE TRIGGER interrupt BEFORE UPDATE ON goal_triggers
        BEGIN SELECT RAISE(ABORT, 'interrupted'); END;",
    )?;
    assert!(schedule::poll(&f, &db, monday).is_err());
    assert_eq!(history(&f, None)?, json!([]));
    assert_eq!(show(&f, Some("calendar"))?["events"], json!([]));
    db.execute_batch("DROP TRIGGER interrupt")?;
    for _ in 0..2 {
        schedule::poll(&f, &db, monday)?;
    }
    let summary = show(&f, Some("calendar"))?;
    assert_eq!(summary["next_at"], "2026-01-16T06:00:00Z");
    let events = &summary["events"];
    assert_eq!(events[1]["skip"], "superseded");
    assert_eq!(events[1]["period"], "2025-W52");
    assert_eq!(events[0]["period"], "2026-W01");
    assert_eq!(events[0]["status"], "queued");
    assert_eq!(history(&f, None)?.as_array().unwrap().len(), 1);
    // A snapshot from a different period must never be silently relabelled.
    let run = recovery::recover(&f, text(&events[0]["run"])?, false, None)?;
    assert_eq!(run["status"], "stopped");
    Ok(())
}

#[test]
fn two_weeks_one_schedule_and_distinct_pinned_snapshots() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let db = f.db()?;
    let mut goal = super::super::tests::goal();
    let mut snapshot = goal["sources"][0]
        .as_object_mut()
        .unwrap()
        .remove("snapshot")
        .unwrap();
    goal["sources"][0]["registered"] = json!(true);
    install(
        &db,
        "2026-01-01T00:00:00Z",
        json!({"time":"09:00","timezone":"Europe/Moscow",
        "weekday":5,"catch_up":"latest","period":"previous_week"}),
        goal,
    )?;
    for (date, period) in [
        ("2026-01-09T06:00:00Z", "2026-W01"),
        ("2026-01-16T06:00:00Z", "2026-W02"),
    ] {
        snapshot["period"] = json!(period);
        snapshot["data"]["period"] = json!(period);
        let path = f.root.join(period);
        let raw = serde_json::to_vec(&snapshot)?;
        fs::write(&path, &raw)?;
        fs::write(
            f.root.join("goal-sources.json"),
            serde_json::to_vec(&json!({"main":{
            "agent":"weekly-report","version":1,"scope":"group","period":period,
            "connector":{"kind":"file","path":path,"sha256":digest(&raw)}}}))?,
        )?;
        schedule::poll(&f, &db, at(date))?;
        let event = &show(&f, Some("calendar"))?["events"][0];
        let run = recovery::recover(&f, text(&event["run"])?, false, None)?;
        assert_eq!(run["status"], "succeeded", "{run}");
        assert_eq!(run["trigger"]["period"], period);
        assert_eq!(run["receipts"].as_object().unwrap().len(), 2);
    }
    assert_eq!(history(&f, None)?.as_array().unwrap().len(), 2);
    Ok(())
}

#[test]
fn local_clock_gap_fold_and_expired_minute() -> Result<()> {
    for (day, now, next, skip) in [
        (
            "2026-03-29",
            "2026-03-29T01:00:00Z",
            "2026-03-30T00:30:00Z",
            Some("dst_gap"),
        ),
        (
            "2026-10-25",
            "2026-10-25T01:30:00Z",
            "2026-10-26T01:30:00Z",
            None,
        ),
        (
            "2026-11-01",
            "2026-11-01T01:31:00Z",
            "2026-11-02T01:30:00Z",
            Some("missed"),
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let f = Factory::open(dir.path().into())?;
        let db = f.db()?;
        install(
            &db,
            &format!("{day}T00:00:00Z"),
            json!({"time":"02:30","timezone":"Europe/Berlin",
            "catch_up":if skip.is_some(){"skip"}else{"latest"},"period":"fixed"}),
            super::super::tests::goal(),
        )?;
        schedule::poll(&f, &db, at(now))?;
        let summary = show(&f, Some("calendar"))?;
        assert_eq!(summary["next_at"], next);
        assert_eq!(summary["events"].as_array().unwrap().len(), 1);
        let event = &summary["events"][0];
        assert_eq!(event["skip"], json!(skip));
        if skip.is_none() {
            assert_eq!(event["planned"], "2026-10-25T00:30:00Z");
            assert_eq!(event["status"], "queued");
        }
    }
    Ok(())
}
