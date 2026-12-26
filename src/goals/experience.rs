//! Offline replay of verified owner choices. An experiment cannot grant a
//! source, change the verifier, send a prompt or activate its own suggestion.
use super::*;

pub fn shadow(f: &Factory, id: &str, propose: bool) -> Result<V> {
    let db = f.db()?;
    let tx = db.unchecked_transaction()?;
    let anchor = read(&tx, id)?;
    let options = control::alternatives(&anchor["question"]["options"])?;
    let mut cases = Vec::new();
    let mut seen = HashSet::new();
    let mut conflicts = 0;
    let mut labels = HashMap::new();
    {
        let mut stmt=tx.prepare("SELECT doc FROM goal_runs WHERE status='succeeded' AND rowid<=(SELECT rowid FROM goal_runs WHERE id=?) ORDER BY rowid")?;
        for bytes in stmt.query_map([id], |r| r.get::<_, Vec<u8>>(0))? {
            let d: V = serde_json::from_slice(&bytes?)?;
            if d["policy_key"] != anchor["policy_key"]
                || d["policy"]["revision"] != anchor["policy"]["revision"]
                || d["verified_question"] != d["question"]["id"]
                || !d["verified_question"].is_string()
                || d["code"] != "verified"
                || control::alternatives(&d["question"]["options"])? != options
                || !list(&d["trace"])?
                    .iter()
                    .rev()
                    .find(|e| e["action"] == "decide")
                    .is_some_and(|e| e["by"] == "owner" && e["choice"] == d["selected"])
            {
                continue;
            }
            let fingerprint = text(&d["input_hash"])?.to_owned();
            let label = text(&d["selected"])?.to_owned();
            if let Some(old) = labels.insert(fingerprint.clone(), label.clone())
                && old != label
            {
                conflicts += 1;
            }
            if seen.insert(fingerprint) {
                cases.push((d["id"].clone(), label));
            }
        }
    }
    tx.commit()?;
    ensure!(
        cases.len() >= 4,
        "Нужно четыре разных проверенных входа с выбором владельца"
    );
    let (training, test) = cases.split_at(cases.len() / 2);
    let mut counts = BTreeMap::new();
    for (_, choice) in training {
        *counts.entry(choice).or_insert(0usize) += 1;
    }
    let (choice, n) = counts.into_iter().max_by_key(|(_, n)| *n).unwrap();
    let errors = test
        .iter()
        .filter(|(_, y)| y != choice)
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    let eligible = n == training.len()
        && errors.is_empty()
        && conflicts == 0
        && anchor["selected"] == *choice
        && anchor["policy"]["choice"] != *choice
        && anchor["status"] == "succeeded"
        && anchor["verified_question"] == anchor["question"]["id"];
    let mut report = json!({"run":id,"kind":"source_preference","choice":choice,"options":options,"training":training.len(),
        "training_errors":training.len()-n,"conflicts":conflicts,"holdout":test.len(),"errors":errors,
        "potential_questions_saved":test.len()-errors.len(),"eligible":eligible});
    if propose {
        ensure!(eligible, "Теневой запуск не прошёл проверку");
        report["proposal"] = control::suggest(
            f,
            id,
            &json!({"question":anchor["question"]["id"],"choice":choice,"kind":"always"}),
            "shadow",
        )?;
    }
    Ok(report)
}
