//! Only the local operator can bind a source ID to a file, group or MCP result.
//! A goal cannot supply a path, endpoint, credential, tool name or tool arguments.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    agent: String,
    version: V,
    scope: String,
    period: String,
    connector: Connector,
}
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Connector {
    File { path: PathBuf, sha256: String },
    Gitlab { base: String, bot_ids: Vec<u64> },
    ReportStatus { run_id: String, output_hash: String },
}

fn lookup(f: &Factory, id: &str) -> Result<V> {
    let file = fs::File::open(f.root.join("goal-sources.json"))?;
    let registry = parse(&read_limited(file, 64 * 1024)?)?;
    Ok(registry.get(id).context("Неизвестный источник")?.clone())
}

fn binding(f: &Factory, g: &Goal, id: &str, trigger: &V) -> Result<(String, Connector)> {
    let raw = lookup(f, id)?;
    let b: Binding = serde_json::from_value(raw.clone())?;
    let rolling = b.period == "previous_week"
        && matches!(b.connector, Connector::Gitlab { .. })
        && trigger["kind"] == "schedule"
        && trigger["period_mode"] == "previous_week"
        && trigger["period"] == g.period;
    ensure!(
        g.agent == b.agent
            && g.version == b.version
            && g.scope == b.scope
            && (g.period == b.period || rolling),
        "Привязка вне области цели"
    );
    Ok((hash(&raw), b.connector))
}

pub(super) fn pins(f: &Factory, g: &Goal, trigger: &V) -> V {
    let mut pins = json!({});
    for s in &g.sources {
        if s.registered
            && g.allowed.contains(&s.id)
            && let Ok((pin, _)) = binding(f, g, &s.id, trigger)
        {
            pins[&s.id] = json!(pin);
        }
    }
    pins
}

impl Run<'_> {
    pub(super) fn authorized(&self, s: &Source) -> bool {
        !s.registered
            || binding(self.f, self.g, &s.id, &self.d["trigger"])
                .is_ok_and(|(pin, _)| self.d["bindings"][&s.id] == pin)
    }
    pub(super) fn fetch(&mut self, source: &Source) -> Result<Snapshot> {
        let id = &source.id;
        let g = self.g;
        let Ok((pin, connector)) = binding(self.f, g, id, &self.d["trigger"]) else {
            return Err(self.fail("no_allowed_action", "Привязка источника отозвана"));
        };
        if self.d["bindings"][id] != pin {
            return Err(self.fail("no_allowed_action", "Изменилась привязка источника"));
        }
        let (captured_at, data) = match connector {
            Connector::File { path, sha256 } => {
                ensure!(path.is_absolute() && path.is_file(), "Недоступный снимок");
                let raw = read_limited(fs::File::open(path)?, LIMIT)?;
                ensure!(digest(&raw) == sha256, "Изменился снимок");
                return Ok(serde_json::from_value(parse(&raw)?)?);
            }
            Connector::Gitlab { base, bot_ids } => {
                ensure!(g.agent == "weekly-report", "Неверный тип агента");
                let data = gitlab::fetch_guarded(&base, &g.scope, &g.period, bot_ids, || {
                    if !self.authorized(source) {
                        return Err(self.fail("no_allowed_action", "Права на источник изменились"));
                    }
                    self.reserve("gitlab_page", &format!("source:{id}"), false, false)
                })?;
                (json!(now()), data)
            }
            Connector::ReportStatus {
                run_id,
                output_hash,
            } => {
                let r = engine::load(self.db, &run_id)?;
                let status = mcp::report_status(self.f, &run_id)?;
                ensure!(
                    r["period"] == g.period
                        && status["status"] == "done"
                        && status["output_hash"] == output_hash,
                    "Отчёт не подтверждён"
                );
                (
                    r["created_at"].clone(),
                    json!({"metrics":status["metrics"]}),
                )
            }
        };
        Ok(Snapshot {
            scope: g.scope.clone(),
            period: g.period.clone(),
            captured_at,
            complete: true,
            data,
        })
    }
}
