use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use llm::{
    Cancel, Conversation, Input, LlmError, LlmProvider, Reply, Stop, StreamEvent, ToolCall,
    ToolSpec, Usage,
};
use serde_json::{Value, json};
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

#[derive(Clone, Debug)]
pub struct OpenAiConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
}

pub struct OpenAi {
    agent: Agent,
    config: OpenAiConfig,
}

impl OpenAi {
    pub fn new(config: OpenAiConfig) -> Self {
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        let agent = Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .user_agent("argus")
            .tls_config(tls)
            .build()
            .into();
        Self { agent, config }
    }
}

impl LlmProvider for OpenAi {
    fn start(&self, system: &str, tools: &[ToolSpec]) -> Box<dyn Conversation> {
        let mut messages = Vec::new();
        if !system.is_empty() {
            messages.push(json!({"role": "system", "content": system}));
        }
        let tools = tools
            .iter()
            .map(|tool| {
                json!({"type": "function", "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.schema,
                }})
            })
            .collect();
        Box::new(Chat {
            agent: self.agent.clone(),
            config: self.config.clone(),
            messages,
            tools,
        })
    }
}

struct Chat {
    agent: Agent,
    config: OpenAiConfig,
    messages: Vec<Value>,
    tools: Vec<Value>,
}

impl Conversation for Chat {
    fn send(
        &mut self,
        input: Input,
        cancel: &Cancel,
        on: &mut dyn FnMut(StreamEvent),
    ) -> Result<Reply, LlmError> {
        let mut messages = self.messages.clone();
        match input {
            Input::Text(text) => messages.push(json!({"role": "user", "content": text})),
            Input::Results(results) => messages.extend(results.into_iter().map(|result| {
                let content = if result.error {
                    format!("Error: {}", result.output)
                } else {
                    result.output
                };
                json!({"role": "tool", "tool_call_id": result.id, "content": content})
            })),
            Input::Continue => {}
        }
        let mut body = json!({
            "model": self.config.model,
            "messages": messages,
            "stream": true,
            "stream_options": {"include_usage": true},
        });
        if !self.tools.is_empty() {
            body["tools"] = Value::Array(self.tools.clone());
        }
        let lines = self.open(body)?;
        let mut turn = Turn::default();
        loop {
            let line = match lines.recv_timeout(Duration::from_millis(50)) {
                Ok(line) => line?,
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.cancelled() {
                        return Err(LlmError::Cancelled);
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
            };
            if cancel.cancelled() {
                return Err(LlmError::Cancelled);
            }
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                break;
            }
            let chunk: Value = serde_json::from_str(data)
                .map_err(|error| LlmError::Api(format!("bad stream chunk: {error}")))?;
            if let Some(error) = chunk.get("error") {
                return Err(LlmError::Api(error.to_string()));
            }
            turn.absorb(&chunk, on);
        }
        let (reply, message) = turn.finish()?;
        if let Some(message) = message {
            messages.push(message);
        }
        self.messages = messages;
        Ok(reply)
    }
}

impl Chat {
    fn open(&self, body: Value) -> Result<mpsc::Receiver<Result<String, LlmError>>, LlmError> {
        let url = format!(
            "{}/chat/completions",
            self.config.base_url.trim_end_matches('/')
        );
        let mut request = self
            .agent
            .post(&url)
            .header("Accept", "text/event-stream")
            .header("Content-Type", "application/json");
        if let Some(key) = &self.config.api_key {
            request = request.header("Authorization", &format!("Bearer {key}"));
        }
        let response = request
            .send(body.to_string())
            .map_err(|error| LlmError::Network(error.to_string()))?;
        let status = response.status().as_u16();
        if status != 200 {
            let text = response
                .into_body()
                .read_to_string()
                .unwrap_or_default()
                .chars()
                .take(500)
                .collect::<String>();
            return Err(match status {
                401 | 403 => LlmError::Auth(text),
                429 => LlmError::RateLimited(text),
                503 | 529 => LlmError::Overloaded(text),
                _ => LlmError::Api(format!("HTTP {status}: {text}")),
            });
        }
        let (sender, receiver) = mpsc::channel();
        let reader = BufReader::new(response.into_body().into_reader());
        thread::spawn(move || {
            for line in reader.lines() {
                let line = line.map_err(|error| LlmError::Network(error.to_string()));
                let failed = line.is_err();
                if sender.send(line).is_err() || failed {
                    return;
                }
            }
        });
        Ok(receiver)
    }
}

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Turn {
    text: String,
    calls: BTreeMap<u64, Call>,
    finish: Option<String>,
    usage: Usage,
}

impl Turn {
    fn absorb(&mut self, chunk: &Value, on: &mut dyn FnMut(StreamEvent)) {
        if let Some(usage) = chunk.get("usage").filter(|usage| usage.is_object()) {
            let cached = usage["prompt_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(0);
            self.usage = Usage {
                input: usage["prompt_tokens"].as_u64().unwrap_or(0),
                output: usage["completion_tokens"].as_u64().unwrap_or(0),
                cache_read: cached,
                cache_write: 0,
            };
        }
        let Some(choice) = chunk["choices"].get(0) else {
            return;
        };
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.finish = Some(reason.to_string());
        }
        let delta = &choice["delta"];
        for key in ["reasoning", "reasoning_content"] {
            if let Some(text) = delta[key].as_str().filter(|text| !text.is_empty()) {
                on(StreamEvent::Thinking(text.to_string()));
            }
        }
        if let Some(text) = delta["content"].as_str().filter(|text| !text.is_empty()) {
            self.text.push_str(text);
            on(StreamEvent::Text(text.to_string()));
        }
        for (position, part) in delta["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let index = part["index"].as_u64().unwrap_or(position as u64);
            let call = self.calls.entry(index).or_default();
            if let Some(id) = part["id"].as_str() {
                call.id = id.to_string();
            }
            let function = &part["function"];
            if let Some(name) = function["name"].as_str()
                && call.name.is_empty()
            {
                call.name = name.to_string();
                on(StreamEvent::ToolStarted(name.to_string()));
            }
            match &function["arguments"] {
                Value::String(piece) => call.arguments.push_str(piece),
                Value::Object(_) => call.arguments = function["arguments"].to_string(),
                _ => {}
            }
        }
    }

    fn finish(self) -> Result<(Reply, Option<Value>), LlmError> {
        let stop = match self.finish.as_deref() {
            Some("stop") => Stop::Done,
            Some("tool_calls") | Some("function_call") => Stop::Tools,
            Some("length") => Stop::MaxTokens,
            Some("content_filter") => Stop::Refused(None),
            Some(other) => Stop::Other(other.to_string()),
            None if !self.calls.is_empty() => Stop::Tools,
            None => return Err(LlmError::Network("the stream ended early".to_string())),
        };
        let stop = if stop == Stop::Done && !self.calls.is_empty() {
            Stop::Tools
        } else {
            stop
        };
        let calls: Vec<(String, Call)> = self
            .calls
            .into_values()
            .enumerate()
            .map(|(n, call)| {
                let id = if call.id.is_empty() {
                    format!("call_{n}")
                } else {
                    call.id.clone()
                };
                (id, call)
            })
            .collect();
        let mut message = None;
        if matches!(stop, Stop::Done | Stop::Tools) {
            let mut assistant = json!({"role": "assistant", "content": self.text});
            if !calls.is_empty() {
                assistant["tool_calls"] = calls
                    .iter()
                    .map(|(id, call)| {
                        json!({"id": id, "type": "function",
                            "function": {"name": call.name, "arguments": call.arguments}})
                    })
                    .collect();
            }
            message = Some(assistant);
        }
        let calls = if stop == Stop::Tools {
            calls
                .into_iter()
                .map(|(id, call)| ToolCall {
                    input: if call.arguments.trim().is_empty() {
                        json!({})
                    } else {
                        serde_json::from_str(&call.arguments)
                            .unwrap_or(Value::String(call.arguments.clone()))
                    },
                    id,
                    name: call.name,
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok((
            Reply {
                stop,
                text: self.text,
                calls,
                usage: self.usage,
            },
            message,
        ))
    }
}
