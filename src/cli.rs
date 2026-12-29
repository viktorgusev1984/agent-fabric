use super::*;
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Локальная фабрика агентов")]
struct Cli {
    #[arg(long, env = "FABRIC_HOME", default_value = ".fabric", global = true)]
    home: PathBuf,
    #[command(subcommand)]
    command: Command,
}
#[derive(Args)]
struct Options {
    #[arg(long,default_value="auto",value_parser=["auto","ask"])]
    mode: String,
    #[arg(long)]
    header: Option<String>,
    #[arg(long)]
    key: Option<String>,
}
#[derive(Args)]
struct RunOptions {
    /// Разрешить вызовы закреплённых инструментов MCP на этот запуск
    #[arg(long)]
    allow_tools: bool,
    #[arg(long)]
    send: bool,
    /// Дополнительно отправить все входы и результат модели для смысловой проверки
    #[arg(long, requires = "send")]
    semantic: bool,
    /// Файл с дополнительными требованиями для проверки
    #[arg(long, requires = "semantic")]
    requirements: Option<PathBuf>,
}
impl RunOptions {
    fn body(self, mut data: V) -> Result<V> {
        data["send"] = self.send.into();
        data["allow_tools"] = self.allow_tools.into();
        data["semantic"] = self.semantic.into();
        if let Some(path) = self.requirements {
            data["requirements"] = read_limited(fs::File::open(path)?, 8192)?.into();
        }
        Ok(data)
    }
}
#[derive(Subcommand)]
enum Command {
    /// Проверить локальную установку, команду или роль без запуска и записи
    Doctor {
        #[arg(long, visible_alias="factory")]
        team: Option<String>,
        #[arg(long, conflicts_with="team")]
        agent: Option<String>,
        #[arg(long, requires="team")]
        project: Option<String>,
        #[arg(long, requires="team")]
        role: Option<String>,
    },
    /// Сравнить черновик с активной версией без публикации и доставки
    Experiment {
        candidate: String,
        suite: PathBuf,
        #[arg(long)]
        challenge: Option<PathBuf>,
        #[arg(long)]
        client: String,
        #[arg(long, default_value="skill", value_parser=["skill","agent","team"])]
        mode: String,
        #[arg(long, default_value_t = 320)]
        steps: usize,
        #[arg(long, default_value_t = 0)]
        model_calls: usize,
        #[arg(long)]
        send: bool,
    },
    /// Вывести манифест или воспроизвести проект активной версии
    Extension {
        id: String,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Сравнить новое правило с отложенными решениями владельца
    ShadowRule {
        id: String,
        #[arg(long)]
        propose: bool,
    },
    /// Идентификатор этой фабрики и история обмена
    FactoryId,
    /// Передать описание активного плана одной фабрике
    SharePlan {
        id: String,
        #[arg(long)]
        to: String,
    },
    /// Создать локальный черновик по разрешённому пакету и своему примеру
    ReceivePlan {
        file: PathBuf,
        example: PathBuf,
        #[arg(long)]
        sha256: String,
        #[arg(long)]
        client: Option<String>,
    },
    /// Выдать закрытый пакет шага на ограниченный срок
    LeaseStep {
        id: String,
        device: String,
        #[arg(long, default_value_t = 300)]
        seconds: u32,
    },
    /// Вычислить автономный шаг по закрытому пакету
    WorkStep {
        file: PathBuf,
        device: String,
    },
    /// Вернуть результат и возобновить цель
    ReturnStep {
        file: PathBuf,
        #[arg(long)]
        corrected: bool,
    },
    /// Версии, преобразования, потребители и происхождение по ID запуска или SHA-256 файла
    FactoryMap {
        artifact: Option<String>,
    },
    /// Локальный HTTP-сервер и исполнитель
    Serve {
        #[arg(long, default_value_t = 8765)]
        port: u16,
        #[arg(long)]
        demo: bool,
    },
    /// MCP по stdio
    Mcp {
        /// Чат фабрики разработки с правом запуска и слияния в GitHub
        #[arg(long, conflicts_with = "goal")]
        development: bool,
        /// Разрешить только просмотр и предложения для одной цели
        #[arg(long)]
        goal: Option<String>,
        /// Делегировать клиенту остановку этой цели
        #[arg(long, requires = "goal")]
        allow_stop: bool,
    },
    /// Остановить выполнение цели на границе действия
    StopGoal {
        id: String,
    },
    /// Предложить выбор без исполнения или выдачи разрешений
    SuggestGoal {
        id: String,
        question: String,
        choice: String,
        #[arg(long)]
        always: bool,
    },
    /// Решение владельца о правиле будущих запусков
    ReviewGoal {
        id: String,
        proposal: String,
        #[arg(value_parser=["approve","reject","rollback"])]
        action: String,
        #[arg(long)]
        proof: Option<String>,
    },
    /// Проверить активные правила прежнего выпуска на встроенных примерах
    Migrate,
    /// Квота локальной диагностики в простое
    FactoryDiagnostics {
        #[arg(value_parser=["status","quota","pause","resume"])]
        action: String,
        amount: Option<u32>,
    },
    /// Сохранить опыт одной ранее слитой задачи в памяти проекта
    FactoryMemory {
        job: String,
    },
    /// Управление версиями правил распределения работы в проекте
    FactoryLearning {
        job: String,
        #[arg(value_parser=["status","evaluate","activate","rollback","pause","resume"])]
        action: String,
        target: Option<usize>,
        #[arg(long)]
        rev: Option<usize>,
    },
    State,
    Drain,
    Capture {
        id: String,
    },
    Build {
        task: PathBuf,
        sample: PathBuf,
    },
    Learn {
        session: PathBuf,
        #[arg(long)]
        turns: Option<String>,
        #[arg(long)]
        sample: Option<PathBuf>,
        #[arg(long)]
        apply: Option<String>,
    },
    Run {
        file: PathBuf,
        #[command(flatten)]
        opts: Options,
    },
    Gitlab {
        #[arg(long)]
        url: String,
        #[arg(long)]
        group: String,
        #[arg(long)]
        bot: Vec<u64>,
        #[arg(long)]
        period: Option<String>,
        #[command(flatten)]
        opts: Options,
    },
    Decide {
        id: String,
        #[arg(value_parser=["once","always","stop"])]
        action: String,
    },
    Replay {
        id: String,
    },
    Retry {
        id: String,
    },
    /// Просмотреть запрос, импортировать готовый план или отправить фрагмент модели
    Generate {
        name: String,
        session: PathBuf,
        #[arg(long)]
        turns: Option<String>,
        #[arg(long)]
        client: Option<String>,
        #[arg(long)]
        include_replies: bool,
        /// Отдельно передать модели план и реплики владельца для сверки
        #[arg(long)]
        audit: bool,
        /// Включить разрешённые MCP из сессии и сверку плана
        #[arg(long)]
        mcp: bool,
        /// Разрешить выбранному CLI определять действия при запуске. Включает сверку
        #[arg(long)]
        autonomous: bool,
        /// Передать исполнение доверенному проекту CLI с его MCP и навыками
        #[arg(long,conflicts_with_all=["mcp","autonomous"])]
        native: bool,
        /// Создать отдельный навык и настройки даже при наличии готового проекта
        #[arg(long, requires = "native")]
        prepare: bool,
        /// Запросить независимую проверку через Agent Teams
        #[arg(long, requires = "native")]
        team: bool,
        /// Отправить запрос с указанным в предпросмотре лимитом попыток
        #[arg(long, conflicts_with = "response")]
        send: bool,
        #[arg(long)]
        response: Option<PathBuf>,
    },
    /// Показать доступные локальные профили
    Clients,
    /// Экспортировать активную версию в новый проект выбранного CLI
    Export {
        id: String,
        #[arg(long)]
        client: String,
        #[arg(long)]
        out: PathBuf,
        #[arg(long,default_value="skill",value_parser=["skill","agent","team"])]
        mode: String,
    },
    Agents {
        id: Option<String>,
    },
    Trial {
        id: String,
        input: Option<PathBuf>,
        #[command(flatten)]
        options: RunOptions,
    },
    /// Проверить на независимом наборе. При расхождениях код выхода 2
    Verify {
        id: String,
        suite: PathBuf,
        #[command(flatten)]
        options: RunOptions,
        #[arg(long, default_value_t = 0)]
        repairs: u8,
    },
    /// Вернуть проверенную ранее активную версию
    Rollback {
        id: String,
        #[arg(long)]
        base: i64,
        #[arg(long)]
        approve: String,
        #[arg(long)]
        review: bool,
    },
    Publish {
        #[arg(long)]
        review: bool,
        id: String,
        #[arg(long)]
        approve: String,
    },
    /// Продолжить прерванную цель или сверить неподтверждённую доставку
    RecoverGoal {
        id: String,
        #[arg(long, conflicts_with = "send")]
        target: Option<String>,
        #[arg(long)]
        send: bool,
    },
    Goal {
        file: PathBuf,
        /// Уникальный ключ события в пределах агента
        #[arg(long, conflicts_with = "resume")]
        key: Option<String>,
        /// Только поставить в очередь для serve или drain
        #[arg(long)]
        queue: bool,
        #[arg(long)]
        send: bool,
        #[arg(long, requires_all=["choice","token"])]
        resume: Option<String>,
        #[arg(long, requires = "resume")]
        choice: Option<String>,
        #[arg(long, requires = "resume")]
        token: Option<String>,
    },
    /// Зарегистрировать расписание или подписку на версию артефакта
    AddTrigger {
        file: PathBuf,
        /// Разрешить фоновый выбор источника через закреплённый профиль CLI
        #[arg(long)]
        allow_choice: bool,
        /// Разрешить передачу данных шагов профилю опубликованного плана
        #[arg(long, value_name = "CLIENT")]
        allow_steps: Option<String>,
    },
    /// Список триггеров или журнал одного триггера
    Triggers {
        id: Option<String>,
    },
    PauseTrigger {
        id: String,
    },
    ResumeTrigger {
        id: String,
    },
    /// Опубликовать новую версию локального снимка
    PublishArtifact {
        file: PathBuf,
    },
    /// Ответить на вопрос сохранённой цели триггера
    AnswerGoal {
        id: String,
        #[arg(long)]
        token: String,
        #[arg(long)]
        choice: String,
    },
    Goals {
        id: Option<String>,
    },
    Invoke {
        name: String,
        input: PathBuf,
        #[command(flatten)]
        options: RunOptions,
        #[arg(long)]
        expected: Option<String>,
    },
}
fn read(path: PathBuf) -> Result<String> {
    read_limited(fs::File::open(path)?, LIMIT)
}
fn input(path: PathBuf) -> Result<V> {
    parse(&read(path)?)
}
fn submit(f: &Factory, p: V, opts: Options, v: i64) -> Result<String> {
    let key = opts
        .key
        .filter(|s| !s.is_empty())
        .map(|s| format!("cli:{s}"));
    f.enqueue(
        &p,
        &opts.mode,
        opts.header.as_deref(),
        key.as_deref(),
        Some(v),
    )
}
// Concurrent first launches may race when SQLite switches to WAL. Retry
// only initialization on SQLITE_BUSY, before dispatching any user command.
fn open_factory(home: PathBuf) -> Result<Factory> {
    let start = std::time::Instant::now();
    for delay in [10, 25, 50, 100, 200] {
        match Factory::open(home.clone()) {
            Err(e)
                if start.elapsed() < Duration::from_secs(1)
                    && e.downcast_ref::<rusqlite::Error>()
                        .and_then(|e| e.sqlite_error_code())
                        == Some(rusqlite::ErrorCode::DatabaseBusy) =>
            {
                std::thread::sleep(Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    Factory::open(home)
}

pub fn run() -> Result<i32> {
    use Command::*;
    let cli = Cli::parse();
    // Factory::open initializes a database, even for an empty home.
    if let Doctor { team, agent, project, role } = &cli.command {
        let mut args = json!({"team":team,"agent":agent,"project":project,"role":role});
        args.as_object_mut().unwrap().retain(|_, value| !value.is_null());
        let report = development::doctor::inspect(&cli.home, &args)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(if report["local_ok"] == true { 0 } else { 1 });
    }
    let f = open_factory(cli.home)?;
    let version = || engine::active(&f.db()?);
    let catalog = |action: &str, id: &str, b: V| catalog::handle(&f, action, id, &b);
    let mut code = 0;
    let mut finish = |id: String| -> Result<V> {
        let r = f.process(&id, true)?;
        if r["status"] != "done" {
            code = 2
        }
        Ok(r)
    };
    let result = match cli.command {
        Doctor { .. } => unreachable!(),
        Experiment {
            candidate,
            suite,
            challenge,
            client,
            mode,
            steps,
            model_calls,
            send,
        } => {
            let opts = lab::Options {
                client,
                mode,
                steps,
                model_calls,
                send,
            };
            let report = lab::experiment(
                &f,
                &candidate,
                input(suite)?,
                challenge.map(input).transpose()?,
                opts,
            )?;
            if report["eligible"] != true {
                code = 2
            }
            report
        }
        Extension { id, out } => lab::extension(&f, &id, out)?,
        ShadowRule { id, propose } => goals::experience::shadow(&f, &id, propose)?,
        FactoryId => {
            json!({"id":exchange::identity(&f.db()?)?,"transfers":exchange::peers(&f.db()?)?})
        }
        SharePlan { id, to } => exchange::share(&f, &id, &to)?,
        ReceivePlan {
            file,
            example,
            sha256,
            client,
        } => exchange::receive(
            &f,
            input(file)?,
            &sha256,
            input(example)?,
            client.as_deref(),
        )?,
        LeaseStep {
            id,
            device,
            seconds,
        } => goals::device::lease(&f, &id, &device, seconds)?,
        WorkStep { file, device } => goals::device::work(&input(file)?, &device)?,
        ReturnStep { file, corrected } => goals::device::submit(&f, &input(file)?, corrected)?,
        FactoryMap { artifact } => overview::map(&f, artifact.as_deref())?,
        Serve { port, demo } => {
            server::serve(f, port, demo)?;
            return Ok(0);
        }
        StopGoal { id } => goals::stop(&f, &id, "owner")?,
        SuggestGoal {
            id,
            question,
            choice,
            always,
        } => goals::suggest(
            &f,
            &id,
            &json!({"question":question,"choice":choice,"kind":if always{"always"}else{"once"}}),
            "owner",
        )?,
        ReviewGoal {
            id,
            proposal,
            action,
            proof,
        } => goals::review(
            &f,
            &id,
            &json!({"proposal":proposal,"action":action,"proof":proof}),
        )?,
        Mcp {
            goal,
            allow_stop,
            development,
        } => {
            mcp::serve(&f, goal.as_deref(), allow_stop, development)?;
            return Ok(0);
        }
        Drain => {
            let worker = f.worker()?;
            worker.drain()?;
            while goals::tick(&f)? {}
            return Ok(0);
        }
        State => f.state()?,
        Capture { id } => f.capture(&id)?,
        FactoryMemory { job } => development::project_memory::remember(&f, &job)?,
        FactoryLearning {
            job,
            action,
            target,
            rev,
        } => development::learning::control(&f, &job, &action, target, rev)?,
        FactoryDiagnostics { action, amount } => development::diagnostics(&f, &action, amount)?,
        Migrate => json!({"version":f.migrate()?}),
        Build { task, sample } => {
            let base = version()?;
            let mut m = releases::compile(&input(task)?, &input(sample)?)?;
            m["version"] = f
                .revise(base, &m, "Проверена запись задачи владельца")?
                .into();
            m
        }
        Learn {
            session,
            turns,
            sample,
            apply,
        } => learning::learn(
            &f,
            &read(session)?,
            turns.as_deref(),
            sample.map(input).transpose()?.as_ref(),
            apply.as_deref(),
        )?,
        Run { file, opts } => {
            let base = version()?;
            finish(submit(&f, input(file)?, opts, base)?)?
        }
        Gitlab {
            url,
            group,
            period,
            bot,
            mut opts,
        } => {
            let base = version()?;
            let week = period.unwrap_or_else(|| {
                (Utc::now() - chrono::Duration::days(7))
                    .format("%G-W%V")
                    .to_string()
            });
            let p = gitlab::fetch(&url, &group, &week, bot)?;
            opts.key
                .get_or_insert_with(|| hash(&json!([url, group, week, base])));
            finish(submit(&f, p, opts, base)?)?
        }
        Decide { id, action } => {
            f.decide(&id, &action)?;
            finish(id)?
        }
        Replay { id } => finish(f.replay(&id)?)?,
        Retry { id } => {
            f.retry(&id)?;
            finish(id)?
        }
        Generate {
            name,
            session,
            turns,
            include_replies,
            audit,
            mcp,
            autonomous,
            native,
            prepare,
            team,
            client,
            send,
            response,
        } => {
            let mut body = json!({"native":native,"prepare":prepare,"team":team,"autonomous":autonomous,"mcp":mcp,"audit":audit,"name":name,"session":session::generation_input(session,include_replies)?,"turns":turns,"replies":include_replies,"send":send,"response":response.map(read).transpose()?});
            if let Some(id) = client {
                body["client"] = id.into()
            }
            let review = catalog::handle(&f, "preview", "", &body)?;
            if send || !body["response"].is_null() {
                body["fingerprint"] = review["fingerprint"].clone();
                catalog("draft", "", body)?
            } else {
                review
            }
        }
        Export {
            id,
            client,
            out,
            mode,
        } => package::export(&catalog("show", &id, V::Null)?, &client, &out, &mode)?,
        Clients => harness::clients()?,
        Agents { id: Some(id) } => catalog("show", &id, V::Null)?,
        Agents { id: None } => catalog("list", "", V::Null)?,
        Trial {
            id,
            input: file,
            options,
        } => catalog(
            "trial",
            &id,
            options
                .body(json!({"inputs":file.map(|p|provider::object(&read(p)?)).transpose()?}))?,
        )?,
        Verify {
            id,
            suite,
            options,
            repairs,
        } => {
            let report = catalog(
                "verify",
                &id,
                options.body(json!({"suite":input(suite)?,"repairs":repairs}))?,
            )?;
            if report["approval"].is_null() {
                code = 2;
            }
            report
        }
        Rollback {
            id,
            base,
            approve,
            review,
        } => catalog(
            "rollback",
            &id,
            json!({"base":base,"approval":approve,"review":review}),
        )?,
        Publish {
            id,
            approve,
            review,
        } => catalog("publish", &id, json!({"approval":approve,"review":review}))?,
        AddTrigger {
            file,
            allow_choice,
            allow_steps,
        } => goals::triggers::create(&f, &input(file)?, allow_choice, allow_steps.as_deref())?,
        Triggers { id } => goals::triggers::show(&f, id.as_deref())?,
        PauseTrigger { id } => goals::triggers::pause(&f, &id, true)?,
        ResumeTrigger { id } => goals::triggers::pause(&f, &id, false)?,
        PublishArtifact { file } => goals::triggers::publish(&f, &input(file)?)?,
        AnswerGoal { id, token, choice } => {
            let r = goals::triggers::answer(&f, &id, &json!({"token":token,"choice":choice}))?;
            if r["status"] != "succeeded" {
                code = 2
            }
            r
        }
        Goals { id } => goals::history(&f, id.as_deref())?,
        RecoverGoal { id, send, target } => {
            let r = goals::recover(&f, &id, send, target.as_deref())?;
            if r["status"] != "succeeded" {
                code = 2
            }
            r
        }
        Goal {
            file,
            send,
            key,
            queue,
            resume,
            choice,
            token,
        } => {
            let r = goals::start(
                &f,
                &json!({"goal":input(file)?,"send":send,"resume":resume,"choice":choice,"token":token,"queue":queue}),
                key.as_deref(),
            )?;
            if r["status"] != "succeeded" && !(queue && r["status"] == "queued") {
                code = 2
            }
            r
        }
        Invoke {
            name,
            input: file,
            options,
            expected,
        } => catalog(
            "invoke",
            "",
            options.body(
                json!({"name":name,"inputs":provider::object(&read(file)?)?,"expected":expected}),
            )?,
        )?,
    };
    if result.get("semantic").is_some() && result["semantic"]["verdict"] != "supported" {
        code = 2;
    }
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(code)
}
