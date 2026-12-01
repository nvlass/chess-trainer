//! LLM layer: providers behind one trait, tool schemas over `trainer-core`,
//! and the tool-calling loop. The model only interprets the user's intent and
//! narrates tool results; it never calculates chess itself.

pub mod bench;
pub mod lang;
pub mod models;
pub mod modes;
pub mod openai;
pub mod provider;
pub mod session;
pub mod tools;

pub use openai::{OpenAiCompatible, OpenAiConfig};
pub use provider::{LlmError, Provider};
pub use session::{Event, Session};
