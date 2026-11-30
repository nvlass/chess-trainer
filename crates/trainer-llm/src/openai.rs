//! OpenAI-compatible chat completions: Fireworks, OpenRouter, llama.cpp
//! `llama-server`, OpenAI itself.

use crate::provider::{
    ChatRequest, ChatResponse, LlmError, Message, Provider, ToolCall, ToolChoice, Usage,
};
use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct OpenAiConfig {
    /// e.g. `https://api.fireworks.ai/inference/v1` (without `/chat/completions`).
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub max_tokens: u32,
    pub temperature: f32,
    pub timeout: Duration,
}

impl OpenAiConfig {
    pub fn new(base_url: &str, api_key: Option<String>, model: &str) -> Self {
        OpenAiConfig {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key,
            model: model.to_string(),
            max_tokens: 2048,
            temperature: 0.3,
            timeout: Duration::from_secs(180),
        }
    }

    fn is_fireworks(&self) -> bool {
        self.base_url.contains("fireworks.ai")
    }
}

/// `GET {base_url}/models`: the model ids a server offers. Used to test a
/// connection and to find local servers (llama.cpp, Ollama, LM Studio all
/// answer it).
pub fn list_models(
    base_url: &str,
    api_key: Option<&str>,
    timeout: Duration,
) -> Result<Vec<String>, LlmError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .build()
        .into();
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let mut req = agent.get(&url).header("Accept", "application/json");
    if let Some(k) = api_key {
        req = req.header("Authorization", format!("Bearer {k}"));
    }
    let mut resp = req.call().map_err(|e| LlmError::Http(e.to_string()))?;
    let status = resp.status().as_u16();
    let body = resp.body_mut().read_to_string().unwrap_or_default();
    if status >= 400 {
        return Err(LlmError::Status {
            status,
            body: truncate(&body, 500),
        });
    }
    parse_model_list(&body)
}

fn parse_model_list(body: &str) -> Result<Vec<String>, LlmError> {
    let v: Value = serde_json::from_str(body).map_err(|e| LlmError::Parse(e.to_string()))?;
    let data = v["data"]
        .as_array()
        .ok_or_else(|| LlmError::Parse("no \"data\" list in the /models reply".into()))?;
    Ok(data
        .iter()
        .filter_map(|m| m["id"].as_str().map(str::to_string))
        .collect())
}

pub struct OpenAiCompatible {
    cfg: OpenAiConfig,
    agent: ureq::Agent,
}

impl OpenAiCompatible {
    pub fn new(cfg: OpenAiConfig) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(cfg.timeout))
            .build()
            .into();
        OpenAiCompatible { cfg, agent }
    }

    fn post(&self, body: &Value) -> Result<ureq::http::Response<ureq::Body>, LlmError> {
        let url = format!("{}/chat/completions", self.cfg.base_url);
        let mut req = self.agent.post(&url).header("Accept", "application/json");
        if let Some(k) = &self.cfg.api_key {
            req = req.header("Authorization", format!("Bearer {k}"));
        }
        let mut resp = req
            .send_json(body)
            .map_err(|e| LlmError::Http(e.to_string()))?;
        let status = resp.status().as_u16();
        if status >= 400 {
            let body = resp.body_mut().read_to_string().unwrap_or_default();
            return Err(LlmError::Status {
                status,
                body: truncate(&body, 2000),
            });
        }
        Ok(resp)
    }
}

impl Provider for OpenAiCompatible {
    fn name(&self) -> String {
        format!("{} @ {}", self.cfg.model, self.cfg.base_url)
    }

    fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
        let body = request_body(&self.cfg, req, false);
        let mut resp = self.post(&body)?;
        let text = resp
            .body_mut()
            .read_to_string()
            .map_err(|e| LlmError::Http(e.to_string()))?;
        let v: Value = serde_json::from_str(&text).map_err(|e| LlmError::Parse(e.to_string()))?;
        parse_response(&v)
    }

    fn chat_stream(
        &self,
        req: &ChatRequest,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<ChatResponse, LlmError> {
        let body = request_body(&self.cfg, req, true);
        let resp = self.post(&body)?;
        let reader = BufReader::new(resp.into_body().into_reader());
        let mut acc = StreamAccumulator::default();
        for line in reader.lines() {
            let line = line.map_err(|e| LlmError::Http(e.to_string()))?;
            if !acc.push_line(&line, on_text)? {
                break;
            }
        }
        Ok(acc.finish(on_text))
    }
}

fn truncate(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

pub fn message_json(m: &Message) -> Value {
    match m {
        Message::System(t) => json!({"role": "system", "content": t}),
        Message::User(t) => json!({"role": "user", "content": t}),
        Message::Assistant { text, tool_calls } if tool_calls.is_empty() => {
            json!({"role": "assistant", "content": text})
        }
        Message::Assistant { text, tool_calls } => {
            let calls: Vec<Value> = tool_calls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {"name": c.name, "arguments": c.arguments},
                    })
                })
                .collect();
            let content = if text.is_empty() {
                Value::Null
            } else {
                json!(text)
            };
            json!({"role": "assistant", "content": content, "tool_calls": calls})
        }
        Message::Tool {
            call_id,
            name,
            content,
        } => json!({"role": "tool", "tool_call_id": call_id, "name": name, "content": content}),
    }
}

pub fn request_body(cfg: &OpenAiConfig, req: &ChatRequest, stream: bool) -> Value {
    let mut b = Map::new();
    b.insert("model".into(), json!(cfg.model));
    b.insert(
        "messages".into(),
        Value::Array(req.messages.iter().map(message_json).collect()),
    );
    b.insert("max_tokens".into(), json!(cfg.max_tokens));
    b.insert("temperature".into(), json!(cfg.temperature));
    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    },
                })
            })
            .collect();
        b.insert("tools".into(), Value::Array(tools));
        let choice = match req.tool_choice {
            ToolChoice::Auto => "auto",
            ToolChoice::None => "none",
        };
        b.insert("tool_choice".into(), json!(choice));
    }
    if stream {
        b.insert("stream".into(), json!(true));
        b.insert("stream_options".into(), json!({"include_usage": true}));
    }
    if cfg.is_fireworks() {
        // Fireworks' default silently shrinks max_tokens to fit the context.
        b.insert("context_length_exceeded_behavior".into(), json!("error"));
    }
    Value::Object(b)
}

fn parse_usage(v: &Value) -> Option<Usage> {
    let u = v.get("usage")?;
    if u.is_null() {
        return None;
    }
    Some(Usage {
        prompt_tokens: u["prompt_tokens"].as_u64().unwrap_or(0),
        completion_tokens: u["completion_tokens"].as_u64().unwrap_or(0),
        cached_prompt_tokens: u["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0),
        reasoning_tokens: u["completion_tokens_details"]["reasoning_tokens"]
            .as_u64()
            .unwrap_or(0),
    })
}

pub fn parse_response(v: &Value) -> Result<ChatResponse, LlmError> {
    let choice = v["choices"].get(0).ok_or(LlmError::Empty)?;
    let msg = &choice["message"];
    let mut filter = ThinkFilter::default();
    let mut text = filter.push(msg["content"].as_str().unwrap_or(""));
    text.push_str(&filter.finish());
    let tool_calls = msg["tool_calls"]
        .as_array()
        .map(|calls| {
            calls
                .iter()
                .enumerate()
                .map(|(i, c)| ToolCall {
                    id: c["id"]
                        .as_str()
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| format!("call_{i}")),
                    name: c["function"]["name"].as_str().unwrap_or("").to_string(),
                    arguments: arguments_text(&c["function"]["arguments"]),
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ChatResponse {
        text: text.trim_end().to_string(),
        tool_calls,
        finish_reason: choice["finish_reason"].as_str().map(String::from),
        usage: parse_usage(v),
    })
}

/// Arguments are normally a JSON string, but some servers send an object.
fn arguments_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[derive(Default)]
struct PartialCall {
    index: Option<u64>,
    id: String,
    name: String,
    arguments: String,
}

/// Accumulates a server-sent-events chat stream.
#[derive(Default)]
pub struct StreamAccumulator {
    text: String,
    filter: ThinkFilter,
    calls: Vec<PartialCall>,
    finish_reason: Option<String>,
    usage: Option<Usage>,
}

impl StreamAccumulator {
    /// Feed one SSE line. Returns `false` once the stream is done.
    pub fn push_line(
        &mut self,
        line: &str,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<bool, LlmError> {
        let Some(data) = line.strip_prefix("data:") else {
            return Ok(true);
        };
        let data = data.trim();
        if data == "[DONE]" {
            return Ok(false);
        }
        if data.is_empty() {
            return Ok(true);
        }
        let v: Value = serde_json::from_str(data).map_err(|e| LlmError::Parse(e.to_string()))?;
        if let Some(err) = v.get("error") {
            return Err(LlmError::Status {
                status: 0,
                body: err.to_string(),
            });
        }
        // Fireworks (and OpenAI with include_usage) put usage in the final chunk.
        if let Some(u) = parse_usage(&v) {
            self.usage = Some(u);
        }
        let Some(choice) = v["choices"].get(0) else {
            return Ok(true);
        };
        if let Some(r) = choice["finish_reason"].as_str() {
            self.finish_reason = Some(r.to_string());
        }
        let delta = &choice["delta"];
        if let Some(t) = delta["content"].as_str() {
            let visible = self.filter.push(t);
            if !visible.is_empty() {
                on_text(&visible);
                self.text.push_str(&visible);
            }
        }
        if let Some(frags) = delta["tool_calls"].as_array() {
            for f in frags {
                self.push_tool_fragment(f);
            }
        }
        Ok(true)
    }

    /// Fragments are keyed by `index`; a new `id` at an index that already
    /// has a different id starts a new call (some servers reuse index 0).
    fn push_tool_fragment(&mut self, f: &Value) {
        let index = f["index"].as_u64();
        let id = f["id"].as_str().filter(|s| !s.is_empty());
        let pos = match (index, id) {
            (Some(i), Some(id)) => self
                .calls
                .iter()
                .rposition(|c| c.index == Some(i) && (c.id.is_empty() || c.id == id)),
            (Some(i), None) => self.calls.iter().rposition(|c| c.index == Some(i)),
            (None, Some(id)) => self.calls.iter().rposition(|c| c.id == id),
            (None, None) => self.calls.len().checked_sub(1),
        };
        let pos = pos.unwrap_or_else(|| {
            self.calls.push(PartialCall {
                index,
                ..Default::default()
            });
            self.calls.len() - 1
        });
        let c = &mut self.calls[pos];
        if let Some(id) = id {
            c.id = id.to_string();
        }
        if let Some(n) = f["function"]["name"].as_str() {
            c.name.push_str(n);
        }
        match &f["function"]["arguments"] {
            Value::String(s) => c.arguments.push_str(s),
            Value::Null => {}
            other => c.arguments.push_str(&other.to_string()),
        }
    }

    pub fn finish(mut self, on_text: &mut dyn FnMut(&str)) -> ChatResponse {
        let rest = self.filter.finish();
        if !rest.is_empty() {
            on_text(&rest);
            self.text.push_str(&rest);
        }
        let tool_calls = self
            .calls
            .into_iter()
            .filter(|c| !c.name.is_empty())
            .enumerate()
            .map(|(i, c)| ToolCall {
                id: if c.id.is_empty() {
                    format!("call_{i}")
                } else {
                    c.id
                },
                name: c.name,
                arguments: c.arguments,
            })
            .collect();
        ChatResponse {
            text: self.text.trim_end().to_string(),
            tool_calls,
            finish_reason: self.finish_reason,
            usage: self.usage,
        }
    }
}

/// Removes `<think>…</think>` blocks from text that may arrive in pieces,
/// and the whitespace that leads the visible answer.
#[derive(Default)]
pub struct ThinkFilter {
    inside: bool,
    pending: String,
    started: bool,
}

const OPEN: &str = "<think>";
const CLOSE: &str = "</think>";

/// Length of the longest suffix of `s` that is a proper prefix of `tag`.
fn partial_tag_len(s: &str, tag: &str) -> usize {
    (1..tag.len())
        .rev()
        .find(|&n| {
            s.len() >= n && s.is_char_boundary(s.len() - n) && tag.starts_with(&s[s.len() - n..])
        })
        .unwrap_or(0)
}

impl ThinkFilter {
    pub fn push(&mut self, chunk: &str) -> String {
        let mut buf = std::mem::take(&mut self.pending);
        buf.push_str(chunk);
        let mut out = String::new();
        loop {
            if self.inside {
                match buf.find(CLOSE) {
                    Some(i) => {
                        buf.drain(..i + CLOSE.len());
                        self.inside = false;
                        self.started = false;
                    }
                    None => {
                        let keep = partial_tag_len(&buf, CLOSE);
                        self.pending = buf[buf.len() - keep..].to_string();
                        break;
                    }
                }
            } else {
                match buf.find(OPEN) {
                    Some(i) => {
                        self.emit(&buf[..i], &mut out);
                        buf.drain(..i + OPEN.len());
                        self.inside = true;
                    }
                    None => {
                        let keep = partial_tag_len(&buf, OPEN);
                        self.emit(&buf[..buf.len() - keep], &mut out);
                        self.pending = buf[buf.len() - keep..].to_string();
                        break;
                    }
                }
            }
        }
        out
    }

    fn emit(&mut self, s: &str, out: &mut String) {
        let s = if self.started { s } else { s.trim_start() };
        if !s.is_empty() {
            self.started = true;
            out.push_str(s);
        }
    }

    pub fn finish(&mut self) -> String {
        let mut out = String::new();
        if !self.inside {
            let p = std::mem::take(&mut self.pending);
            self.emit(&p, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ToolSpec;

    #[test]
    fn model_lists_parse_the_openai_shape() {
        // llama-server and Ollama both answer in this shape.
        let body =
            r#"{"object":"list","data":[{"id":"qwen3-8b","object":"model"},{"id":"gemma"}]}"#;
        assert_eq!(parse_model_list(body).unwrap(), vec!["qwen3-8b", "gemma"]);
        assert!(parse_model_list(r#"{"models":[]}"#).is_err());
    }

    fn filter_all(chunks: &[&str]) -> String {
        let mut f = ThinkFilter::default();
        let mut s: String = chunks.iter().map(|c| f.push(c)).collect();
        s.push_str(&f.finish());
        s
    }

    #[test]
    fn think_blocks_are_removed_even_when_split() {
        assert_eq!(
            filter_all(&["<think>hmm</think>\n\nNf3 is fine."]),
            "Nf3 is fine."
        );
        assert_eq!(
            filter_all(&["<th", "ink>a lot of ", "thought</thi", "nk>\n", "Answer"]),
            "Answer"
        );
        assert_eq!(filter_all(&["a < b and x<t"]), "a < b and x<t");
        assert_eq!(filter_all(&["unclosed <think>never ends"]), "unclosed ");
        assert_eq!(filter_all(&["  plain"]), "plain");
    }

    #[test]
    fn non_streamed_response_with_tool_calls() {
        let v: Value = serde_json::from_str(
            r#"{"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant",
                "content":null,"reasoning_content":"secret",
                "tool_calls":[{"id":"call_a","type":"function",
                  "function":{"name":"judge_move","arguments":"{\"move\":\"Nf3\"}"}}]}}],
               "usage":{"prompt_tokens":100,"completion_tokens":20}}"#,
        )
        .unwrap();
        let r = parse_response(&v).unwrap();
        assert_eq!(r.text, "");
        assert_eq!(r.tool_calls.len(), 1);
        assert_eq!(r.tool_calls[0].name, "judge_move");
        assert_eq!(r.tool_calls[0].arguments, r#"{"move":"Nf3"}"#);
        assert_eq!(r.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(
            r.usage,
            Some(Usage {
                prompt_tokens: 100,
                completion_tokens: 20,
                ..Usage::default()
            })
        );
    }

    #[test]
    fn stream_accumulates_text_tool_calls_and_final_usage() {
        let lines = [
            r#"data: {"choices":[{"index":0,"delta":{"role":"assistant","content":"<think>x"}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"content":"</think>Let me "}}]}"#,
            "",
            r#"data: {"choices":[{"index":0,"delta":{"content":"check.","reasoning_content":"ignored"}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"judge_move","arguments":""}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"{\"move\":"}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"e4\"}"}}]}}]}"#,
            // Parallel call reusing index 0 with a new id.
            r#"data: {"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"c2","function":{"name":"threats","arguments":"{}"}}]}}]}"#,
            r#"data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":7,"completion_tokens":3,"prompt_tokens_details":{"cached_tokens":5},"completion_tokens_details":{"reasoning_tokens":2}}}"#,
            "data: [DONE]",
            r#"data: {"never":"read"}"#,
        ];
        let mut acc = StreamAccumulator::default();
        let mut seen = String::new();
        let mut on = |t: &str| seen.push_str(t);
        for l in lines {
            if !acc.push_line(l, &mut on).unwrap() {
                break;
            }
        }
        let r = acc.finish(&mut on);
        assert_eq!(seen, "Let me check.");
        assert_eq!(r.text, "Let me check.");
        assert_eq!(
            r.tool_calls,
            vec![
                ToolCall {
                    id: "c1".into(),
                    name: "judge_move".into(),
                    arguments: r#"{"move":"e4"}"#.into()
                },
                ToolCall {
                    id: "c2".into(),
                    name: "threats".into(),
                    arguments: "{}".into()
                },
            ]
        );
        let u = r.usage.unwrap();
        assert_eq!(u.completion_tokens, 3);
        assert_eq!((u.cached_prompt_tokens, u.reasoning_tokens), (5, 2));
    }

    #[test]
    fn request_body_shape() {
        let cfg = OpenAiConfig::new(
            "https://api.fireworks.ai/inference/v1/",
            None,
            "accounts/fireworks/models/x",
        );
        let msgs = vec![
            Message::User("hi".into()),
            Message::Assistant {
                text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "threats".into(),
                    arguments: "{}".into(),
                }],
            },
            Message::Tool {
                call_id: "c1".into(),
                name: "threats".into(),
                content: "{}".into(),
            },
        ];
        let tools = [ToolSpec {
            name: "threats",
            description: "d",
            parameters: json!({"type": "object", "properties": {}}),
        }];
        let req = ChatRequest {
            messages: &msgs,
            tools: &tools,
            tool_choice: ToolChoice::None,
        };
        let b = request_body(&cfg, &req, true);
        assert_eq!(cfg.base_url, "https://api.fireworks.ai/inference/v1");
        assert_eq!(b["context_length_exceeded_behavior"], "error");
        assert_eq!(b["tool_choice"], "none");
        assert_eq!(b["stream_options"]["include_usage"], true);
        assert_eq!(b["messages"][1]["content"], Value::Null);
        assert_eq!(
            b["messages"][1]["tool_calls"][0]["function"]["name"],
            "threats"
        );
        assert_eq!(b["messages"][2]["tool_call_id"], "c1");

        let local = OpenAiConfig::new("http://localhost:8080/v1", None, "m");
        let b = request_body(&local, &req, false);
        assert!(b.get("context_length_exceeded_behavior").is_none());
        assert!(b.get("stream").is_none());
    }
}
