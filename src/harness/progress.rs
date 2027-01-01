use super::*;
use crate::development::activity::{self, Phase};
use std::io::Read;

const FAIL: &str = "Неполный поток клиента или вызов инструментов";
// A single token can occupy an entire JSON envelope. Bound wire bytes
// separately from the answer and never retain the full transcript in memory.
const MAX_WIRE: u64 = 32 * 1024 * 1024;

fn measured_result(e: &V) -> bool {
    let measured = |source: &V, keys: &[&str]| {
        keys.iter().any(|k| source[*k].as_u64().is_some_and(|n| n > 0))
    };
    e["type"] == "result"
        && e["parent_tool_use_id"].is_null()
        && (measured(
            &e["usage"],
            &["input_tokens", "output_tokens", "total_tokens", "prompt_tokens", "completion_tokens"],
        ) || e["stats"]["models"].as_object().is_some_and(|models| {
            models.values().any(|model| measured(&model["tokens"], &["prompt", "candidates", "total"]))
        }))
}

fn check_idle(last: Option<Duration>, now: Duration, idle: Duration) -> Result<()> {
    if now.saturating_sub(last.unwrap_or_default()) >= idle {
        let reason = if last.is_some() {
            "Нет прогресса генерации"
        } else {
            "Нет первого вывода клиента"
        };
        bail!(ClientRunFailure(format!("{reason} ({} с)", idle.as_secs())))
    }
    Ok(())
}

// Project commands and explicitly timed requests keep their caller's deadline.
// Only development agents use an inactivity timer.
pub(super) enum Output<'a> {
    Deadline,
    Buffered(Option<Duration>),
    Codex {
        partial: Vec<u8>,
        last: Option<Duration>,
    },
    Stream(Stream<'a>),
}

impl Output<'_> {
    pub fn poll(
        &mut self,
        file: &mut fs::File,
        now: Duration,
        limit: Duration,
        done: bool,
    ) -> Result<()> {
        // Drain pending output first, including a final frame at the boundary.
        let last = match self {
            Self::Deadline => {
                if !done && now >= limit {
                    bail!(ClientRunFailure(format!(
                        "Истекло время ответа клиента ({} с)",
                        limit.as_secs()
                    )))
                }
                return Ok(());
            }
            Self::Stream(s) => {
                s.poll(file, now, done)?;
                s.last
            }
            Self::Codex { partial, last } => {
                let remaining = file
                    .metadata()?
                    .len()
                    .saturating_sub(file.stream_position()?);
                if remaining > 0 {
                    file.take(remaining).read_to_end(partial)?;
                    if let Some(end) = partial.iter().rposition(|b| *b == b'\n') {
                        for line in partial[..=end].split(|b| *b == b'\n') {
                            if line.iter().all(u8::is_ascii_whitespace) {
                                continue;
                            }
                            let e: V = serde_json::from_slice(line).ok().context(FAIL)?;
                            if e["type"] == "item.completed"
                                && matches!(
                                    e["item"]["type"].as_str(),
                                    Some("reasoning" | "agent_message")
                                )
                                && e["item"]["text"]
                                    .as_str()
                                    .is_some_and(|s| !s.trim().is_empty())
                            {
                                *last = Some(now);
                            }
                        }
                        partial.drain(..=end);
                    }
                }
                *last
            }
            Self::Buffered(last) => {
                let remaining = file
                    .metadata()?
                    .len()
                    .saturating_sub(file.stream_position()?);
                let mut pending = file.take(remaining);
                let mut buf = [0; 8192];
                loop {
                    let n = pending.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    if buf[..n].iter().any(|b| !b.is_ascii_whitespace()) {
                        *last = Some(now);
                    }
                }
                *last
            }
        };
        if !done {
            check_idle(last, now, limit)?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Stream<'a> {
    model: &'a str,
    native: Option<developer::Parser>,
    offset: u64,
    partial: Vec<u8>,
    last: Option<Duration>,
    conversation: Option<&'a developer::Conversation>,
    previous: Option<developer::TurnUsage>,
    initialized: bool,
    started: bool,
    block: Option<(&'static str, u64)>,
    closed: Option<(&'static str, u64)>,
    continuing: bool,
    live: Option<Phase>,
    assistant: bool,
    stopped: bool,
    result: Option<V>,
}

impl<'a> Stream<'a> {
    pub fn is_native(&self) -> bool {
        self.native.is_some()
    }

    fn signal(&mut self, phase: Phase) {
        if self.live.replace(phase) != Some(phase) {
            activity::report(phase);
        }
    }

    pub fn developer(model: &'a str, setup: &developer::Setup, dir: &Path) -> Self {
        Self {
            native: Some(developer::Parser::new(setup, dir)),
            ..Self::new(model)
        }
    }

    pub(super) fn bind(mut self, conversation: &'a developer::Conversation) -> Self {
        self.conversation = Some(conversation);
        // A stopped process may never send its total. Never carry a stale
        // baseline across that gap, even if a later invocation succeeds.
        self.previous = conversation.aggregate.take();
        if let Some(parser) = &mut self.native {
            parser.session.resumed = conversation.resumed;
            parser.previous_read = conversation.resumed && conversation.read;
        }
        self
    }

    pub fn new(model: &'a str) -> Self {
        Self {
            model,
            ..Default::default()
        }
    }

    pub fn poll(&mut self, file: &mut fs::File, now: Duration, done: bool) -> Result<()> {
        let size = file.metadata()?.len();
        ensure!(
            (self.offset..=MAX_WIRE).contains(&size),
            "Превышен лимит потока клиента"
        );
        self.offset += file
            .take(size - self.offset)
            .read_to_end(&mut self.partial)? as u64;
        let mut start = 0;
        while start < self.partial.len() {
            let tail = &self.partial[start..];
            let end = match tail.iter().position(|b| *b == b'\n') {
                Some(pos) => pos,
                None if done => tail.len(),
                None => break,
            };
            let line = &tail[..end];
            start += end + usize::from(end < tail.len());
            if !line.iter().all(u8::is_ascii_whitespace) {
                let event = serde_json::from_slice(line).ok().context(FAIL)?;
                let measured = measured_result(&event);
                if let Err(error) = self.event(event, now) {
                    if developer::local_stop(&error) && !measured {
                        self.report_stopped_usage(&self.partial[start..]);
                    }
                    return Err(error);
                }
            }
        }
        self.partial.drain(..start);
        // A client can exit without a result after the final batch. Do not
        // infer a limit just from a nonzero exit or the last allowed tool.
        if done && self.result.is_none()
            && self.native.as_ref().is_some_and(developer::Parser::turns_exhausted)
        {
            self.report_stopped_usage(&[]);
            bail!(developer::SessionLimit::Turns);
        }
        Ok(())
    }

    // The local guard can reject a tool request before parsing the CLI's
    // final result in the same read. Use only its counters. Do not execute
    // another turn, accept an answer, or wait for more output at the cap.
    fn report_stopped_usage(&self, tail: &[u8]) {
        let terminal = tail
            .split(|&b| b == b'\n')
            .rfind(|line| !line.iter().all(u8::is_ascii_whitespace))
            .and_then(|line| serde_json::from_slice::<V>(line).ok())
            .filter(|e| {
                measured_result(e)
                    && e.get("model").is_none_or(|m| m == self.model)
            });
        if let Some(result) = terminal {
            self.report_terminal(&result);
        } else if let Some(parser) = &self.native {
            parser.report_complete_usage();
        }
    }

    fn report_terminal(&self, result: &V) {
        if let (Some(c), Some(parser)) = (self.conversation, &self.native) {
            let total = developer::TurnUsage::sample(0, &result["usage"]);
            let delta = total.as_ref().zip(self.previous.as_ref())
                .and_then(|(now, old)| now.delta(old, &parser.usage));
            c.aggregate.set(total);
            if c.resumed {
                if let Some(delta) = delta {
                    report_usage(&delta, 1);
                } else {
                    parser.report_complete_usage();
                }
                return;
            }
        }
        report_usage(result, 1);
    }

    fn event(&mut self, e: V, now: Duration) -> Result<()> {
        ensure!(
            self.result.is_none()
                && e.get("model").is_none_or(|m| m == self.model)
                && e["message"].get("model").is_none_or(|m| m == self.model),
            "{FAIL}"
        );
        if !self.initialized {
            ensure!(
                e["type"] == "system" && e["subtype"] == "init" && e["model"] == self.model,
                "{FAIL}"
            );
            if let Some(c) = self.conversation {
                ensure!(e["session_id"] == c.id.as_str(), "Клиент не подтвердил назначенный сеанс Nessy");
            }
            self.initialized = true;
            if let Some(parser) = &mut self.native {
                parser.init(&e)?;
                self.last = Some(now);
            }
            return Ok(());
        }
        if let Some(parser) = &mut self.native {
            let progress = matches!(e["type"].as_str(), Some("assistant" | "user" | "result"))
                || (e["type"] == "stream_event"
                    && ["thinking", "text", "partial_json"].iter().any(|k| {
                        e["event"]["delta"][*k]
                            .as_str()
                            .is_some_and(|s| !s.is_empty())
                    }));
            // A rejected terminal frame can still report billable work. Nessy
            // also emits zero placeholders on errors without provider usage.
            let accepted = parser.event(&e, self.model).inspect_err(|_| {
                if measured_result(&e) {
                    self.report_terminal(&e);
                }
            })?;
            if accepted {
                self.result = Some(e);
            }
            if progress {
                self.last = Some(now);
            }
            return Ok(());
        }
        match e["type"].as_str() {
            Some("system") if e["subtype"] == "retry" => {
                let info = &e["data"];
                ensure!(
                    info.get("model").is_none_or(|m| m == self.model)
                        && info.get("discardedToolCalls").is_none_or(|n| n == 0)
                        && info["reason"] != "model_fallback",
                    "{FAIL}"
                );
                // A preserved attempt may append deltas to its last closed
                // block without repeating block_start or block_stop.
                self.continuing = info["preserveText"] == true;
                self.signal(Phase::Retrying);
                if self.stopped && !self.continuing {
                    self.started = false;
                    self.stopped = false;
                    self.assistant = false;
                    self.closed = None;
                }
            }
            Some("stream_event") => self.delta(&e["event"], now)?,
            Some("assistant") if self.started && !self.stopped => {
                let msg = &e["message"];
                ensure!(
                    msg["model"] == self.model
                        && msg["content"]
                            .as_array()
                            .is_some_and(|blocks| !blocks.is_empty()
                                && blocks.iter().all(|b| matches!(
                                    b["type"].as_str(),
                                    Some("text" | "thinking")
                                ))),
                    "{FAIL}"
                );
                self.assistant = true;
            }
            // Stream results may omit tool statistics. Validate every event
            // above, including the content blocks, even when stats exist.
            Some("result") if self.stopped && self.assistant => {
                ensure!(
                    e["subtype"] == "success"
                        && e["is_error"] == false
                        && e["num_turns"] == 1
                        && e["permission_denials"]
                            .as_array()
                            .is_some_and(Vec::is_empty)
                        && e.get("stats").is_none_or(|s| s["tools"]["totalCalls"] == 0),
                    "{FAIL}"
                );
                self.result = Some(e);
            }
            _ => bail!("{FAIL}"),
        }
        Ok(())
    }

    fn delta(&mut self, event: &V, now: Duration) -> Result<()> {
        let index = event["index"].as_u64();
        match event["type"].as_str() {
            Some("goal_state") => (),
            Some("message_start") if !self.started && event["message"]["model"] == self.model => {
                self.started = true
            }
            _ if !self.started || self.stopped => bail!("{FAIL}"),
            Some("content_block_start") if self.block.is_none() => {
                let kind = match event["content_block"]["type"].as_str() {
                    Some("text") => "text",
                    Some("thinking") => "thinking",
                    _ => bail!("{FAIL}"),
                };
                self.continuing = false;
                self.block = Some((kind, index.context(FAIL)?));
            }
            Some("content_block_delta") => {
                let (kind, i) = self
                    .block
                    .or(self.closed.filter(|_| self.continuing))
                    .context(FAIL)?;
                let delta = &event["delta"];
                ensure!(
                    Some(i) == index && delta["type"] == format!("{kind}_delta"),
                    "{FAIL}"
                );
                if !delta[kind].as_str().context(FAIL)?.trim().is_empty() {
                    self.last = Some(now);
                    self.signal(if kind == "text" {
                        Phase::Answering
                    } else {
                        Phase::Generating
                    });
                }
            }
            Some("content_block_stop") if self.block.is_some_and(|(_, i)| Some(i) == index) => {
                self.closed = self.block.take()
            }
            Some("message_stop") if self.block.is_none() => self.stopped = true,
            _ => bail!("{FAIL}"),
        }
        Ok(())
    }

    pub fn finish(self) -> Result<String> {
        let result = self.result.as_ref().context(FAIL)?;
        let answer = result["result"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 128 * 1024)
            .context(FAIL)?;
        if let Some(parser) = self.native.as_ref().filter(|_| !measured_result(result)) {
            parser.report_complete_usage();
        } else {
            self.report_terminal(result);
        }
        Ok(answer.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const IDLE: Duration = Duration::from_secs(120);
    fn frames() -> Vec<V> {
        vec![
            json!({"type":"system","subtype":"init","model":"chosen"}),
            json!({"type":"stream_event","event":{"type":"message_start","message":{"model":"chosen"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"да"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_stop","index":0}}),
            json!({"type":"assistant","message":{"model":"chosen","content":[{"type":"text","text":"да"}]}}),
            json!({"type":"stream_event","event":{"type":"message_stop"}}),
            json!({"type":"result","subtype":"success","num_turns":1,"permission_denials":[],"is_error":false,"result":"да"}),
        ]
    }
    #[test]
    fn buffered_progress_is_incremental_and_independent_of_command_deadlines() -> Result<()> {
        let mut file = tempfile::NamedTempFile::new()?;
        let mut reader = file.reopen()?;
        let mut output = Output::Buffered(None);
        assert!(
            output
                .poll(&mut reader, IDLE, IDLE, false)
                .unwrap_err()
                .to_string()
                .contains("первого")
        );
        for n in 1..=4 {
            write!(file, "data")?;
            output.poll(&mut reader, IDLE * n, IDLE, false)?;
        }
        writeln!(file, "  ")?;
        assert!(
            output
                .poll(&mut reader, IDLE * 5, IDLE, false)
                .unwrap_err()
                .to_string()
                .contains("прогресса")
        );
        assert!(
            Output::Deadline
                .poll(&mut reader, IDLE, IDLE, false)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn codex_ignores_service_events_and_partial_lines() -> Result<()> {
        let mut file = tempfile::NamedTempFile::new()?;
        let mut reader = file.reopen()?;
        let mut output = Output::Codex {
            partial: Vec::new(),
            last: None,
        };
        let message = json!({"type":"item.completed","item":{"type":"reasoning","text":"working"}});
        write!(file, "{message}")?;
        output.poll(&mut reader, Duration::from_secs(119), IDLE, false)?;
        writeln!(file)?;
        output.poll(&mut reader, IDLE, IDLE, false)?;
        writeln!(
            file,
            "{}",
            json!({"type":"item.completed","item":{"type":"error","severity":"warning","text":"retry"}})
        )?;
        write!(file, "{message}")?;
        assert!(output.poll(&mut reader, IDLE * 2, IDLE, false).is_err());
        Ok(())
    }

    #[test]
    fn only_complete_deltas_extend_idle_time_even_over_a_week() -> Result<()> {
        let mut s = Stream::new("chosen");
        let mut file = tempfile::NamedTempFile::new()?;
        let mut reader = file.reopen()?;
        let events = frames();
        for e in &events[..3] {
            writeln!(file, "{e}")?;
        }
        let delta = events[3].to_string();
        let split = delta.find("да").unwrap() + 1;
        file.write_all(&delta.as_bytes()[..split])?;
        s.poll(&mut reader, Duration::from_secs(110), false)?;
        assert!(
            check_idle(s.last, IDLE, IDLE)
                .unwrap_err()
                .is::<ClientRunFailure>()
        );
        file.write_all(&delta.as_bytes()[split..])?;
        writeln!(file)?;
        s.poll(&mut reader, Duration::from_secs(119), false)?;
        check_idle(s.last, Duration::from_secs(121), IDLE)?;
        s.event(
            json!({"type":"system","subtype":"retry"}),
            Duration::from_secs(200),
        )?;
        s.event(
            json!({"type":"stream_event","event":{"type":"goal_state"}}),
            Duration::from_secs(205),
        )?;
        let mut empty = events[3].clone();
        empty["event"]["delta"]["text"] = json!("");
        s.event(empty.clone(), Duration::from_secs(210))?;
        empty["event"]["delta"]["text"] = json!("  ");
        s.event(empty, Duration::from_secs(215))?;
        assert!(check_idle(s.last, Duration::from_secs(239), IDLE).is_err());
        for t in (220..=604900).step_by(110) {
            check_idle(s.last, Duration::from_secs(t), IDLE)?;
            writeln!(file, "{delta}")?;
            s.poll(&mut reader, Duration::from_secs(t), false)?;
        }
        let last = s.last.unwrap();
        assert!(last >= Duration::from_secs(604800));
        assert!(check_idle(s.last, last + IDLE, IDLE).is_err());
        for e in &events[4..7] {
            writeln!(file, "{e}")?;
        }
        write!(file, "{}", events[7])?;
        s.poll(&mut reader, last + Duration::from_secs(1), true)?;
        assert_eq!(s.finish()?, "да");
        Ok(())
    }

    #[test]
    fn continuation_reuses_only_the_previous_block_and_model() -> Result<()> {
        let events = frames();
        let mut s = Stream::new("chosen");
        let mut thinking = events[2].clone();
        thinking["event"]["content_block"]["type"] = json!("thinking");
        let fragment = json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"..."}}});
        for e in [
            events[0].clone(),
            events[1].clone(),
            thinking,
            fragment.clone(),
            events[4].clone(),
        ] {
            s.event(e, Duration::from_secs(60))?;
        }
        assert!(s.event(fragment.clone(), Duration::from_secs(65)).is_err());
        let mut retry = json!({"type":"system","subtype":"retry","data":{"reason":"retry","preserveText":true,"discardedToolCalls":1}});
        assert!(s.event(retry.clone(), Duration::from_secs(70)).is_err());
        retry["data"]["discardedToolCalls"] = json!(0);
        s.event(retry, Duration::from_secs(71))?;
        assert_eq!(s.last, Some(Duration::from_secs(60)));
        assert!(s.event(events[3].clone(), Duration::from_secs(90)).is_err());
        s.event(fragment, Duration::from_secs(135))?;
        check_idle(s.last, Duration::from_secs(190), IDLE)?;
        for e in &events[2..] {
            s.event(e.clone(), Duration::from_secs(190))?;
        }
        assert_eq!(s.finish()?, "да");
        Ok(())
    }

    #[test]
    fn rejects_tool_events_model_changes_and_incomplete_turns() {
        let parse = |events: Vec<V>| -> Result<String> {
            let mut s = Stream::new("chosen");
            for e in events {
                s.event(e, Duration::ZERO)?;
            }
            s.finish()
        };
        for (index, path, value) in [
            (0, "/model", json!("other")),
            (1, "/event/message/model", json!("other")),
            (2, "/event/content_block/type", json!("tool_use")),
            (3, "/event/delta/type", json!("input_json_delta")),
            (5, "/message/model", json!("other")),
            (5, "/message/content/0/type", json!("tool_use")),
            (7, "/permission_denials", json!([{}])),
            (7, "/num_turns", json!(2)),
            (7, "/is_error", json!(true)),
            (7, "/result", json!("x".repeat(128 * 1024 + 1))),
        ] {
            let mut events = frames();
            *events[index].pointer_mut(path).unwrap() = value;
            assert!(parse(events).is_err(), "{path}");
        }
        let mut events = frames();
        events[7]["stats"] = json!({"tools":{"totalCalls":1}});
        assert!(parse(events).is_err());
        let mut events = frames();
        events.push(json!({"type":"tool"}));
        assert!(parse(events).is_err());
        for i in [0, 1, 2, 4, 5, 6, 7] {
            let mut events = frames();
            events.remove(i);
            assert!(parse(events).is_err());
        }
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;
    #[test]
    fn resumed_session_checks_identity_and_only_charges_new_usage() -> Result<()> {
        let setup = developer::Setup::standard("developer");
        let mut c = developer::Conversation::new()?;
        let now = Duration::ZERO;
        let init = json!({"type":"system","subtype":"init","model":"m","tools":setup.tools,"session_id":c.id});
        let mut other = init.clone();
        other["session_id"] = json!("foreign");
        let mut rejected = Stream::developer("m", &setup, Path::new("/work")).bind(&c);
        assert!(rejected.event(other, now).is_err());
        c.read = true;
        c.resumed = true;
        c.aggregate.set(developer::TurnUsage::sample(0, &json!({
            "input_tokens":100, "cache_read_input_tokens":50,"output_tokens":10
        })));
        for (total, expected) in [(160,60), (200,40)] {
            let mut s = Stream::developer("m", &setup, Path::new("/work")).bind(&c);
            s.event(init.clone(),now)?;
            s.event(json!({"type":"assistant","message":{"model":"m",
                "content":[{"type":"text","text":"done"}],
                "usage":{"input_tokens":40,"output_tokens":3,"cache_read_input_tokens":10}}}),now)?;
            s.event(json!({"type":"result","subtype":"success","num_turns":1,"is_error":false,
                "permission_denials":[],"result":"done","usage":{"input_tokens":total,
                "cache_read_input_tokens":if total==160 {70} else {80},
                "output_tokens":if total==160 {16} else {19}}}),now)?;
            s.finish()?;
            let u = overview::take_breakdown();
            assert_eq!(u.input_tokens,Some(expected));
            assert_eq!(u.cached_tokens,Some(if total==160 {20} else {10}));
        }
        Ok(())
    }

    #[test]
    fn lead_can_exceed_legacy_tool_limits_in_one_turn() -> Result<()> {
        let mut profile = json!(developer::Setup::standard("lead"));
        profile["max_tools"] = json!(16);
        let setup: developer::Setup = serde_json::from_value(profile)?;
        let mut s = Stream::developer("m", &setup, Path::new("/work"));
        let now = Duration::ZERO;
        s.event(json!({"type":"system","subtype":"init","model":"m","tools":setup.tools}),now)?;
        let calls: Vec<_> = (0..64).map(|id| json!({"type":"tool_use","id":id.to_string(),"name":"read_file"})).collect();
        let results: Vec<_> = (0..64).map(|id| json!({"type":"tool_result","tool_use_id":id.to_string(),"is_error":false})).collect();
        s.event(json!({"type":"assistant","message":{"model":"m","content":calls}}),now)?;
        s.event(json!({"type":"user","message":{"content":results}}),now)?;
        s.event(json!({"type":"assistant","message":{"model":"m","content":[{"type":"text","text":"done"}]}}),now)?;
        s.event(json!({"type":"result","subtype":"success","num_turns":2,"is_error":false,"permission_denials":[],"result":"done"}),now)?;
        assert_eq!(s.finish()?, "done");
        Ok(())
    }

    #[test]
    fn native_limits_allow_the_final_answer_and_never_override_denials() -> Result<()> {
        use developer::SessionLimit;
        let mut setup = developer::Setup::standard("tester");
        setup.max_turns = 2;
        let assistant = |b: V| json!({"type":"assistant","message":{"model":"m","content":[b]}});
        let now = Duration::ZERO;
        let at_limit = || -> Result<_> {
            let mut s = Stream::developer("m", &setup, Path::new("/work"));
            s.event(json!({"type":"system","subtype":"init","model":"m","tools":setup.tools}),now)?;
            s.event(assistant(json!({"type":"tool_use","id":"r","name":"read_file"})),now)?;
            s.event(json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r","is_error":false}]}}),now)?;
            Ok(s)
        };
        let mut s = at_limit()?;
        s.event(assistant(json!({"type":"text","text":"done"})),now)?;
        s.event(json!({"type":"result","subtype":"success","num_turns":2,"is_error":false,"permission_denials":[],"result":"done"}),now)?;
        assert_eq!(s.finish()?, "done");
        for (event, expected) in [
            (assistant(json!({"type":"tool_use","name":"exec","id":"x"})),None),
            (assistant(json!({"type":"tool_use","name":"read_file","id":"r"})),None),
            (json!({"type":"result","subtype":"error_max_turns","permission_denials":[{}]}),None),
            (json!({"type":"result","subtype":"error_max_turns","permission_denials":[]}),Some(SessionLimit::Turns)),
            (json!({"type":"result","subtype":"error_max_tool_calls","permission_denials":[]}),None),
        ] {
            let error = at_limit()?.event(event,now).unwrap_err();
            assert_eq!(error.downcast_ref::<SessionLimit>().copied(), expected);
        }
        Ok(())
    }

    #[test]
    fn unassigned_tool_prefers_buffered_result_or_one_measurement_per_turn() -> Result<()> {
        let setup = developer::Setup::standard("tester");
        let measured = json!({"input_tokens":100,"output_tokens":5,"cache_read_input_tokens":60});
        let zero = json!({"input_tokens":0,"output_tokens":0});
        let result = json!({"input_tokens":280,"output_tokens":14,"cache_read_input_tokens":140});
        for (first, last, terminal, expected) in [
            (&measured, &measured, Some(&result), (Some(280), Some(14), Some(140))),
            (&measured, &measured, Some(&zero), (Some(200), Some(10), Some(120))),
            (&measured, &measured, None, (Some(200), Some(10), Some(120))),
            (&measured, &json!({"input_tokens":40,"output_tokens":2}), None, (Some(140), Some(7), None)),
            (&zero, &measured, None, (None, None, None)),
            (&measured, &zero, None, (None, None, None)),
        ] {
            overview::usage();
            let mut s = Stream::developer("m", &setup, Path::new("/work"));
            let mut file = tempfile::NamedTempFile::new()?;
            let mut reader = file.reopen()?;
            let call = |id: &str, usage: &V| json!({"type":"assistant","message":{"model":"m",
                "content":[{"type":"tool_use","id":id,"name":"read_file"}],"usage":usage}});
            for frame in [
                json!({"type":"system","subtype":"init","model":"m","tools":setup.tools}),
                json!({"type":"assistant","message":{"model":"m","content":[{"type":"thinking"}],"usage":zero}}),
                call("r", first),
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r","is_error":false}]}}),
            ] {
                writeln!(file, "{frame}")?;
            }
            s.poll(&mut reader, Duration::ZERO, false)?;
            let mut denied = call("forbidden", last);
            denied["message"]["content"][0]["name"] = json!("exec");
            writeln!(file, "{denied}")?;
            if let Some(usage) = terminal {
                writeln!(file, "{}", json!({"type":"result","is_error":true,"usage":usage}))?;
            }
            let err = s.poll(&mut reader, Duration::ZERO, true).unwrap_err();
            assert!(err.is::<developer::UnassignedTool>());
            assert!(s.finish().is_err());
            let stats = overview::take_breakdown();
            assert_eq!((stats.input_tokens, stats.output_tokens, stats.cached_tokens), expected);
            let mut report = json!({"model_calls":1});
            overview::measure(&mut report, std::time::Instant::now(), None);
            assert_eq!(report["usage"]["tokens"].as_u64(), expected.0.zip(expected.1).map(|(i,o)| i+o));
        }
        Ok(())
    }

    #[test]
    fn blocked_tool_bills_once_and_never_exposes_unknown_tool_names() -> Result<()> {
        let setup = developer::Setup::standard("tester");
        let counters = json!({"prompt_tokens":140,"completion_tokens":9,"prompt_cache_hit_tokens":100});
        for (extra, expected) in [
            (V::Null, (140, 9, 100)),
            (json!({"type":"result","model":"m","usage":{"prompt_tokens":160,"completion_tokens":10,"prompt_cache_hit_tokens":101}}), (160, 10, 101)),
            (json!({"type":"result","parent_tool_use_id":"other","usage":{"input_tokens":800}}), (140, 9, 100)),
            (json!({"type":"result","model":"other","usage":{"input_tokens":800}}), (140, 9, 100)),
        ] {
            activity::track("blocked-tool", "tester", || -> Result<()> {
                overview::usage();
                let mut stream = Stream::developer("m", &setup, Path::new("/work"));
                let mut file = tempfile::NamedTempFile::new()?;
                let mut reader = file.reopen()?;
                for event in [
                    json!({"type":"system","subtype":"init","model":"m","tools":setup.tools}),
                    json!({"type":"assistant","message":{"model":"m","usage":counters,"content":[{"type":"thinking"}]}}),
                    json!({"type":"assistant","message":{"model":"m","usage":counters,"content":[{"type":"tool_use","id":"x","name":"secret"}]}}),
                    extra,
                ] {
                    if !event.is_null() { writeln!(file, "{event}")?; }
                }
                let err = stream.poll(&mut reader, Duration::ZERO, true).unwrap_err();
                assert!(err.is::<developer::UnassignedTool>());
                assert_eq!(err.to_string(), "Инструмент вне назначения");
                let session = activity::session().unwrap();
                assert_eq!(session.usage_by_turn.len(), 1);
                assert!(session.tools.is_empty());
                assert!(!json!(session).to_string().contains("secret"));
                let stats = overview::take_breakdown();
                assert_eq!((stats.input_tokens, stats.output_tokens, stats.cached_tokens),
                    (Some(expected.0), Some(expected.1), Some(expected.2)));
                Ok(())
            })?;
        }
        Ok(())
    }

    #[test]
    fn rejected_native_result_keeps_measured_usage_only() -> Result<()> {
        let setup = developer::Setup::standard("tester");
        for (error, input) in [(true, 0), (true, 120), (false, 120)] {
            overview::usage();
            let mut s = Stream::developer("m", &setup, Path::new("/work"));
            s.event(
                json!({"type":"system","subtype":"init","model":"m","tools":setup.tools}),
                Duration::ZERO,
            )?;
            let result = json!({"type":"result","subtype":if error {"error"} else {"success"},
                "is_error":error,"permission_denials":[],"num_turns":3,
                "usage":{"input_tokens":input,"output_tokens":0,"cache_read_input_tokens":input/2}});
            assert!(s.event(result, Duration::ZERO).is_err());
            assert!(s.finish().is_err());
            let stats = overview::take_breakdown();
            assert_eq!(stats.input_tokens, (input > 0).then_some(input));
            assert_eq!(stats.cached_tokens, (input > 0).then_some(input / 2));
        }
        Ok(())
    }

    #[test]
    fn retries_do_not_send_the_lead_to_itself_or_forward_untrusted_errors() -> Result<()> {
        let setup = developer::Setup::standard("lead");
        activity::track("lead-retry", "lead", || -> Result<()> {
            let mut s = Stream::developer("m", &setup, Path::new("/work"));
            s.event(json!({"type":"system","subtype":"init","model":"m","tools":setup.tools}),Duration::ZERO)?;
            for _ in 0..=activity::RETRY_LIMIT {
                s.event(json!({"type":"system","subtype":"retry","data":{"reason":"private", "error":{"status":429,"message":"secret"}}}), Duration::ZERO)?;
            }
            let session = json!(activity::session());
            assert_eq!(session["incidents"][0]["reason"], "Сервис ограничил частоту запросов");
            assert!(!session.to_string().contains("private"));
            assert!(!session.to_string().contains("secret"));
            Ok(())
        })
    }

    #[test]
    fn native_incidents_survive_retries_without_client_content() -> Result<()> {
        let setup = developer::Setup::standard("tester");
        activity::track("test-incidents", "tester", || -> Result<()> {
            let mut s = Stream::developer("m", &setup, Path::new("/work"));
            let now = Duration::from_secs(2);
            let retry = json!({"type":"system","subtype":"retry","data":{"reason":"retry","delayMs":1500,"error":"hidden"}});
            for e in [
                json!({"type":"system","subtype":"init","model":"m","tools":setup.tools}),
                retry.clone(),
                retry,
                json!({"type":"assistant","message":{"model":"m","content":[{"type":"tool_use","id":"r","name":"read_file","input":{"file_path":"/work/web/timeline.ts","extra":"hidden"}}]}}),
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r","content":"File not found: /hidden","is_error":true}]}}),
            ] {
                s.event(e, now)?;
            }
            let session = json!(activity::session().unwrap());
            assert_eq!(session["turns"], 1);
            assert_eq!(session["retries"], 2);
            let events = &session["incidents"];
            assert_eq!(events[1]["number"], 2);
            assert_eq!(events[1]["delay_ms"], 1500);
            assert_eq!(events[2]["turn"], 1);
            assert_eq!(events[2]["tool"], "read_file");
            assert_eq!(events[2]["file"], "web/timeline.ts");
            assert_eq!(events[2]["reason"], "Файл не найден в рабочей папке агента");
            for path in ["../bad.rs", "/other/file.rs", ".env", "src/secret.rs", "api_key.ts"] {
                assert!(activity::source_path(Path::new("/work"), path).is_none());
            }
            assert!(!session.to_string().contains("/work"));
            assert!(!session.to_string().contains("hidden"));
            Ok(())
        })
    }

    #[test]
    fn nested_diagnostics_use_fixed_labels() {
        for (detail, label) in [
            (json!({"data":{"error":{"cause":{"response":{"status_code":503}}}}}), "Ошибка сервиса модели"),
            (json!({"data":{"retryReason":"empty_response"}}), "Пустой ответ модели"),
            (json!({"data":{"details":[{"code":"EAI_AGAIN"}]}}), "Ошибка соединения"),
        ] {
            assert_eq!(developer::failure_reason(&detail), Some(label));
        }
        assert_eq!(developer::failure_reason(&json!({"input":"timeout","error":"private text"})), None);
    }

    #[test]
    fn search_incidents_keep_safe_reasons_without_queries_or_client_text() -> Result<()> {
        let setup = developer::Setup::standard("tester");
        activity::track("test-search", "tester", || -> Result<()> {
            let mut s = Stream::developer("m", &setup, Path::new("/work"));
            let now = Duration::ZERO;
            s.event(json!({"type":"system","subtype":"init","model":"m","tools":setup.tools}),now)?;
            for (i, (content, reason)) in [
                (json!([{"type":"text","text":"regex parse error: hidden"}]), "Некорректное регулярное выражение"),
                (json!({"error":{"code":"ENOENT","message":"hidden"}}), "Путь поиска не найден"),
                (json!("No matches found for hidden"), "Совпадений не найдено"),
                (json!({"details":{"message":"hidden timeout"}}), "Истекло время выполнения инструмента"),
                (json!({"cause":{"errorMessage":"error parsing glob hidden"}}), "Некорректная маска файлов"),
                (V::Null, "Инструмент не передал описание ошибки"),
            ].into_iter().enumerate() {
                let id = i.to_string();
                let path = if i == 0 { "/work/web" } else { "../hidden" };
                s.event(json!({"type":"assistant","message":{"model":"m","content":[
                    {"type":"tool_use","id":id,"name":"grep_search","input":{"path":path,"pattern":"hidden"}}
                ]}}),now)?;
                s.event(json!({"type":"user","message":{"content":[
                    {"type":"tool_result","tool_use_id":id,"is_error":true,"content":content}
                ]}}),now)?;
                let session = json!(activity::session());
                assert_eq!(session["incidents"][i]["reason"], reason);
                assert_eq!(session["incidents"][i]["file"], if i == 0 {json!("web")} else {V::Null});
                assert!(!session.to_string().contains("hidden"));
            }
            Ok(())
        })
    }

    #[test]
    fn native_rounds_do_not_count_deltas_or_duplicate_usage() -> Result<()> {
        let setup = developer::Setup::standard("developer");
        let init = json!({"type":"system","subtype":"init","model":"m","tools":setup.tools});
        let assistant = |b: V| json!({"type":"assistant","message":{"model":"m","content":[b],"usage":{"input_tokens":60}}});
        let call = assistant(
            json!({"type":"tool_use","id":"r","name":"read_file","input":{"path":"hidden"}}),
        );
        let answer = assistant(json!({"type":"text","text":"hidden"}));
        let result = json!({"type":"result","subtype":"success","num_turns":2,"is_error":false,"permission_denials":[],"result":"done","usage":{"input_tokens":100,"output_tokens":5,"cache_read_input_tokens":50}});
        let now = Duration::from_secs(2);
        activity::track("test-native", "developer", || -> Result<()> {
            let mut s = Stream::developer("m", &setup, Path::new("/work"));
            for e in [
                init.clone(),
                assistant(json!({"type":"thinking","thinking":"hidden"})),
                call.clone(),
                json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"r","content":"hidden","is_error":false}]}}),
                answer.clone(),
                result.clone(),
            ] {
                s.event(e, now)?;
            }
            assert_eq!(s.finish()?, "done");
            let stats = overview::take_breakdown();
            assert_eq!(
                (stats.input_tokens, stats.cached_tokens),
                (Some(100), Some(50))
            );
            let session = activity::session().unwrap();
            assert_eq!((session.turns, session.tools.len()), (2, 1));
            assert_eq!(session.tools[0].ok, Some(true));
            assert!(!json!(session).to_string().contains("hidden"));
            Ok(())
        })?;
        let mut bad = init.clone();
        bad["tools"] = json!(["run_shell_command"]);
        assert!(Stream::developer("m", &setup, Path::new("/work")).event(bad, now).is_err());
        for bad in [
            call.clone(),
            assistant(json!({"type":"tool_use","id":"x","name":"exec"})),
            result,
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"unknown","is_error":false}]}}),
            json!({"type":"assistant","message":{"model":"other","content":[]}}),
        ] {
            let mut s = Stream::developer("m", &setup, Path::new("/work"));
            s.event(init.clone(), now)?;
            s.event(call.clone(), now)?;
            assert!(s.event(bad, now).is_err());
        }
        Ok(())
    }
}
