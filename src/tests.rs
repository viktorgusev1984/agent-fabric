use super::*;
use calamine::{DataType, Reader, Xlsx};
use pipeline::{evaluate, summary};
use releases::{candidate, example};

fn fixture() -> (tempfile::TempDir, Factory) {
    let dir = tempfile::tempdir().unwrap();
    let f = Factory::open(dir.path().into()).unwrap();
    (dir, f)
}
fn packet() -> V {
    example("gitlab").unwrap()
}
fn queue(f: &Factory, header: Option<&str>) -> String {
    f.enqueue(&packet(), "ask", header, None, None).unwrap()
}
fn waiting(f: &Factory) -> String {
    let id = queue(f, Some("Прошло, ч"));
    assert_eq!(f.process(&id, true).unwrap()["status"], "waiting");
    id
}
#[test]
fn same_rows_and_aggregates_for_both_sources() -> Result<()> {
    for bots in [true, false] {
        let result = evaluate(&packet(), bots)?;
        assert_eq!(result, evaluate(&example("s3")?, bots)?);
        assert_eq!(result.1["merged_count"], if bots { 3 } else { 4 });
        assert_eq!(result.1["missing_duration_count"], 1);
        assert_eq!(result.1["avg_hours"], if bots { 6. } else { 16. / 3. });
    }
    Ok(())
}
#[test]
fn page_chain() {
    for (key, value) in [
        ("cursor", json!(0)),
        ("next", V::Null),
        ("next", json!(1)),
        ("next", json!(3)),
        ("items", json!({})),
    ] {
        let mut p = packet();
        p["pages"][0][key] = value;
        assert!(evaluate(&p, true).is_err())
    }
    let mut p = packet();
    p["pages"][1].as_object_mut().unwrap().remove("next");
    assert!(evaluate(&p, true).is_err());
}
#[test]
fn pinned_s3_versions() -> Result<()> {
    let mut p = example("s3")?;
    let mut other = p["objects"][0].clone();
    other["jsonl"] = json!("replacement");
    other["version"] = json!("other");
    p["objects"].as_array_mut().unwrap().push(other);
    assert_eq!(evaluate(&p, true)?, evaluate(&packet(), true)?);
    for k in ["version", "key", "sha256", "size", "rows"] {
        let mut invalid = p.clone();
        invalid["manifest"]["parts"][0][k] = json!("invalid");
        assert!(evaluate(&invalid, true).is_err())
    }
    p["objects"][0]["jsonl"] = json!("");
    assert!(evaluate(&p, true).is_err());
    Ok(())
}
#[test]
fn reject_invalid_dates_and_identifiers_without_echo() {
    for (k, v) in [
        ("iid", json!(false)),
        ("author", json!({})),
        ("draft", json!("false")),
        ("first_commit_at", json!("secret")),
        ("merged_at", json!("2026-12-15T00:00:00")),
        ("first_commit_at", json!("2026-12-16T00:00:00Z")),
    ] {
        let mut p = packet();
        p["pages"][0]["items"][0][k] = v;
        assert!(
            !evaluate(&p, true)
                .unwrap_err()
                .to_string()
                .contains("secret")
        )
    }
    for s in ["0000-W01", "2026-W54", "2025-W53", "2026-W1", "invalid"] {
        assert!(pipeline::week(s).is_err())
    }
}
#[test]
fn utc_half_open_week() -> Result<()> {
    let mut p = packet();
    let mut item = p["pages"][0]["items"][0].clone();
    item["first_commit_at"] = json!("2026-12-13T23:00:00Z");
    let mut items = vec![];
    for (n, t) in [
        "2026-12-14T03:00:00+03:00",
        "2026-12-14T02:59:59+03:00",
        "2026-12-21T00:00:00Z",
        "2026-12-20T23:59:59.999999Z",
    ]
    .iter()
    .enumerate()
    {
        item["iid"] = (n + 1).into();
        item["merged_at"] = json!(t);
        items.push(item.clone())
    }
    p["pages"] = json!([{"items":items,"cursor":1,"next":null}]);
    let (rows, _) = evaluate(&p, true)?;
    assert_eq!(rows.iter().map(|r| r.mr).collect::<Vec<_>>(), [1, 4]);
    assert_eq!(rows[0].hours, Some(1.));
    Ok(())
}
#[test]
fn conflicting_duplicates_are_project_scoped() -> Result<()> {
    let mut p = packet();
    let mut dup = p["pages"][0]["items"][0].clone();
    dup["draft"] = true.into();
    p["pages"][0]["items"].as_array_mut().unwrap().push(dup);
    assert!(evaluate(&p, true).is_err());
    p["pages"][0]["items"]
        .as_array_mut()
        .unwrap()
        .last_mut()
        .unwrap()["project_id"] = 123.into();
    assert_eq!(evaluate(&p, true)?.1["merged_count"], 3);
    Ok(())
}
#[test]
fn aggregates_reject_spurious_values() {
    for (n, m, avg) in [
        (1, 1, json!(0)),
        (1, 2, V::Null),
        (2, 0, json!(-1)),
        (2, 0, V::Null),
        (2, 0, json!(true)),
    ] {
        assert!(
            summary(&json!({"merged_count":n,"missing_duration_count":m,"avg_hours":avg})).is_err()
        )
    }
}
#[test]
fn workbook_totals_header_and_rows() -> Result<()> {
    let (rows, m) = evaluate(&packet(), true)?;
    let data = workbook::make(&rows, &m, &summary(&m)?, "Прошло, ч")?;
    let mut book = Xlsx::new(std::io::Cursor::new(data))?;
    let grid = book.worksheet_range("Слияния")?;
    for (r, c, n) in [(3, 0, 3.), (3, 2, 6.), (3, 4, 1.), (7, 4, 4.), (8, 4, 8.)] {
        assert_eq!(grid[(r, c)].as_f64(), Some(n))
    }
    assert_eq!(grid[(6, 4)].get_string(), Some("Прошло, ч"));
    assert_eq!(grid[(9, 4)].get_string(), Some("Нет данных"));
    assert!(book.worksheet_formula("Слияния")?.is_empty());
    Ok(())
}
#[test]
fn empty_and_zero_are_distinct() -> Result<()> {
    let (rows, m) = evaluate(&example("empty")?, true)?;
    assert!(rows.is_empty() && m["avg_hours"].is_null());
    workbook::make(&rows, &m, &summary(&m)?, "ч")?;
    let mut item = packet()["pages"][0]["items"][0].clone();
    for missing in [true, false] {
        item["first_commit_at"] = if missing {
            V::Null
        } else {
            item["merged_at"].clone()
        };
        let mut p = packet();
        p["pages"] = json!([{"cursor":1,"items":[item],"next":null}]);
        let (rows, m) = evaluate(&p, true)?;
        assert_eq!(m["avg_hours"].as_f64(), (!missing).then_some(0.));
        workbook::make(&rows, &m, &summary(&m)?, "ч")?;
    }
    Ok(())
}
#[test]
fn inconsistent_workbook_or_formula() -> Result<()> {
    let (mut rows, m) = evaluate(&packet(), true)?;
    for label in [" =42", "＝cmd", "@test", "+4", "x\0", ""] {
        assert!(workbook::make(&rows, &m, &summary(&m)?, label).is_err())
    }
    rows[0].hours = Some(6.);
    let wrong = pipeline::metrics(&rows);
    assert!(workbook::make(&rows, &wrong, &summary(&wrong)?, "ч").is_err());
    Ok(())
}
#[test]
fn event_keys_and_replay_stay_pinned() -> Result<()> {
    let (_dir, f) = fixture();
    let key = Some("cli:event");
    let id = f.enqueue(&packet(), "auto", None, key, None)?;
    f.revise(1, &candidate(false, "ч")?, "test")?;
    assert_eq!(f.enqueue(&packet(), "auto", None, key, None)?, id);
    assert!(f.enqueue(&packet(), "ask", None, key, None).is_err());
    let replay = f.replay(&id)?;
    let r = f.process(&replay, true)?;
    assert_eq!(r["version"], 1);
    assert_eq!(r["parent"], id);
    assert_eq!(r["metrics"]["merged_count"], 3);
    Ok(())
}
#[test]
fn capture_and_rebuild() -> Result<()> {
    let (_dir, f) = fixture();
    let id = queue(&f, None);
    assert!(f.capture(&id).is_err());
    f.process(&id, true)?;
    let mut task = f.capture(&id)?;
    let m = releases::compile(&task, &packet())?;
    assert_eq!(f.revise(1, &m, "same")?, 1);
    task["expected"]["avg_hours"] = 7.into();
    assert!(releases::compile(&task, &packet()).is_err());
    assert!(f.revise(2, &m, "stale").is_err());
    Ok(())
}
#[test]
fn once_resumes_without_recalculation() -> Result<()> {
    let (_dir, f) = fixture();
    let id = waiting(&f);
    let d = f.decide(&id, "once")?;
    assert_eq!(d, f.decide(&id, "once")?);
    assert!(f.decide(&id, "always").is_err());
    let r = f.process(&id, true)?;
    assert_eq!(r["status"], "done");
    assert_eq!(
        list(&r["events"])?
            .iter()
            .filter(|e| e["step"] == "D")
            .count(),
        1
    );
    assert_eq!(engine::active(&f.db()?)?, 1);
    assert_eq!(f.process(&f.replay(&id)?, true)?["status"], "waiting");
    Ok(())
}
#[test]
fn concurrent_confirmations_publish_once() -> Result<()> {
    let (_dir, f) = fixture();
    let id = waiting(&f);
    std::thread::scope(|s| {
        let a = s.spawn(|| f.decide(&id, "always"));
        let b = s.spawn(|| f.decide(&id, "always"));
        assert_eq!(a.join().unwrap().unwrap(), b.join().unwrap().unwrap());
    });
    assert_eq!(engine::active(&f.db()?)?, 2);
    Ok(())
}
#[test]
fn deadline_and_input_tampering() -> Result<()> {
    let (_dir, f) = fixture();
    let id = waiting(&f);
    let db = f.db()?;
    let mut r = engine::load(&db, &id)?;
    r["deadline"] = "2020-01-01".into();
    db.execute(
        "UPDATE runs SET doc=? WHERE id=?",
        params![serde_json::to_vec(&r)?, id],
    )?;
    assert!(f.decide(&id, "once").is_err());
    assert_eq!(engine::load(&db, &id)?["status"], "stopped");
    let id = waiting(&f);
    db.execute("UPDATE runs SET raw=? WHERE id=?", params![b"{}", id])?;
    assert!(f.decide(&id, "once").is_err());
    assert!(f.replay(&id).is_err());
    Ok(())
}
#[test]
fn forbidden_units_auto_stop_and_broken_input() -> Result<()> {
    let (dir, f) = fixture();
    for h in ["Рабочие часы", "Длительность, мин", "Время, дни"] {
        let id = queue(&f, Some(h));
        assert_eq!(f.process(&id, true)?["status"], "failed");
        assert!(f.decide(&id, "once").is_err())
    }
    let id = f.enqueue(&packet(), "auto", Some("Прошло, ч"), None, None)?;
    assert_eq!(f.process(&id, true)?["status"], "stopped");
    let mut bad = packet();
    bad["pages"] = json!([]);
    let id = f.enqueue(&bad, "auto", None, None, None)?;
    assert_eq!(f.process(&id, true)?["status"], "failed");
    assert!(f.report(&id).is_err());
    assert!(!dir.path().join("workspace").exists());
    Ok(())
}
#[test]
fn retry_never_overwrites_or_recomputes() -> Result<()> {
    let (dir, f) = fixture();
    let id = queue(&f, None);
    let dest = dir.path().join("archive").join(&id);
    fs::create_dir_all(&dest)?;
    let file = dest.join("weekly.xlsx");
    fs::write(&file, b"existing")?;
    assert_eq!(f.process(&id, true)?["status"], "partial");
    assert_eq!(fs::read(&file)?, b"existing");
    let bytes = f.report(&id)?;
    fs::remove_file(&file)?;
    f.retry(&id)?;
    let r = f.process(&id, true)?;
    assert_eq!(r["status"], "done");
    assert_eq!(bytes, fs::read(file)?);
    assert_eq!(
        list(&r["events"])?
            .iter()
            .filter(|e| e["step"] == "J")
            .count(),
        1
    );
    Ok(())
}
#[test]
fn worker_is_exclusive_and_recovers_running_jobs() -> Result<()> {
    let (_dir, f) = fixture();
    let w = f.worker()?;
    assert!(f.worker().is_err());
    let id = queue(&f, None);
    f.db()?.execute("UPDATE runs SET status='running'", [])?;
    drop(w);
    let r = f.process(&id, true)?;
    assert_eq!(r["status"], "done");
    Ok(())
}

const LESSON: &str = include_str!("../examples/cli-session.json");
const TICKETS: &str = include_str!("../examples/agents/tickets-session.json");
const PLAN: &str = include_str!("../examples/agents/tickets-plan.json");

fn user(s: &str) -> V {
    json!({"type":"user","message":{"content":s}})
}
fn export(messages: Vec<V>) -> String {
    json!({"sessionId":"synthetic","messages":messages}).to_string()
}
fn journal(messages: Vec<V>) -> String {
    messages
        .into_iter()
        .enumerate()
        .map(|(i, mut m)| {
            m["sessionId"] = json!("a");
            m["uuid"] = json!(i.to_string());
            if m.get("parentUuid").is_none() {
                m["parentUuid"] = json!(i.checked_sub(1).map(|p| p.to_string()))
            }
            m.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}
#[test]
fn json_and_jsonl_learning_equivalent() -> Result<()> {
    let (_dir, f) = fixture();
    let demo = parse(LESSON)?;
    let mut lines = format!(
        "\u{feff}{}",
        json!({"type":"session_metadata","sessionId":demo["sessionId"]})
    );
    for m in list(&demo["messages"])? {
        lines.push('\n');
        lines.push_str(&m.to_string())
    }
    let a = learning::learn(&f, LESSON, None, None, None)?;
    let b = learning::learn(&f, &lines, None, None, None)?;
    assert_eq!(a["task"], b["task"]);
    assert_eq!(b["source"]["format"], "jsonl");
    assert_eq!(
        b["source"]["evidence"],
        json!({"header":2,"exclude_bots":2})
    );
    assert_eq!(b["source"]["skipped"], json!([3]));
    assert!(learning::learn(&f, &lines, None, None, a["approval"].as_str()).is_err());
    Ok(())
}
#[test]
fn rewind_and_session_clear() -> Result<()> {
    let first = user("GitLab report. Exclude bots.");
    let s = journal(vec![
        first.clone(),
        user("Include bots."),
        json!({"type":"system","subtype":"rewind","parentUuid":"0"}),
        user("Header \"Hours\"."),
    ]);
    let (_, _, turns) = session::read(&s, None)?;
    assert_eq!(turns.len(), 2);
    assert!(turns[1].owner.contains("Hours"));
    let reset = journal(vec![
        first,
        json!({"type":"system","subtype":"session_clear"}),
        user("Include bots."),
    ]);
    assert_eq!(session::read(&reset, None)?.2.len(), 1);
    Ok(())
}
#[test]
fn malformed_transcripts_and_ranges() {
    for s in [
        "",
        "[]",
        "{}",
        "null",
        "[]\n{}",
        "{\"sessionId\":\"a\",\"sessionId\":\"b\",\"messages\":[]}",
    ] {
        assert!(session::read(s, None).is_err())
    }
    let mut other = user("wrong");
    other["sessionId"] = json!("other");
    assert!(session::read(&export(vec![other]), None).is_err());
    for spec in ["2:1", "1:4", "-1", "1:0", "2", "first:last"] {
        assert!(session::read(LESSON, Some(spec)).is_err())
    }
    assert!(
        session::read(
            &journal(vec![user("a")]).replace("\"parentUuid\":null", "\"parentUuid\":\"bad\""),
            None
        )
        .is_err()
    )
}
#[test]
fn provenance_rejections_and_hidden_text() -> Result<()> {
    let mut messages = vec![user("Report GitLab. Exclude bots.")];
    for extra in [
        json!({"provenance":"mod_prompt"}),
        json!({"isSidechain":true}),
        json!({"author":{}}),
        json!({"agentId":"sub"}),
        json!({"promptId":"rejected"}),
        json!({"subtype":"agent_message"}),
    ] {
        let mut u = user("Include bots.");
        u.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        messages.push(u)
    }
    messages.push(json!({"type":"system","subtype":"input_rejected","promptId":"rejected"}));
    messages.push(json!({"type":"user","message":{"parts":[{"text":"private","thought":true}]}}));
    assert_eq!(session::read(&export(messages), None)?.2.len(), 1);
    Ok(())
}
#[test]
fn negations_and_scope() -> Result<()> {
    let (_dir, f) = fixture();
    let s = export(vec![
        user("Учитывай ботов."),
        user("Отчёт GitLab. Не исключай ботов."),
        user("Ботов не учитывай."),
    ]);
    let a = learning::learn(&f, &s, Some("1:2"), None, None)?;
    assert_eq!(a["source"]["skipped"], json!([1]));
    assert_eq!(a["task"]["owner"]["exclude_bots"], false);
    assert_eq!(
        learning::learn(&f, &s, Some("2:3"), None, None)?["task"]["owner"]["exclude_bots"],
        true
    );
    Ok(())
}
#[test]
fn one_offs_quotes_and_ambiguous_rules() {
    let (_dir, f) = fixture();
    for correction in [
        "Только в этот раз учитывай ботов.",
        "Сейчас учитывай ботов.",
        "Учитывай ботов?",
        "Не запоминай, учитывай ботов.",
        "> Учитывай ботов.",
        "This week include bots.",
        "Исключи ботов и учитывай ботов.",
        "Колонку назови «Рабочие часы».",
        "Столбец «Время, мин».",
        "Колонку назови «=cmd, ч».",
    ] {
        let s = export(vec![user("Отчёт по GitLab MR."), user(correction)]);
        assert!(
            learning::learn(&f, &s, None, None, None).is_err(),
            "{correction}"
        );
    }
}
#[test]
fn published_training_does_not_store_session() -> Result<()> {
    let (dir, f) = fixture();
    let review = learning::learn(&f, LESSON, None, None, None)?;
    let approval = review["approval"].as_str();
    learning::learn(&f, LESSON, None, None, approval)?;
    assert!(learning::learn(&f, LESSON, None, None, approval).is_err());
    assert_eq!(engine::active(&f.db()?)?, 2);
    assert!(
        !String::from_utf8_lossy(&fs::read(dir.path().join("fabric.db"))?)
            .contains("synthetic-weekly-report")
    );
    let m = engine::release(&f.db()?, 1)?;
    assert_eq!(f.revise(2, &m, "rollback")?, 1);
    Ok(())
}
#[test]
fn observed_report_must_match_recalculation() -> Result<()> {
    let (_dir, f) = fixture();
    let name = "mcp__agent-fabric__start_report";
    let result = json!({"status":"done","metrics":evaluate(&packet(),true)?.1});
    let s = journal(vec![
        user("Weekly GitLab report. Exclude bots."),
        json!({"type":"assistant","message":{"parts":[{"functionCall":{"id":"m1","name":name,"args":{"example":"gitlab"}}}]}}),
        json!({"type":"tool_result","message":{"parts":[{"functionResponse":{"id":"m1","name":name,"response":{"output":result}}}]}}),
    ]);
    assert_eq!(
        learning::learn(&f, &s, None, None, None)?["source"]["verified_reports"],
        1
    );
    assert!(learning::learn(&f, &s.replace("Exclude", "Include"), None, None, None).is_err());
    Ok(())
}
#[test]
fn preview_projects_visible_content_only() -> Result<()> {
    let (_dir, f) = fixture();
    let s = export(vec![
        json!({"type":"user","message":{"content":"hidden"},"systemPayload":{"displayText":"Summarize"}}),
        json!({"type":"assistant","message":{"parts":[{"thought":true,"text":"hidden"},{"text":"visible"},{"functionCall":{"name":"read_file","args":{"file":"hidden"}}}]}}),
    ]);
    let preview = |raw: &str, replies: bool| {
        catalog::handle(
            &f,
            "preview",
            "",
            &json!({"name":"notes","session":raw,"replies":replies}),
        )
    };
    let a = preview(&s, false)?;
    assert_eq!(
        parse(text(&a["messages"][1]["content"])?)?,
        json!([{"turn":1,"owner":"Summarize","tools":["read_file"]}])
    );
    let b = preview(&s, true)?;
    assert_eq!(
        parse(text(&b["messages"][1]["content"])?)?[0]["assistant"],
        json!(["visible"])
    );
    assert!(preview(&s.replace("Summarize", "password=example"), true).is_err());
    assert!(preview(&s.replace("Summarize", &"x".repeat(50000)), false).is_err());
    Ok(())
}
#[test]
fn invalid_graph_references_labels_and_evidence() -> Result<()> {
    let p = parse(PLAN)?;
    let available = json!([1, 2]);
    assert!(!plan::validate(&p, &available)?);
    for (path, value) in [
        ("/steps/0/sources", json!(["total"])),
        ("/steps/0/id", json!("tickets")),
        ("/steps/1/op", json!("shell")),
        ("/steps/3/sources", json!(["total", "total"])),
        ("/steps/2/evidence", json!([3])),
        ("/steps/0/field", json!(" ")),
        ("/inputs/0/type", json!("number")),
        ("/output", json!("total")),
        ("/steps/3/sources", json!(["total"])),
    ] {
        let mut bad = p.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(plan::validate(&bad, &available).is_err(), "{path}");
    }
    assert!(plan::validate(&json!({"unsupported":["external"]}), &available).is_err());
    Ok(())
}
#[test]
fn aggregation_and_input_types() -> Result<()> {
    let mut p = parse(PLAN)?;
    p["steps"] = json!([
 {"id":"ordered","op":"sort","sources":["tickets"],"field":"v","evidence":[1]},
 {"id":"values","op":"pluck","sources":["ordered"],"field":"v","evidence":[1]},
 {"id":"distinct","op":"unique","sources":["values"],"evidence":[1]},
 {"id":"total","op":"sum","sources":["distinct"],"evidence":[1]},
 {"id":"merged","op":"bundle","sources":["total"],"evidence":[1]},
 {"id":"summary","op":"pick","sources":["merged"],"field":"total","evidence":[1]}]);
    plan::validate(&p, &json!([1]))?;
    let data = json!({"tickets":[{"v":3},{"v":2},{"v":3}]});
    assert_eq!(plan::execute(&p, &data, &V::Null)?["result"], 5);
    for bad in [
        V::Null,
        json!({}),
        json!({"tickets":[],"extra":true}),
        json!({"tickets":true}),
        json!({"tickets":[{}]}),
        json!({"tickets":[{"v":true}]}),
    ] {
        assert!(plan::execute(&p, &bad, &V::Null).is_err())
    }
    Ok(())
}
#[test]
fn templates_are_bounded_and_do_not_rescan() -> Result<()> {
    let mut p = parse(PLAN)?;
    p["steps"] = json!([{"id":"summary","op":"render","sources":["tickets"],"template":"{{tickets}}{{tickets}}","evidence":[1]}]);
    plan::validate(&p, &json!([1]))?;
    assert!(plan::execute(&p, &json!({"tickets":["x".repeat(70000)]}), &V::Null).is_err());
    assert_eq!(
        plan::execute(&p, &json!({"tickets":["{{tickets}}"]}), &V::Null)?["result"],
        "[\"{{tickets}}\"][\"{{tickets}}\"]"
    );
    for s in ["{{missing}}", "{{tickets}}}}", "{{tickets}} {{other}}"] {
        p["steps"][0]["template"] = json!(s);
        assert!(plan::validate(&p, &json!([1])).is_err());
    }
    Ok(())
}
#[test]
fn legacy_trial_needs_independent_checks_and_interruptions_revoke_them() -> Result<()> {
    let (dir, f) = fixture();
    let mut b = json!({"name":"urgent","session":TICKETS,"response":PLAN});
    b["fingerprint"] = catalog::handle(&f, "preview", "", &b)?["fingerprint"].clone();
    let draft = catalog::handle(&f, "draft", "", &b)?;
    let id = text(&draft["id"])?;
    let first = catalog::handle(&f, "trial", id, &V::Null)?;

    // Reopen a temporary database with only the pre-upgrade run history.
    f.db()?.execute("DROP TABLE agent_usage", [])?;
    f.db()?.execute("DROP TABLE agent_trials", [])?;
    let f = Factory::open(dir.path().into())?;
    let plan = catalog::handle(&f, "show", id, &V::Null)?;
    assert_eq!(plan["runs"][0]["id"], first["run"]);
    assert_eq!(plan["trials"], json!([]));
    let legacy = json!({"approval":hash(&json!([first["run"],id,1,plan["runs"][0]["input_hash"],plan["runs"][0]["result_hash"]]))});
    assert!(catalog::handle(&f, "publish", id, &legacy).is_err());
    let first = catalog::handle(&f, "verify", id, &ticket_checks())?;

    // Simulate interruption immediately after admission, before a result.
    f.db()?.execute(
        "INSERT INTO agent_trials(plan_id,started,status) VALUES(?,?,'pending')",
        params![id, now()],
    )?;
    let f = Factory::open(dir.path().into())?;
    assert!(catalog::handle(&f, "publish", id, &first).is_err());
    let next = catalog::handle(&f, "verify", id, &ticket_checks())?;
    assert_eq!(catalog::handle(&f, "publish", id, &next)?["revision"], 1);
    Ok(())
}
#[test]
fn migrated_head_can_be_restored_only_after_fresh_checks() -> Result<()> {
    let (dir, f) = fixture();
    let mut b = json!({"name":"urgent","session":TICKETS,"response":PLAN});
    b["fingerprint"] = catalog::handle(&f, "preview", "", &b)?["fingerprint"].clone();
    let original = catalog::handle(&f, "draft", "", &b)?;
    let id = text(&original["id"])?;
    let db = f.db()?;
    db.execute_batch(
        "DROP TABLE agent_checks; DROP TABLE agent_activations; PRAGMA user_version=0;",
    )?;
    db.execute("INSERT INTO agent_heads VALUES ('urgent',4,?)", [id])?;
    let f = Factory::open(dir.path().into())?;
    let call = |action: &str, pid: &str, body: &V| catalog::handle(&f, action, pid, body);
    let history = call("show", id, &V::Null)?;
    assert_eq!(history["history"][0]["revision"], 4);
    assert_eq!(history["history"][0]["suite"], V::Null);
    b["fingerprint"] = call("preview", "", &b)?["fingerprint"].clone();
    let new = call("draft", "", &b)?;
    let next = text(&new["id"])?;
    let proof = call("verify", next, &ticket_checks())?;
    assert_eq!(call("publish", next, &proof)?["revision"], 5);
    assert!(
        call(
            "rollback",
            id,
            &json!({"base":5,"approval":proof["approval"]})
        )
        .is_err()
    );
    let fresh = call("verify", id, &ticket_checks())?;
    assert_eq!(
        call(
            "rollback",
            id,
            &json!({"base":5,"approval":fresh["approval"]})
        )?["revision"],
        6
    );
    Ok(())
}
#[test]
fn plan_integrity_and_concurrent_drafts() -> Result<()> {
    let (_dir, f) = fixture();
    let mut b = json!({"name":"urgent","session":TICKETS,"response":PLAN});
    let call = |action: &str, id: &str, b: &V| catalog::handle(&f, action, id, b);
    b["fingerprint"] = call("preview", "", &b)?["fingerprint"].clone();
    let a = call("draft", "", &b)?;
    b["response"] = json!(PLAN.replace("Срочные", "Важные"));
    let other = call("draft", "", &b)?;
    let id = text(&a["id"])?;
    let old = text(&other["id"])?;
    let first = call("verify", id, &ticket_checks())?;
    let second = call("verify", old, &ticket_checks())?;
    call("publish", id, &first)?;
    assert!(call("publish", old, &second).is_err());
    f.db()?.execute(
        "UPDATE agent_plans SET doc=? WHERE id=?",
        params![b"{}", id],
    )?;
    assert!(call("show", id, &V::Null).is_err());
    Ok(())
}
#[test]
fn secret_detection_and_duplicate_model_fields() {
    for v in [
        json!({"text":"{\"password\":\"example\"}"}),
        json!({"api_key":"example"}),
        json!({"data":["Bearer example"]}),
    ] {
        assert!(provider::check(&v).is_err())
    }
    for s in ["[]", "{\"name\":1,\"name\":2}", "{\"a\":NaN}"] {
        assert!(provider::object(s).is_err())
    }
}

fn old_release(f: &Factory) -> Result<V> {
    let db = f.db()?;
    let mut m = engine::release(&db, 1)?;
    m["runtime"] = json!({"fabric":"previous"});
    let bytes = serde_json::to_vec(&m)?;
    db.execute(
        "UPDATE releases SET manifest=?,signature=? WHERE version=1",
        params![bytes, digest(&bytes)],
    )?;
    Ok(m)
}

#[test]
fn migrate_preserves_old_rules_and_history() -> Result<()> {
    let (_dir, f) = fixture();
    let old = old_release(&f)?;
    assert!(f.worker().is_err());
    assert_eq!(f.migrate()?, 2);
    assert_eq!(f.migrate()?, 2);
    assert_eq!(engine::release(&f.db()?, 1)?, old);
    assert!(f.revise(2, &old, "rollback").is_err());
    assert_eq!(f.process(&queue(&f, None), true)?["status"], "done");
    Ok(())
}

#[test]
fn migrate_does_not_consume_inflight_work() -> Result<()> {
    let (_dir, f) = fixture();
    let id = queue(&f, None);
    old_release(&f)?;
    assert!(f.migrate().is_err());
    assert!(
        f.revise(1, &candidate(true, "Длительность, ч")?, "build")
            .is_err()
    );
    assert!(f.worker().is_err());
    assert_eq!(engine::load(&f.db()?, &id)?["status"], "queued");
    Ok(())
}

fn ticket_checks() -> V {
    json!({"suite":parse(include_str!("../examples/agents/tickets-checks.json")).unwrap()})
}
