use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub input: Value,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub id: String,
    pub output: String,
    pub error: bool,
}

impl ToolResult {
    pub fn ok(id: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            output: output.into(),
            error: false,
        }
    }

    pub fn error(id: impl Into<String>, output: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            output: output.into(),
            error: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Text(String),
    Results(Vec<ToolResult>),
    Continue,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    Text(String),
    Thinking(String),
    ToolStarted(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    Done,
    Tools,
    MaxTokens,
    Refused(Option<String>),
    Paused,
    Other(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Usage {
    pub fn add(&mut self, other: Usage) {
        self.input += other.input;
        self.output += other.output;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub stop: Stop,
    pub text: String,
    pub calls: Vec<ToolCall>,
    pub usage: Usage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LlmError {
    Auth(String),
    RateLimited(String),
    Overloaded(String),
    Network(String),
    Api(String),
    Cancelled,
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth(message) => write!(f, "authentication failed: {message}"),
            Self::RateLimited(message) => write!(f, "rate limited: {message}"),
            Self::Overloaded(message) => write!(f, "the model is overloaded: {message}"),
            Self::Network(message) => write!(f, "network error: {message}"),
            Self::Api(message) => write!(f, "{message}"),
            Self::Cancelled => f.write_str("cancelled"),
        }
    }
}

impl std::error::Error for LlmError {}

#[derive(Clone, Debug, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

pub trait Conversation: Send {
    fn send(
        &mut self,
        input: Input,
        cancel: &Cancel,
        on: &mut dyn FnMut(StreamEvent),
    ) -> Result<Reply, LlmError>;
}

pub trait LlmProvider: Send + Sync {
    fn start(&self, system: &str, tools: &[ToolSpec]) -> Box<dyn Conversation>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_is_shared_between_clones() {
        let cancel = Cancel::default();
        let other = cancel.clone();
        assert!(!other.cancelled());
        cancel.cancel();
        assert!(other.cancelled());
    }

    #[test]
    fn usage_adds_up() {
        let mut total = Usage::default();
        total.add(Usage {
            input: 3,
            output: 2,
            cache_read: 1,
            cache_write: 4,
        });
        total.add(Usage {
            input: 1,
            ..Usage::default()
        });
        assert_eq!(total.input, 4);
        assert_eq!(total.cache_write, 4);
    }
}
