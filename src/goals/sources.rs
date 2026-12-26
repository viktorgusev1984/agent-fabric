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
    S3 {
        url: String,
        version: String,
        size: usize,
        sha256: String,
        expires: V,
    },
    File {
        path: PathBuf,
        sha256: String,
    },
    Gitlab {
        base: String,
        bot_ids: Vec<u64>,
    },
    ReportStatus {
        run_id: String,
        output_hash: String,
    },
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
    if let Connector::S3 { expires, .. } = &b.connector {
        ensure!(
            pipeline::instant(expires)? > Utc::now(),
            "Истёк доступ к объекту"
        );
    }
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
            Connector::S3 {
                url,
                version,
                size,
                sha256,
                ..
            } => {
                return self.object(source, &url, &version, size, &sha256);
            }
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

// The URL (possibly signed) belongs only to the owner's registry. A private
// checkpoint contains bytes already validated against the pinned byte range.
// Recheck the version, authorization, deadline and step limit on every GET.
impl Run<'_> {
    fn object(
        &mut self,
        source: &Source,
        url: &str,
        version: &str,
        size: usize,
        sha: &str,
    ) -> Result<Snapshot> {
        let url = reqwest::Url::parse(url)?;
        ensure!(
            url.username().is_empty()
                && url.password().is_none()
                && url.fragment().is_none()
                && (url.scheme() == "https"
                    || url.scheme() == "http"
                        && matches!(url.host_str(), Some("127.0.0.1" | "[::1]")))
                && !version.is_empty()
                && version != "null"
                && (1..=LIMIT).contains(&size)
                && re!("^[a-f0-9]{64}$").is_match(sha)
                && url
                    .query_pairs()
                    .filter(|(k, _)| k == "versionId")
                    .map(|(_, v)| v)
                    .collect::<Vec<_>>()
                    == [version],
            "Проверьте версию и размер объекта"
        );
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()?;
        let mut bytes = Vec::with_capacity(size);
        let mut retries = 2;
        while bytes.len() < size {
            let start = bytes.len();
            let end = (start + 1024 * 1024).min(size) - 1;
            let key = format!("object:{}:{start}", source.id);
            if self.d["checkpoint"][&key].is_string() {
                let part = self.bytes(&key)?;
                ensure!(
                    !part.is_empty() && part.len() <= end - start + 1,
                    "Неверная часть объекта"
                );
                bytes.extend(part);
                continue;
            }
            if !self.authorized(source) {
                return Err(self.fail("no_allowed_action", "Изменилась привязка объекта"));
            }
            let time = self.reserve("s3_range", &format!("source:{}", source.id), false, false)?;
            let response = client
                .get(url.clone())
                .timeout(time.min(Duration::from_secs(20)))
                .header("Range", format!("bytes={start}-{end}"))
                .send();
            let resp = match response {
                Ok(r) if !matches!(r.status().as_u16(), 408 | 429 | 500 | 502 | 503 | 504) => r,
                _ if retries > 0 => {
                    retries -= 1;
                    continue;
                }
                _ => bail!("Объект недоступен"),
            };
            let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok());
            ensure!(
                resp.status().as_u16() == 206
                    && header("x-amz-version-id") == Some(version)
                    && header("content-range")
                        == Some(format!("bytes {start}-{end}/{size}").as_str()),
                "Получен другой объект или диапазон"
            );
            let mut chunk = vec![];
            let result = resp.take((end - start + 2) as u64).read_to_end(&mut chunk);
            let short = chunk.len() < end - start + 1;
            ensure!(
                chunk.len() <= end - start + 1 && (result.is_ok() || short),
                "Неверный размер ответа"
            );
            if short {
                ensure!(retries > 0, "Передача прервана");
                retries -= 1;
                if chunk.is_empty() {
                    continue;
                }
            }
            self.checkpoint(&[(&key, &chunk)])?;
            bytes.extend(chunk);
        }
        ensure!(
            digest(&bytes) == sha && self.authorized(source),
            "Объект изменился"
        );
        self.d["source_bytes"] = json!(size);
        Ok(serde_json::from_value(parse(std::str::from_utf8(
            &bytes,
        )?)?)?)
    }
}
