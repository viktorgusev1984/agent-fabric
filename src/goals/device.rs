//! Offline, owner-mediated leases. Only one named, pure operation can leave
//! the factory. The private ticket is a bearer capability, never a run field.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Handoff {
    pub(super) device: String,
    step: String,
}

fn grant(f: &Factory, g: &Goal, h: &Handoff) -> Result<String> {
    let file = fs::File::open(f.root.join("goal-devices.json"))?;
    let entry = &parse(&read_limited(file, 65536)?)?[&h.device];
    ensure!(
        exact(entry, &["agent", "version", "scope", "step", "transfer"])
            && entry["agent"] == g.agent
            && entry["version"] == g.version
            && entry["scope"] == g.scope
            && entry["step"] == h.step
            && entry["transfer"] == true
            && re!("^[a-z][a-z0-9-]{0,47}$").is_match(&h.device),
        "Нет разрешения на передачу шага"
    );
    Ok(hash(entry))
}
pub(super) fn pin(f: &Factory, db: &Connection, g: &Goal, d: &mut V) -> Result<()> {
    let Some(h) = &g.handoff else { return Ok(()) };
    let doc = catalog::load(db, text(&g.version)?)?;
    ensure!(
        doc["name"] == g.agent
            && doc["runtime"].is_null()
            && exact(&g.check, &["expected"])
            && list(&doc["plan"]["steps"])?
                .iter()
                .any(|s| s["id"] == h.step && s["op"] != "llm"),
        "Передавайте вычислительный шаг плана с точным эталоном"
    );
    d["device"] = json!({"id":h.device,"step":h.step,"grant":grant(f,g,h)?,"generation":0});
    Ok(())
}
fn runtime() -> String {
    digest(include_bytes!("../plan.rs"))
}
impl Run<'_> {
    pub(super) fn ready_step(&mut self, step: &V, args: V, model: &V) -> Result<Option<V>> {
        let key = format!("step:{}", text(&step["id"])?);
        if self.d["device"].is_object()
            && step["id"] == self.d["device"]["step"]
            && self.d["checkpoint"][&key].is_null()
        {
            if self.d["checkpoint"]["packet"].is_null() {
                self.computation("packet", "handoff")?;
                let packet = json!({"run":self.d["id"],"device":self.d["device"]["id"],"runtime":runtime(),"step":step,"args":args});
                provider::check(&packet)?;
                self.checkpoint(&[("packet", &serde_json::to_vec(&packet)?)])?;
            }
            return Ok(None);
        }
        self.step(step, args, model).map(Some)
    }
}
pub fn lease(f: &Factory, id: &str, device: &str, seconds: u32) -> Result<V> {
    ensure!(
        (1..=3600).contains(&seconds),
        "Срок выдачи от 1 до 3600 секунд"
    );
    change(f, id, |tx, d| {
        ensure!(d["device"]["id"] == device, "Другое устройство");
        let bytes = recovery::get(tx, id, "packet")?;
        ensure!(digest(&bytes) == d["checkpoint"]["packet"], "Пакет изменён");
        let mut packet: V = serde_json::from_slice(&bytes)?;
        ensure!(packet["runtime"] == runtime(), "Исполнитель обновлён");
        let generation = d["device"]["generation"]
            .as_u64()
            .context("Нет поколения")?
            + 1;
        let expires = (Utc::now() + chrono::Duration::seconds(seconds.into()))
            .min(pipeline::instant(&d["deadline"])?);
        let token = uuid::Uuid::new_v4().to_string();
        d["device"]["generation"] = json!(generation);
        d["device"]["expires"] = json!(expires.to_rfc3339_opts(SecondsFormat::Millis, true));
        d["device"]["ticket_hash"] = json!(digest(&token));
        packet["token"] = json!(token);
        packet["generation"] = json!(generation);
        packet["expires"] = d["device"]["expires"].clone();
        d["trace"]
            .as_array_mut()
            .unwrap()
            .push(json!({"action":"lease","at":now(),"generation":generation,"by":device}));
        Ok(packet)
    })
}
fn change(f: &Factory, id: &str, op: impl FnOnce(&Connection, &mut V) -> Result<V>) -> Result<V> {
    let _guard = recovery::lock(f, id)?.ok_or_else(|| conflict("Задание занято"))?;
    let db = f.db()?;
    let tx = engine::transaction(&db)?;
    let mut d = read(&tx, id)?;
    ensure!(
        d["status"] == "waiting_device" && !control::stopping(&tx, id)?,
        "Передача недоступна"
    );
    let spec = recovery::pending_request(&tx, id)?;
    ensure!(
        hash(&json!([spec, d["send_requested"]])) == d["fingerprint"],
        "Цель изменилась"
    );
    let g = recovery::request(&spec)?;
    let h = g.handoff.as_ref().context("Нет назначения")?;
    ensure!(
        d["device"]["grant"] == grant(f, &g, h)?,
        "Разрешение изменилось"
    );
    let mut r = Run {
        f,
        db: &tx,
        g: &g,
        send: false,
        deadline: pipeline::instant(&d["deadline"])?,
        d,
    };
    r.remaining()?;
    let denied = r.denied()?;
    let source = g
        .sources
        .iter()
        .find(|s| r.d["selected"] == s.id)
        .context("Нет источника")?;
    ensure!(
        !denied.contains(&format!("source:{}", source.id)) && r.authorized(source),
        "Источник отозван"
    );
    ensure!(
        !denied.contains("execute") && !denied.contains(&format!("device:{}", h.device)),
        "Передача запрещена"
    );
    d = r.d;
    let out = op(&tx, &mut d)?;
    save(&tx, &d)?;
    tx.commit()?;
    Ok(out)
}

pub fn work(packet: &V, device: &str) -> Result<V> {
    ensure!(
        packet["runtime"] == runtime()
            && packet["step"]["op"] != "llm"
            && packet["device"] == device
            && pipeline::instant(&packet["expires"])? > Utc::now(),
        "Сверьте устройство, версию и срок"
    );
    plan::validate_packet(&packet["step"], &packet["args"])?;
    plan::bounded(&packet["args"], 128 * 1024)?;
    let result = plan::perform(
        &packet["step"],
        packet["args"].clone(),
        &V::Null,
        Duration::ZERO,
    )?;
    let mut out = fields(packet, &["run", "generation", "token", "device", "runtime"]);
    out["result"] = result;
    Ok(out)
}

pub fn submit(f: &Factory, answer: &V, corrected: bool) -> Result<V> {
    let id = text(&answer["run"])?;
    change(f, id, |tx, d| {
        let dev = &d["device"];
        ensure!(
            answer["device"] == dev["id"]
                && answer["runtime"] == runtime()
                && answer["generation"] == dev["generation"]
                && dev["ticket_hash"] == digest(text(&answer["token"])?)
                && pipeline::instant(&dev["expires"])? > Utc::now(),
            "Устаревший ответ"
        );
        let bytes = recovery::get(tx, id, "packet")?;
        ensure!(digest(&bytes) == d["checkpoint"]["packet"], "Пакет изменён");
        let packet: V = serde_json::from_slice(&bytes)?;
        ensure!(packet["runtime"] == runtime(), "Исполнитель обновлён");
        let value = answer.get("result").context("Нет результата")?;
        plan::bounded(value, 128 * 1024)?;
        provider::check(value)?;
        ensure!(
            corrected
                || *value
                    == plan::perform(
                        &packet["step"],
                        packet["args"].clone(),
                        &V::Null,
                        Duration::ZERO
                    )?,
            "Исправление требует явного решения владельца"
        );
        let key = format!("step:{}", text(&dev["step"])?);
        let raw = serde_json::to_vec(value)?;
        recovery::put(tx, id, &key, &raw)?;
        d["checkpoint"][key] = json!(digest(&raw));
        d["device"]["ticket_hash"] = V::Null;
        d["trace"]
            .as_array_mut()
            .unwrap()
            .push(json!({"action":"return_step","at":now(),"corrected":corrected}));
        d["status"] = json!("queued");
        d["code"] = V::Null;
        d["reason"] = V::Null;
        Ok(fields(d, &["id", "status", "device"]))
    })
}
