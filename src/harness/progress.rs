use super::*;
use std::io::Read;

const FAIL: &str = "Неполный поток клиента или вызов инструментов";
pub(super) const HARD: Duration = Duration::from_secs(360);
// A single token can occupy an entire JSON envelope. Bound wire bytes
// separately from the answer and never retain the full transcript in memory.
const MAX_WIRE: u64 = 32 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Stream<'a> {
    model: &'a str,
    offset: u64,
    partial: Vec<u8>,
    last: Duration,
    initialized: bool,
    started: bool,
    block: Option<(&'static str, u64)>,
    closed: Option<(&'static str, u64)>,
    continuing: bool,
    assistant: bool,
    stopped: bool,
    result: Option<V>,
}

impl<'a> Stream<'a> {
    pub fn new(model: &'a str) -> Self {
        Self {
            model,
            ..Default::default()
        }
    }

    pub fn check(&self, now: Duration, idle: Duration) -> Result<()> {
        if now >= HARD {
            bail!(ClientRunFailure(format!(
                "Достигнут предел вызова клиента ({} с)",
                HARD.as_secs()
            )))
        }
        if now.saturating_sub(self.last) >= idle {
            bail!(ClientRunFailure(format!(
                "Нет прогресса генерации ({} с)",
                idle.as_secs()
            )))
        }
        Ok(())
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
                self.event(event, now)?;
            }
        }
        self.partial.drain(..start);
        Ok(())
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
            self.initialized = true;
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
                if !delta[kind].as_str().context(FAIL)?.is_empty() {
                    self.last = now;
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
        let result = self.result.context(FAIL)?;
        let answer = result["result"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.len() <= 128 * 1024)
            .context(FAIL)?;
        report_usage(&result, 1);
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
    fn only_complete_deltas_extend_idle_time_and_never_the_hard_cap() -> Result<()> {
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
        assert!(s.check(IDLE, IDLE).unwrap_err().is::<ClientRunFailure>());
        file.write_all(&delta.as_bytes()[split..])?;
        writeln!(file)?;
        s.poll(&mut reader, Duration::from_secs(119), false)?;
        s.check(Duration::from_secs(121), IDLE)?;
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
        s.event(empty, Duration::from_secs(210))?;
        assert!(s.check(Duration::from_secs(239), IDLE).is_err());
        for t in [220, 330] {
            writeln!(file, "{delta}")?;
            s.poll(&mut reader, Duration::from_secs(t), false)?;
        }
        s.check(Duration::from_secs(359), IDLE)?;
        assert!(s.check(HARD, IDLE).unwrap_err().is::<ClientRunFailure>());
        for e in &events[4..7] {
            writeln!(file, "{e}")?;
        }
        write!(file, "{}", events[7])?;
        s.poll(&mut reader, Duration::from_secs(350), true)?;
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
        assert_eq!(s.last, Duration::from_secs(60));
        assert!(s.event(events[3].clone(), Duration::from_secs(90)).is_err());
        s.event(fragment, Duration::from_secs(135))?;
        s.check(Duration::from_secs(190), IDLE)?;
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
