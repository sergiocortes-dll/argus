use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use llm::{
    Cancel, Conversation, Input, LlmError, LlmProvider, Reply, Stop, StreamEvent, ToolCall,
    ToolSpec, Usage,
};
use serde_json::Value;

pub(crate) struct Scripted {
    replies: Arc<Mutex<VecDeque<Reply>>>,
}

static FOR_COMMANDS: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

// The commands of a UI script run in this process, where the variable cannot be set.
pub(crate) fn set_for_commands(path: &Path) {
    if let Ok(mut set) = FOR_COMMANDS.lock() {
        *set = Some(path.to_owned());
    }
}

pub(crate) fn for_commands() -> Option<std::path::PathBuf> {
    let set = FOR_COMMANDS.lock().ok().and_then(|set| set.clone());
    set.or_else(|| std::env::var_os("ARGUS_SCRIPTED_LLM").map(Into::into))
}

impl Scripted {
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        let items: Vec<Value> = serde_json::from_str(&text).context("a JSON array of replies")?;
        let mut replies = VecDeque::new();
        for (turn, item) in items.iter().enumerate() {
            let calls: Vec<ToolCall> = item["calls"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(n, call)| ToolCall {
                    id: format!("call_{turn}_{n}"),
                    name: call["name"].as_str().unwrap_or_default().to_string(),
                    input: call["input"].clone(),
                })
                .collect();
            let stop = match item["stop"].as_str() {
                None if calls.is_empty() => Stop::Done,
                None => Stop::Tools,
                Some("refusal") => Stop::Refused(item["reason"].as_str().map(str::to_string)),
                Some("max_tokens") => Stop::MaxTokens,
                Some(other) => bail!("unknown stop {other:?}"),
            };
            replies.push_back(Reply {
                stop,
                text: item["text"].as_str().unwrap_or_default().to_string(),
                calls,
                usage: Usage {
                    input: 100,
                    output: 10,
                    ..Usage::default()
                },
            });
        }
        Ok(Self {
            replies: Arc::new(Mutex::new(replies)),
        })
    }
}

impl LlmProvider for Scripted {
    fn start(&self, _system: &str, _tools: &[ToolSpec]) -> Box<dyn Conversation> {
        Box::new(ScriptedChat {
            replies: self.replies.clone(),
        })
    }
}

struct ScriptedChat {
    replies: Arc<Mutex<VecDeque<Reply>>>,
}

impl Conversation for ScriptedChat {
    fn send(
        &mut self,
        _input: Input,
        cancel: &Cancel,
        on: &mut dyn FnMut(StreamEvent),
    ) -> Result<Reply, LlmError> {
        let reply = self
            .replies
            .lock()
            .map_err(|_| LlmError::Api("poisoned".into()))?
            .pop_front()
            .ok_or_else(|| LlmError::Api("the fake model has no reply left".into()))?;
        for word in reply.text.split_inclusive(' ') {
            if cancel.cancelled() {
                return Err(LlmError::Cancelled);
            }
            on(StreamEvent::Text(word.to_string()));
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for call in &reply.calls {
            on(StreamEvent::ToolStarted(call.name.clone()));
        }
        Ok(reply)
    }
}
