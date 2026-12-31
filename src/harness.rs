//! Trusted, operator-defined CLI profiles. Requests can select only an existing ID.
use super::*;
use serde::Deserialize;
use std::io::Seek;
use std::process::{Command, Stdio};
pub(crate) mod developer;
mod progress;
use progress::Output;

const BASE: &str = "http://127.0.0.1:11434/v1";
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Registry {
    default: String,
    clients: BTreeMap<String, Client>,
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Client {
    kind: String,
    bin: PathBuf,
    model: String,
    // Preserve existing bindings when upgrading a local-only profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auth_type: Option<String>,
    #[serde(default)]
    sandbox: Option<String>,
    #[serde(default)]
    project_dir: Option<String>,
    #[serde(default)]
    teams: bool,
    // This opt-in path is bound separately. Adding it must not change older plans.
    #[serde(default, skip_serializing)]
    native_project: Option<PathBuf>,
}
impl Client {
    fn describe(&self, id: &str) -> Result<V> {
        let binding = hash(&serde_json::to_value(self)?);
        let base = if self.auth_type.is_some() {
            "Учётная запись CLI · возможна отправка внешнему провайдеру"
        } else {
            BASE
        };
        Ok(
            json!({"client":id,"kind":self.kind,"model":self.model,"base":base,"binding":binding,"teams":self.teams}),
        )
    }
}
fn registry() -> Result<Registry> {
    let Some(file) = std::env::var_os("FABRIC_CLIENTS_FILE") else {
        return Ok(Registry {
            default: "http".into(),
            ..Registry::default()
        });
    };
    let data = parse(&read_limited(fs::File::open(file)?, 64 * 1024)?)?;
    let r: Registry = serde_json::from_value(data).context("Проверьте FABRIC_CLIENTS_FILE")?;
    ensure!(
        r.default == "http" || r.clients.contains_key(&r.default),
        "Неизвестный клиент по умолчанию"
    );
    for (id, c) in &r.clients {
        ensure!(
            id != "http"
                && re!("^[a-z][a-z0-9-]{0,47}$").is_match(id)
                && c.bin.is_absolute()
                && c.native_project
                    .as_ref()
                    .is_none_or(|p| p.is_absolute() && c.kind == "qwen-code")
                && re!("^[A-Za-z0-9][A-Za-z0-9._:/-]{0,127}$").is_match(&c.model)
                && match c.kind.as_str() {
                    "codex" =>
                        c.auth_type.is_none()
                            && c.sandbox.is_none()
                            && c.project_dir.is_none()
                            && !c.teams,
                    "qwen-code" =>
                        c.auth_type
                            .as_deref()
                            .is_none_or(|a| re!("^[a-z][a-z0-9-]{0,47}$").is_match(a))
                            && matches!(c.sandbox.as_deref(), None | Some("bash"))
                            && c.project_dir
                                .as_deref()
                                .is_none_or(|d| re!(r"^\.[a-z][a-z0-9-]{0,47}$").is_match(d)),
                    _ => false,
                },
            "Некорректный профиль клиента"
        );
    }
    Ok(r)
}
pub(crate) fn program(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    true
}

pub(crate) fn available(id: &str) -> bool {
    registry().is_ok_and(|r| r.clients.get(id)
        .is_some_and(|c| program(&c.bin)))
}

pub fn clients() -> Result<V> {
    let r = registry()?;
    let mut items = r
        .clients
        .iter()
        .map(|(id, c)| c.describe(id))
        .collect::<Result<Vec<_>>>()?;
    let mut http = provider::config()?;
    if !http.is_null() {
        http["client"] = json!("http");
        http["kind"] = json!("http");
        items.push(http);
    }
    let auth_modes = r
        .clients
        .iter()
        .map(|(id, c)| (id, c.auth_type.as_deref().unwrap_or("Ollama")))
        .collect::<BTreeMap<_, _>>();
    let projects = r
        .clients
        .iter()
        .filter(|(_, c)| c.native_project.is_some())
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    Ok(
        json!({"default":r.default,"clients":items,"auth_modes":auth_modes,"native_clients":projects}),
    )
}
pub fn select(id: Option<&str>) -> Result<V> {
    let r = registry()?;
    let id = id.unwrap_or(&r.default);
    if id == "http" {
        return provider::config();
    }
    r.clients
        .get(id)
        .context("Неизвестный клиент")?
        .describe(id)
}

pub fn uses_account(model: &V) -> Result<bool> {
    let id = text(&model["client"])?;
    let r = registry()?;
    let c = r.clients.get(id).context("Неизвестный клиент")?;
    ensure!(c.describe(id)? == *model, "Профиль клиента изменился");
    Ok(c.auth_type.is_some())
}

pub fn native_root(model: &V) -> Result<Option<PathBuf>> {
    let id = text(&model["client"]).context("Выберите профиль CLI")?;
    let mut r = registry()?;
    let c = r.clients.remove(id).context("Неизвестный клиент")?;
    ensure!(c.describe(id)? == *model, "Профиль клиента изменился");
    ensure!(
        c.kind == "qwen-code",
        "Нужен профиль с поддержкой проектов CLI"
    );
    let Some(root) = c.native_project else {
        return Ok(None);
    };
    ensure!(
        !root.is_symlink() && root.is_dir(),
        "Проверьте каталог native_project"
    );
    Ok(Some(
        root.join(c.project_dir.unwrap_or_else(|| ".qwen".into())),
    ))
}

fn answer(kind: &str, raw: &str, pinned: Option<&str>) -> Result<String> {
    let fail = "Неполный ответ клиента или вызов инструментов";
    let mut answer = None;
    if kind == "qwen-code" {
        let events = parse(raw)?;
        let result = list(&events)?.last().context(fail)?;
        ensure!(
            result["type"] == "result"
                && result["subtype"] == "success"
                && result["is_error"] == false
                && result["stats"]["tools"]["totalCalls"] == 0,
            "{fail}"
        );
        if let Some(model) = pinned {
            // A client may silently resolve an alias or substitute another model.
            let events = list(&events)?;
            ensure!(
                events.len() >= 3
                    && events[0]["type"] == "system"
                    && events[0]["model"] == model
                    && events[events.len() - 2]["type"] == "assistant"
                    && events[1..events.len() - 1].iter().all(|e| {
                        (e["type"] == "assistant" && e["message"]["model"] == model)
                            || (e["type"] == "system"
                                && e["subtype"] == "retry"
                                && e.get("model").is_none_or(|m| m == model)
                                && e.get("message")
                                    .is_none_or(|m| m.get("model").is_none_or(|id| id == model)))
                    }),
                "Клиент не подтвердил выбранную модель. Укажите точное имя из событий CLI"
            );
        }
        report_usage(result, 1);
        answer = result["result"].as_str().map(str::to_owned);
    } else {
        let mut complete = false;
        for line in raw.lines().filter(|s| !s.trim().is_empty()) {
            let e = parse(line)?;
            ensure!(!complete, "{fail}");
            let item = &e["item"];
            match e["type"].as_str() {
                Some("thread.started" | "turn.started") => (),
                Some("item.completed" | "item.started") => match item["type"].as_str() {
                    Some("reasoning") => (),
                    Some("error") if item["severity"] == "warning" => (),
                    Some("agent_message") => {
                        if e["type"] == "item.completed" {
                            answer = Some(text(&item["text"])?.to_owned())
                        }
                    }
                    _ => bail!("{fail}"),
                },
                Some("turn.completed") => {
                    report_usage(&e, 1);
                    complete = true
                }
                _ => bail!("{fail}"),
            }
        }
        ensure!(complete, "{fail}");
    }
    answer
        .filter(|s| !s.trim().is_empty() && s.len() <= 128 * 1024)
        .context(fail)
}

pub fn report_usage(result: &V, calls: u64) {
    overview::provider_usage(result, calls);
}

pub fn request_timed(config: &V, messages: &V, object: bool, timeout: Duration) -> Result<String> {
    inference(
        config,
        messages,
        object,
        timeout.min(Duration::from_secs(360)),
        false,
        Output::Deadline,
        None,
    )
}

const DEVELOPMENT_IDLE: Duration = Duration::from_secs(120);

pub fn development_request(config: &V, messages: &V, project: Option<&Path>) -> Result<String> {
    if config["kind"] == "qwen-code" {
        let enabled =
            |key: &str| development_profile(config, &std::env::var(key).unwrap_or_default());
        // Qwen-compatible clients expand @file references even on stdin.
        // Keep the JSON intact without turning source text into includes.
        outbound::messages(messages)?;
        let mut input = messages.clone();
        for m in input.as_array_mut().context("Ожидался список сообщений")? {
            if m["role"] == "user" {
                m["content"] = V::String(text(&m["content"])?.replace('@', r"\u0040"));
            }
        }
        return inference(
            config,
            &input,
            true,
            DEVELOPMENT_IDLE,
            enabled("FABRIC_DEVELOPMENT_AUTO_EDIT"),
            if enabled("FABRIC_DEVELOPMENT_STREAM") {
                Output::Stream(progress::Stream::new(text(&config["model"])?))
            } else {
                Output::Buffered(None)
            },
            project,
        );
    }
    if config["client"].is_string() {
        return inference(
            config,
            messages,
            true,
            DEVELOPMENT_IDLE,
            false,
            Output::Codex {
                partial: Vec::new(),
                last: None,
            },
            None,
        );
    }
    development::emergency::check_process()?()?;
    provider::http_request(config, messages, true, false, DEVELOPMENT_IDLE)
}

fn development_profile(config: &V, profiles: &str) -> bool {
    config["kind"] == "qwen-code"
        && config["client"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && profiles.split(',').any(|name| name.trim() == id))
}

fn inference(
    config: &V,
    messages: &V,
    object: bool,
    timeout: Duration,
    auto_edit: bool,
    output: Output<'_>,
    project: Option<&Path>,
) -> Result<String> {
    let start = std::time::Instant::now();
    let stream = matches!(output, Output::Stream(_));
    let dir = tempfile::tempdir()?;
    outbound::messages(messages)?;
    let (mut cmd, c) = command(config, dir.path())?;
    let format = if object {
        "Return only JSON without markdown."
    } else {
        "Return only the requested text."
    };
    if c.kind == "codex" {
        cmd.args([
            "exec",
            "--oss",
            "--local-provider",
            "ollama",
            "--model",
            &c.model,
            "--ephemeral",
            "--ignore-user-config",
            "--skip-git-repo-check",
            "--no-subagents",
            "--sandbox",
            "read-only",
            "--web-search",
            "disabled",
            "--disable",
            "shell_tool",
            "--json",
            "-",
        ]);
    } else {
        if let Some(s) = &c.sandbox {
            cmd.args(["--sandbox", s]);
        }
        cmd.arg("--safe-mode");
        if let Some(dir) = project {
            // CLI directory lists accept commas as separators. A single
            // temporary snapshot must never open additional directories.
            ensure!(
                dir.is_absolute() && !dir.to_string_lossy().contains(','),
                "Некорректный каталог проекта"
            );
            cmd.arg("--include-directories").arg(dir);
        }
        // This preference never enables tools. The coordinator still owns
        // the index and independently validates every proposed edit.
        if auto_edit {
            cmd.args(["--approval-mode", "auto-edit"]);
        }
        if let Some(auth) = &c.auth_type {
            cmd.args(["--auth-type", auth]);
        } else {
            cmd.args(["--auth-type", "openai", "--openai-base-url", BASE]);
        }
        if stream {
            cmd.arg("--include-partial-messages");
        }
        let instruction = if stream {
            "Work only with the supplied JSON snapshot. Reply directly and concisely. Never call tools, read files or execute commands."
        } else {
            "Never call tools."
        };
        cmd.args([
            "--model",
            &c.model,
            "--max-tool-calls",
            "0",
            "--max-session-turns",
            "1",
            "--telemetry=false",
            "--system-prompt",
            &format!("{format} {instruction} /no_think"),
            "--output-format",
            if stream { "stream-json" } else { "json" },
            "-p",
            &format!("{format} /no_think"),
        ]);
    }
    // Anonymous files avoid pipe deadlocks, argv disclosure and inherited terminal input.
    let mut input = tempfile::tempfile_in(dir.path())?;
    for m in list(messages)? {
        writeln!(input, "{}:\n{}", text(&m["role"])?, text(&m["content"])?)?;
    }
    writeln!(input, "{format} Never use tools. /no_think")?;
    ensure!(
        input.stream_position()? <= 192 * 1024,
        "Запрос LLM слишком велик"
    );
    outbound::final_input(&mut input)?;
    let raw = execute(cmd, input, start, timeout, output)?;
    if stream {
        return Ok(raw);
    }
    answer(
        &c.kind,
        &raw,
        c.auth_type.as_ref().map(|_| c.model.as_str()),
    )
}

fn command(config: &V, dir: &Path) -> Result<(Command, Client)> {
    let mut r = registry()?;
    let id = text(&config["client"])?;
    let c = r.clients.remove(id).context("Неизвестный клиент")?;
    ensure!(c.describe(id)? == *config, "Профиль клиента изменился");
    let mut cmd = Command::new(&c.bin);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("CODEX_HOME", dir)
        .env("NO_COLOR", "1")
        .current_dir(dir);
    if c.auth_type.is_some() {
        // Only a trusted, explicitly configured native profile uses the logged-in CLI.
        // Never forward the parent environment or read credentials in Fabric.
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .context("Для авторизации CLI нужен домашний каталог")?;
        cmd.env("HOME", home).env("NODE_USE_SYSTEM_CA", "1");
    } else {
        cmd.env("OPENAI_API_KEY", "local").env("NO_PROXY", "*");
    }

    Ok((cmd, c))
}

pub fn project_run(
    config: &V,
    dir: &Path,
    args: &[String],
    payload: &V,
    limit: Duration,
) -> Result<String> {
    let start = std::time::Instant::now();
    let (mut cmd, c) = command(config, dir)?;
    ensure!(c.kind == "qwen-code", "Нужен профиль проекта");
    if let Some(s) = c.sandbox {
        cmd.args(["--sandbox", &s]);
    }
    if let Some(auth) = c.auth_type {
        cmd.args(["--auth-type", &auth]);
    } else {
        cmd.args(["--auth-type", "openai", "--openai-base-url", BASE]);
    }
    cmd.args([
        "--model",
        &c.model,
        "--approval-mode",
        "default",
        "--telemetry=false",
        "--output-format",
        "json",
    ])
    .args(args);
    let mut input = tempfile::tempfile()?;
    writeln!(input, "{payload}")?;
    outbound::final_input(&mut input)?;
    execute(cmd, input, start, limit, Output::Deadline)
}

#[derive(Debug)]
pub(crate) struct ClientRunFailure(pub String);
impl std::fmt::Display for ClientRunFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ClientRunFailure {}

#[derive(Debug)]
pub(crate) struct ClientDiagnostic(String);
impl std::fmt::Display for ClientDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ClientDiagnostic {}

fn execute(
    mut cmd: Command,
    mut input: fs::File,
    start: std::time::Instant,
    limit: Duration,
    mut mode: Output<'_>,
) -> Result<String> {
    let mut check_stop = development::activity::stop_check()?;
    check_stop()?;
    input.rewind()?;
    let (mut output, writer) = if !matches!(mode, Output::Deadline) {
        // Independent cursors let the reader follow an anonymous file
        // without moving the child's write position.
        let file = tempfile::NamedTempFile::new()?;
        (file.reopen()?, file.into_file())
    } else {
        let file = tempfile::tempfile()?;
        (file.try_clone()?, file)
    };
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    ensure!(start.elapsed() < limit, "Время вызова истекло");
    let mut errors = if matches!(&mode, Output::Stream(s) if s.is_native()) {
        Some(tempfile::tempfile()?)
    } else {
        None
    };
    let mut child = cmd
        .stdin(input)
        .stdout(writer)
        .stderr(match &errors {
            Some(file) => Stdio::from(file.try_clone()?),
            None => Stdio::null(),
        })
        .spawn()
        .context("Не удалось запустить клиент")?;
    if matches!(mode, Output::Buffered(_))
        || matches!(&mode, Output::Stream(s) if !s.is_native())
    {
        development::activity::report(development::activity::Phase::Waiting);
    }
    const MAX: u64 = 2 * 1024 * 1024;
    loop {
        let status = child.try_wait()?;
        let elapsed = start.elapsed();
        let check = (|| -> Result<()> {
            if !matches!(mode, Output::Stream(_)) {
                ensure!(
                    output.metadata()?.len() <= MAX,
                    "Ответ клиента превысил 2 МиБ"
                );
            }
            mode.poll(&mut output, elapsed, limit, status.is_some())?;
            check_stop()
        })();
        if let Some(status) = status {
            // A local guard is not a transport failure eligible for a blind retry.
            if !status.success() && !check.as_ref().is_err_and(developer::local_stop) {
                let reason = check.as_ref().err().and_then(|e| e.downcast_ref::<ClientDiagnostic>())
                    .map(ToString::to_string)
                    .or_else(|| {
                        use std::io::Read;
                        let file = errors.as_mut()?;
                        let mut buf = [0; 4096];
                        file.seek(std::io::SeekFrom::End(-(file.metadata().ok()?.len().min(4096) as i64))).ok()?;
                        let n = file.read(&mut buf).ok()?;
                        developer::failure_reason(&json!({"message":String::from_utf8_lossy(&buf[..n])})).map(str::to_owned)
                    });
                let exit = status.code().map(|n| format!("код выхода {n}")).unwrap_or_else(|| status.to_string());
                let message = format!("{} · {exit}", reason.as_deref().unwrap_or("Клиент завершился с ошибкой"));
                return Err(anyhow!(ClientRunFailure(message.clone())).context(ClientDiagnostic(message)));
            }
            check?;
            break;
        }
        if let Err(error) = check {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if let Output::Stream(s) = mode {
        return s.finish();
    }
    output.rewind()?;

    read_limited(output, MAX as usize)
}

// Pin the actual entry point, including local launchers that have no --version.
pub fn installation(id: &str) -> Result<V> {
    use sha2::{Digest, Sha256};
    let r = registry()?;
    let c = r.clients.get(id).context("Нужен профиль CLI")?;
    let mut file = fs::File::open(&c.bin)?;
    ensure!(file.metadata()?.is_file(), "Нет файла клиента");
    let mut sha = Sha256::new();
    std::io::copy(&mut file, &mut sha)?;
    Ok(
        json!({"profile":c.describe(id)?,"entry_sha256":format!("{:x}",sha.finalize()),
        "project_dir":project(id)?.0, "sandbox":c.sandbox}),
    )
}

pub fn project(id: &str) -> Result<(String, bool, bool)> {
    let mut r = registry()?;
    let c = r
        .clients
        .remove(id)
        .context("Для экспорта выберите профиль CLI")?;
    let codex = c.kind == "codex";
    let project = c.project_dir.unwrap_or_else(|| {
        if codex {
            ".codex".into()
        } else {
            ".qwen".into()
        }
    });
    Ok((project, codex, c.teams))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn owner_stop_interrupts_only_the_active_job_and_prevents_relaunch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("fabric.db");
        let db = Connection::open(&path)?;
        db.execute_batch("CREATE TABLE dev_jobs(id TEXT PRIMARY KEY, state TEXT);
            INSERT INTO dev_jobs VALUES ('a','running'), ('b','running');")?;
        let run = |job: &str, script: &str| {
            development::activity::track_lead(path.clone(), job, || {
                let mut cmd = Command::new("/bin/sh");
                cmd.current_dir(dir.path()).args(["-c", script]);
                execute(cmd, tempfile::tempfile()?, std::time::Instant::now(),
                    Duration::from_secs(8), Output::Deadline)
            })
        };
        std::thread::scope(|scope| -> Result<()> {
            let client = scope.spawn(|| run("a", "touch started; sleep 20"));
            let start = std::time::Instant::now();
            while !dir.path().join("started").exists() {
                ensure!(start.elapsed() < Duration::from_secs(3), "client did not start");
                std::thread::sleep(Duration::from_millis(20));
            }
            db.execute("UPDATE dev_jobs SET state='stopped' WHERE id='a'", [])?;
            let error = client.join().unwrap().unwrap_err();
            assert!(error.to_string().contains("Остановлено владельцем"));
            assert!(start.elapsed() < Duration::from_secs(5));
            Ok(())
        })?;
        assert!(run("a", "touch relaunched").is_err());
        assert!(!dir.path().join("relaunched").exists());
        assert_eq!(run("b", "printf ok")?, "ok");
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn client_exit_reports_only_category_and_status() -> Result<()> {
        let setup = developer::Setup::standard("developer");
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "echo 'fetch failed at private-url' >&2; exit 17"]);
        let error = execute(
            cmd,
            tempfile::tempfile()?,
            std::time::Instant::now(),
            Duration::from_secs(5),
            Output::Stream(progress::Stream::developer("m", &setup, Path::new("/work"))),
        ).unwrap_err();
        assert!(error.is::<ClientRunFailure>());
        assert!(error.is::<ClientDiagnostic>());
        assert_eq!(error.to_string(), "Ошибка соединения · код выхода 17");
        Ok(())
    }

    #[test]
    fn native_account_requires_consistent_model_metadata() {
        let answer_for = |events: V| answer("qwen-code", &events.to_string(), Some("chosen"));
        let system = json!({"type":"system","model":"chosen"});
        let reply = json!({"type":"assistant","message":{"model":"chosen"}});
        let result = json!({"type":"result","subtype":"success","result":"ok","is_error":false,"stats":{"tools":{"totalCalls":0}}});
        assert_eq!(answer_for(json!([system, reply, result])).unwrap(), "ok");
        let retry = json!({"type":"system","subtype":"retry"});
        assert_eq!(
            answer_for(json!([system, retry, reply, result])).unwrap(),
            "ok"
        );
        assert!(answer_for(json!([system, retry, result])).is_err());
        assert!(
            answer_for(
                json!([system,{"type":"system","subtype":"retry","model":"other"},reply,result])
            )
            .is_err()
        );
        assert!(answer_for(json!([system, result])).is_err());
        assert!(answer_for(json!([system,reply,{"type":"tool"},result])).is_err());
        assert!(answer_for(json!([reply, result])).is_err());
        assert!(
            answer_for(
                json!([system,reply,{"type":"assistant","message":{"model":"other"}},result])
            )
            .is_err()
        );
        assert!(answer_for(json!([{"type":"system","model":"other"},reply,result])).is_err());
    }
    #[test]
    fn auto_edit_is_scoped_to_named_development_clients() {
        let client = json!({"kind":"qwen-code","client":"work"});
        assert!(development_profile(&client, "one, work"));
        for profiles in ["", "*", "work-extra", "other"] {
            assert!(!development_profile(&client, profiles));
        }
        assert!(!development_profile(
            &json!({"kind":"codex","client":"work"}),
            "work"
        ));
        assert!(!development_profile(&V::Null, "work"));
    }
    #[test]
    fn reject_tools_and_incomplete_turns() {
        let message = r#"{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}"#;
        assert!(answer("codex", message, None).is_err());
        let tool = r#"{"type":"item.started","item":{"type":"command_execution"}}"#;
        assert!(
            answer(
                "codex",
                &format!("{tool}\n{message}\n{{\"type\":\"turn.completed\"}}"),
                None
            )
            .is_err()
        );
        assert!(answer("qwen-code",r#"[{"type":"result","subtype":"success","result":"ok","is_error":false,"stats":{"tools":{"totalCalls":1}}}]"#, None).is_err());
    }
}
