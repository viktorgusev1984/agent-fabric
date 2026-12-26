use super::*;
use std::os::unix::fs::MetadataExt;

// Only the child test binary has these interruption points. Exit without
// unwinding to exercise SQLite and OS lock recovery across real processes.
pub(super) fn interrupt(point: &str) {
    if std::env::var("TEST_GOAL_EXIT").as_deref() == Ok(point) {
        std::process::exit(86)
    }
}

pub(super) fn goal() -> V {
    json!({"agent":"weekly-report","version":1,"objective":"Report","scope":"group","period":"2026-W51",
        "mode":"auto","max_age_seconds":300,"allowed":["main"],"sources":[
            {"id":"main","priority":0,"note":"snapshot","snapshot":{"scope":"group","period":"2026-W51",
                "captured_at":now(),"complete":true,"data":releases::example("empty").unwrap()}}],
        "budget":{"steps":6,"attempts":1,"seconds":120,"model_calls":0},
        "check":{"expected":{"merged_count":0,"avg_hours":null,"missing_duration_count":0}},
        "targets":["workspace","archive"]})
}

#[test]
fn weekly_reference_allows_one_rounding_step_only_for_positive_hours() {
    let mut spec = goal();
    spec["check"]["expected"] =
        json!({"merged_count":2,"missing_duration_count":0,"avg_hours":0.3});
    let mut g: Goal = serde_json::from_value(spec).unwrap();
    let mut actual = g.check["expected"].clone();
    actual["avg_hours"] = json!(0.1_f64 + 0.2);
    assert!(g.matches(&actual));
    g.agent = "another".into();
    assert!(!g.matches(&actual));
    g.agent = "weekly-report".into();
    for key in ["merged_count", "missing_duration_count"] {
        let mut wrong = actual.clone();
        wrong[key] = json!(1);
        assert!(!g.matches(&wrong));
    }
    for value in [V::Null, json!(f64::from_bits(0.3_f64.to_bits() + 2))] {
        actual["avg_hours"] = value;
        assert!(!g.matches(&actual));
    }
    g.check["expected"]["avg_hours"] = json!(0);
    actual["avg_hours"] = json!(f64::from_bits(1));
    assert!(!g.matches(&actual));
}

#[test]
fn crash_child() {
    let Some(home) = std::env::var_os("TEST_GOAL_HOME") else {
        return;
    };
    let f = Factory::open(home.into()).unwrap();
    let body: V = serde_json::from_slice(&fs::read(f.root.join("request.json")).unwrap()).unwrap();
    start(&f, &body, None).unwrap();
    panic!("interruption was not reached")
}
fn crash(f: &Factory, body: &V, point: &str) -> V {
    fs::write(
        f.root.join("request.json"),
        serde_json::to_vec(body).unwrap(),
    )
    .unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "goals::tests::crash_child"])
        .env("TEST_GOAL_HOME", &f.root)
        .env("TEST_GOAL_EXIT", point)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(86), "{point}");
    fs::remove_file(f.root.join("request.json")).unwrap();
    let id = history(f, None).unwrap()[0]["id"].clone();
    history(f, id.as_str()).unwrap()
}
fn work(f: &Factory) -> i64 {
    f.db()
        .unwrap()
        .query_row("SELECT count(*) FROM goal_work", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn restart_at_each_boundary_preserves_exact_budget_and_existing_file() {
    for point in [
        "admitted", "selected", "evaluate", "input", "workbook", "verify", "verified", "intent",
        "written", "receipt",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let f = Factory::open(dir.path().into()).unwrap();
        let before = crash(&f, &json!({"goal":goal()}), point);
        assert_eq!(before["status"], "running");
        let path = f.root.join(format!(
            "goals/{}/workspace/report.xlsx",
            before["id"].as_str().unwrap()
        ));
        let inode = path.metadata().ok().map(|m| m.ino());
        assert_eq!(inode.is_some(), matches!(point, "written" | "receipt"));
        assert!(tick(&f).unwrap());
        assert!(!tick(&f).unwrap());
        let after = history(&f, before["id"].as_str()).unwrap();
        assert_eq!(after["status"], "succeeded", "{point}: {after}");
        assert_eq!(after["deadline"], before["deadline"]);
        assert_eq!(
            after["spent"],
            json!({"steps":6,"attempts":1,"model_calls":0})
        );
        assert_eq!(after["tried"], json!(["main"]));
        assert_eq!(after["receipts"].as_object().unwrap().len(), 2);
        if let Some(ino) = inode {
            assert_eq!(path.metadata().unwrap().ino(), ino)
        }
        assert_eq!(after["output_hash"], digest(fs::read(path).unwrap()));
        assert_eq!(
            list(&after["trace"])
                .unwrap()
                .iter()
                .any(|e| e["action"] == "confirmed_existing"),
            point == "written"
        );
        assert_eq!(work(&f), 0);
    }
}

#[test]
fn recovered_owner_choice_uses_pinned_version_and_snapshot_without_reopening_source() {
    let dir = tempfile::tempdir().unwrap();
    let f = Factory::open(dir.path().into()).unwrap();
    let mut spec = goal();
    let path = f.root.join("snapshot");
    let bytes = serde_json::to_vec(&spec["sources"][0]["snapshot"]).unwrap();
    fs::write(&path, &bytes).unwrap();
    fs::write(
        f.root.join("goal-sources.json"),
        json!({"other":{
        "agent":"weekly-report","scope":"group","period":"2026-W51","version":1,
        "connector":{"kind":"file","path":path,"sha256":digest(&bytes)}}})
        .to_string(),
    )
    .unwrap();
    spec["sources"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id":"other","priority":0,"note":"alternative","registered":true}));
    spec["allowed"] = json!(["main", "other"]);
    spec["mode"] = json!("ask");
    let wait = start(&f, &json!({"goal":spec}), Some("event")).unwrap();
    assert_eq!(wait["status"], "waiting");
    let reply =
        json!({"goal":spec,"resume":wait["id"],"token":wait["pending"]["token"],"choice":"other"});
    let before = crash(&f, &reply, "input");
    fs::remove_file(path).unwrap();
    f.revise(1, &releases::candidate(false, "Часы").unwrap(), "switch")
        .unwrap();
    assert!(start(&f, &reply, None).is_err());
    tick(&f).unwrap();
    let restored = start(&f, &json!({"goal":spec}), Some("event")).unwrap();
    assert_eq!(restored["status"], "succeeded", "{restored}");
    assert_eq!(restored["id"], wait["id"]);
    assert_eq!(restored["version"], 1);
    assert_eq!(restored["input_hash"], before["input_hash"]);
    assert_eq!(restored["tried"], json!(["other"]));
    assert_eq!(
        list(&restored["trace"])
            .unwrap()
            .iter()
            .filter(|e| e["by"] == "owner")
            .count(),
        1
    );
}

#[test]
fn damaged_work_is_never_delivered_or_recomputed() {
    for (point, key) in [
        ("admitted", "request"),
        ("input", "input"),
        ("verified", "artifact"),
        ("verified", "result"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let f = Factory::open(dir.path().into()).unwrap();
        let before = crash(&f, &json!({"goal":goal()}), point);
        assert_eq!(
            f.db()
                .unwrap()
                .execute("UPDATE goal_work SET payload=x'00' WHERE kind=?", [key])
                .unwrap(),
            1
        );
        assert!(tick(&f).unwrap());
        let d = history(&f, before["id"].as_str()).unwrap();
        assert_eq!(d["status"], "stopped");
        assert_eq!(d["spent"], before["spent"]);
        assert!(!f.root.join("goals").exists());
        assert_eq!(work(&f), 0);
    }
}

#[test]
fn resume_generated_plan_after_first_completed_step() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let f = Factory::open(dir.path().into())?;
    let mut b = json!({"name":"urgent","session":include_str!("../../examples/agents/tickets-session.json"),
        "response":include_str!("../../examples/agents/tickets-plan.json")});
    b["fingerprint"] = catalog::handle(&f, "preview", "", &b)?["fingerprint"].clone();
    let draft = catalog::handle(&f, "draft", "", &b)?;
    let id = text(&draft["id"])?;
    let suite = parse(include_str!("../../examples/agents/tickets-checks.json"))?;
    let proof = catalog::handle(&f, "verify", id, &json!({"suite":suite}))?;
    catalog::handle(&f, "publish", id, &proof)?;
    let mut spec = goal();
    spec["agent"] = json!("urgent");
    spec["version"] = json!(id);
    spec["sources"][0]["snapshot"]["data"] =
        parse(include_str!("../../examples/agents/tickets-input.json"))?;
    spec["check"] = json!({"expected":{"total":3,"by_team":{"North":2,"South":1}}});
    spec["budget"]["steps"] = json!(8);
    let before = crash(&f, &json!({"goal":spec}), "step");
    assert!(before["checkpoint"]["step:urgent"].is_string());
    assert!(tick(&f)?);
    let after = history(&f, before["id"].as_str())?;
    assert_eq!(after["status"], "succeeded", "{after}");
    assert_eq!(after["spent"]["steps"], 8);
    assert_eq!(
        list(&after["trace"])?
            .iter()
            .filter(|e| e["action"] == "filter")
            .count(),
        1
    );
    assert_eq!(after["receipts"].as_object().unwrap().len(), 2);
    assert_eq!(work(&f), 0);
    Ok(())
}

#[test]
fn pending_stop_survives_worker_exit_and_preserves_partial_delivery() {
    for point in ["written", "receipt"] {
        let dir = tempfile::tempdir().unwrap();
        let f = Factory::open(dir.path().into()).unwrap();
        let before = crash(&f, &json!({"goal":goal()}), point);
        let id = before["id"].as_str().unwrap();
        let path = f.root.join("goals").join(id);
        let first = path.join("workspace/report.xlsx");
        let inode = first.metadata().unwrap().ino();
        let guard = recovery::lock(&f, id).unwrap().unwrap();
        assert_eq!(stop(&f, id, "owner").unwrap()["stop_requested"], true);
        assert!(!tick(&f).unwrap());
        drop(guard);
        assert!(tick(&f).unwrap());
        assert!(!tick(&f).unwrap());
        assert!(recover(&f, id, false, None).is_err());
        let after = history(&f, Some(id)).unwrap();
        assert_eq!(after["code"], "cancelled");
        assert_eq!(after["status"], "partial");
        assert_eq!(after["receipts"], before["receipts"]);
        assert_eq!(after["effects"], before["effects"]);
        assert_eq!(first.metadata().unwrap().ino(), inode);
        assert!(!path.join("archive/report.xlsx").exists());
        assert_eq!(work(&f), 0);
    }
}
