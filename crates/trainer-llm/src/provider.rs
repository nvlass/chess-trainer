//! Provider-neutral chat types and the trait every backend implements.

use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("HTTP request failed: {0}")]
    Http(String),
    #[error("provider returned HTTP {status}: {body}")]
    Status { status: u16, body: String },
    #[error("could not parse provider response: {0}")]
    Parse(String),
    #[error("provider response contained no choices")]
    Empty,
    #[error("LLM not configured: {0}")]
    Config(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON text as the model produced it; may be malformed.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    System(String),
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<ToolCall>,
    },
    Tool {
        call_id: String,
        name: String,
        content: String,
    },
}

#[derive(Debug, Clone)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    /// JSON Schema for the arguments object.
    pub parameters: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    /// Tools stay declared (some servers reject tool messages otherwise) but
    /// the model must answer in text.
    None,
}

pub struct ChatRequest<'a> {
    pub messages: &'a [Message],
    pub tools: &'a [ToolSpec],
    pub tool_choice: ToolChoice,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Part of `prompt_tokens` served from the provider's prompt cache
    /// (billed at a discount). 0 when the provider does not report it.
    pub cached_prompt_tokens: u64,
    /// Part of `completion_tokens` spent on hidden reasoning.
    pub reasoning_tokens: u64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.cached_prompt_tokens += other.cached_prompt_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
    }

    /// `self - before`, for the usage of one exchange.
    pub fn since(self, before: Usage) -> Usage {
        Usage {
            prompt_tokens: self.prompt_tokens - before.prompt_tokens,
            completion_tokens: self.completion_tokens - before.completion_tokens,
            cached_prompt_tokens: self.cached_prompt_tokens - before.cached_prompt_tokens,
            reasoning_tokens: self.reasoning_tokens - before.reasoning_tokens,
        }
    }
}

/// USD per 1M tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Prices {
    pub input: f64,
    /// Cached input; when unknown, the same as `input`.
    #[serde(default)]
    pub cached_input: Option<f64>,
    pub output: f64,
}

impl Prices {
    pub fn cost(&self, u: Usage) -> f64 {
        let cached = u.cached_prompt_tokens.min(u.prompt_tokens);
        let uncached = u.prompt_tokens - cached;
        (uncached as f64 * self.input
            + cached as f64 * self.cached_input.unwrap_or(self.input)
            + u.completion_tokens as f64 * self.output)
            / 1e6
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatResponse {
    /// Visible text, with any reasoning stripped.
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub finish_reason: Option<String>,
    pub usage: Option<Usage>,
}

pub trait Provider: Send {
    fn name(&self) -> String;

    /// One complete, non-streamed turn.
    fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError>;

    /// A streamed turn: visible text is passed to `on_text` as it arrives;
    /// the full response (including any tool calls) is returned at the end.
    fn chat_stream(
        &self,
        req: &ChatRequest,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<ChatResponse, LlmError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_bills_cached_input_at_its_own_price() {
        let p = Prices {
            input: 0.30,
            cached_input: Some(0.006),
            output: 1.20,
        };
        let u = Usage {
            prompt_tokens: 1_000_000,
            completion_tokens: 100_000,
            cached_prompt_tokens: 900_000,
            reasoning_tokens: 0,
        };
        // 100k uncached * 0.30 + 900k cached * 0.006 + 100k out * 1.20, per 1M.
        assert!((p.cost(u) - (0.03 + 0.0054 + 0.12)).abs() < 1e-9);
        let no_cache_price = Prices {
            cached_input: None,
            ..p
        };
        assert!((no_cache_price.cost(u) - (0.30 + 0.12)).abs() < 1e-9);
    }
}
