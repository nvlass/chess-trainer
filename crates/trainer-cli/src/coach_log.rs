//! `--llm-log FILE`: one JSON line per coach exchange (question, the full
//! message sent with its analysis bundle, tool calls with results, answer,
//! tokens), appended. For reviewing answers after the fact; the first step
//! towards saved analyses.

use anyhow::{Context, Result};
use serde::Serialize;
use std::io::Write;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use trainer_core::engine::color_name;
use trainer_llm::modes::Mode;
use trainer_llm::provider::{Prices, Usage};
use trainer_llm::{Event, LlmError, Session};

#[derive(Serialize)]
struct ToolCallLog {
    name: String,
    arguments: String,
    result: Option<String>,
}

#[derive(Serialize)]
struct Exchange {
    /// Seconds since the Unix epoch.
    time: u64,
    /// `study` or `serve`.
    source: &'static str,
    model: String,
    /// `ask`, `plan`, `explore white`, `explore black`.
    mode: String,
    fen: String,
    /// The user's own words.
    text: String,
    /// Everything sent as the user turn: context, mode instructions, bundle.
    message: String,
    tool_calls: Vec<ToolCallLog>,
    answer: String,
    error: Option<String>,
    finish_reason: Option<String>,
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_prompt_tokens: u64,
    reasoning_tokens: u64,
    /// Estimated from the model's preset prices; None when unknown.
    cost_usd: Option<f64>,
    seconds: f64,
}

/// "12767 prompt (9000 cached) + 2302 completion (1800 reasoning) tokens · $0.0042"
pub fn usage_text(u: Usage, prices: Option<Prices>) -> String {
    let mut t = format!("{} prompt", u.prompt_tokens);
    if u.cached_prompt_tokens > 0 {
        t.push_str(&format!(" ({} cached)", u.cached_prompt_tokens));
    }
    t.push_str(&format!(" + {} completion", u.completion_tokens));
    if u.reasoning_tokens > 0 {
        t.push_str(&format!(" ({} reasoning)", u.reasoning_tokens));
    }
    t.push_str(" tokens");
    if let Some(p) = prices {
        t.push_str(&format!(" · ${:.4}", p.cost(u)));
    }
    t
}

pub fn mode_label(mode: Option<Mode>) -> String {
    match mode {
        None => "ask".into(),
        Some(Mode::CheckPlan) => "plan".into(),
        Some(Mode::Explore(c)) => format!("explore {}", color_name(c)),
        Some(Mode::Plans(c)) => format!("plans {}", color_name(c)),
    }
}

pub struct Recorder {
    ex: Exchange,
    started: Instant,
}

impl Recorder {
    pub fn new(source: &'static str, mode: &str, fen: String, text: &str, message: &str) -> Self {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        Recorder {
            ex: Exchange {
                time,
                source,
                model: String::new(),
                mode: mode.to_string(),
                fen,
                text: text.to_string(),
                message: message.to_string(),
                tool_calls: Vec::new(),
                answer: String::new(),
                error: None,
                finish_reason: None,
                prompt_tokens: 0,
                completion_tokens: 0,
                cached_prompt_tokens: 0,
                reasoning_tokens: 0,
                cost_usd: None,
                seconds: 0.0,
            },
            started: Instant::now(),
        }
    }

    pub fn event(&mut self, e: &Event) {
        match *e {
            Event::ToolCall { name, arguments } => self.ex.tool_calls.push(ToolCallLog {
                name: name.to_string(),
                arguments: arguments.to_string(),
                result: None,
            }),
            Event::ToolResult { name, result } => {
                if let Some(c) = self
                    .ex
                    .tool_calls
                    .iter_mut()
                    .rev()
                    .find(|c| c.name == name && c.result.is_none())
                {
                    c.result = Some(result.to_string());
                }
            }
            Event::Text(_) => {}
        }
    }

    /// Fill in the outcome and append to `path`. `before` is the session's
    /// usage before this exchange.
    pub fn finish(
        mut self,
        path: &Path,
        s: &Session,
        before: Usage,
        prices: Option<Prices>,
        result: &Result<String, LlmError>,
    ) -> Result<()> {
        let ex = &mut self.ex;
        ex.model = s.provider_name();
        match result {
            Ok(a) => ex.answer = a.clone(),
            Err(e) => ex.error = Some(e.to_string()),
        }
        ex.finish_reason = s.last_finish_reason.clone();
        let u = s.usage.since(before);
        ex.prompt_tokens = u.prompt_tokens;
        ex.completion_tokens = u.completion_tokens;
        ex.cached_prompt_tokens = u.cached_prompt_tokens;
        ex.reasoning_tokens = u.reasoning_tokens;
        ex.cost_usd = prices.map(|p| p.cost(u));
        ex.seconds = self.started.elapsed().as_secs_f64();
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        writeln!(f, "{}", serde_json::to_string(ex)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trainer_llm::provider::{ChatRequest, ChatResponse, Provider};

    struct Offline;
    impl Provider for Offline {
        fn name(&self) -> String {
            "test-model @ http://localhost".into()
        }
        fn chat(&self, _: &ChatRequest) -> Result<ChatResponse, LlmError> {
            Err(LlmError::Empty)
        }
        fn chat_stream(
            &self,
            _: &ChatRequest,
            _: &mut dyn FnMut(&str),
        ) -> Result<ChatResponse, LlmError> {
            Err(LlmError::Empty)
        }
    }

    #[test]
    fn exchanges_are_appended_as_json_lines_with_tool_results() {
        let dir = std::env::temp_dir().join(format!("coach-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("log.jsonl");
        let _ = std::fs::remove_file(&path);
        let s = Session::new(Box::new(Offline), Vec::new());
        let fen = "r2qr1k1/ppbn2pp/2p1p3/2Ppp3/1P3P2/3QPN2/PB4PP/R4RK1 w - - 0 16";

        let mut r = Recorder::new("study", "ask", fen.into(), "fxe5?", "Question: fxe5?");
        r.event(&Event::ToolCall {
            name: "test_line",
            arguments: r#"{"moves":"fxe5"}"#,
        });
        r.event(&Event::ToolResult {
            name: "test_line",
            result: r#"{"warning":null}"#,
        });
        r.finish(&path, &s, s.usage, None, &Ok("Play fxe5.".into()))
            .unwrap();
        let r = Recorder::new("serve", "explore black", fen.into(), "", "…");
        r.finish(&path, &s, s.usage, None, &Err(LlmError::Empty))
            .unwrap();

        let lines: Vec<serde_json::Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["answer"], "Play fxe5.");
        assert_eq!(lines[0]["tool_calls"][0]["result"], r#"{"warning":null}"#);
        assert_eq!(lines[0]["model"], "test-model @ http://localhost");
        assert_eq!(lines[1]["mode"], "explore black");
        assert!(lines[1]["error"].is_string());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
