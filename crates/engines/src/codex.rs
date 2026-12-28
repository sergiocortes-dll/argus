use std::process::Command;

use agent::{AgentEvent, Outcome};
use llm::{LlmError, StreamEvent, Usage};
use serde_json::Value;

use crate::{CliEngine, Request, State, subject};

pub(crate) fn args(cmd: &mut Command, engine: &CliEngine, request: &Request) {
    cmd.arg("exec");
    if let Some(session) = request.resume {
        cmd.args(["resume", session]);
    }
    cmd.args(["--json", "--skip-git-repo-check"]);
    let sandbox = if request.policy.read_only {
        "read-only"
    } else {
        "workspace-write"
    };
    cmd.args(["--sandbox", sandbox]);
    if let Some(model) = &engine.model {
        cmd.args(["--model", model]);
    }
    cmd.arg("-");
}

pub(crate) fn line(line: &str, state: &mut State, on: &mut dyn FnMut(AgentEvent)) {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return;
    };
    match event["type"].as_str() {
        Some("thread.started") => {
            state.session = event["thread_id"].as_str().map(str::to_string);
        }
        Some("item.started") => {
            let item = &event["item"];
            if let Some(tool) = tool_name(item) {
                on(AgentEvent::Running {
                    tool: tool.to_string(),
                    subject: item_subject(item),
                });
            }
        }
        Some("item.completed") => {
            let item = &event["item"];
            match item["type"].as_str() {
                Some("agent_message") => {
                    let text = item["text"].as_str().unwrap_or_default();
                    state.text = text.to_string();
                    on(AgentEvent::Stream(StreamEvent::Text(format!("{text}\n"))));
                }
                Some("reasoning") => {
                    let text = item["text"].as_str().unwrap_or_default();
                    on(AgentEvent::Stream(StreamEvent::Thinking(text.to_string())));
                }
                _ => {
                    if let Some(tool) = tool_name(item) {
                        let ok = item["status"].as_str() != Some("failed")
                            && item["exit_code"].as_i64().is_none_or(|code| code == 0);
                        let output = item["aggregated_output"]
                            .as_str()
                            .map(str::to_string)
                            .unwrap_or_else(|| item_subject(item));
                        on(AgentEvent::Finished {
                            tool: tool.to_string(),
                            ok,
                            output,
                        });
                    }
                }
            }
        }
        Some("turn.completed") => {
            let usage = &event["usage"];
            on(AgentEvent::Usage(Usage {
                input: usage["input_tokens"].as_u64().unwrap_or(0),
                output: usage["output_tokens"].as_u64().unwrap_or(0),
                cache_read: usage["cached_input_tokens"].as_u64().unwrap_or(0),
                cache_write: 0,
            }));
            state.result = Some(Ok(Outcome::Done(state.text.clone())));
        }
        Some("turn.failed") => {
            let message = event["error"]["message"].as_str().unwrap_or("turn failed");
            state.result = Some(Err(LlmError::Api(message.to_string())));
        }
        Some("error") => {
            let message = event["message"].as_str().unwrap_or("error");
            state.result = Some(Err(LlmError::Api(message.to_string())));
        }
        _ => {}
    }
}

fn tool_name(item: &Value) -> Option<&'static str> {
    match item["type"].as_str()? {
        "command_execution" => Some("command"),
        "file_change" => Some("file_change"),
        "mcp_tool_call" => Some("mcp"),
        "web_search" => Some("web_search"),
        _ => None,
    }
}

fn item_subject(item: &Value) -> String {
    if let Some(changes) = item["changes"].as_array() {
        return changes
            .iter()
            .filter_map(|change| {
                let path = change["path"].as_str()?;
                Some(format!(
                    "{} {path}",
                    change["kind"].as_str().unwrap_or("edit")
                ))
            })
            .collect::<Vec<_>>()
            .join(", ");
    }
    if let Some(tool) = item["tool"].as_str() {
        return format!("{} {tool}", item["server"].as_str().unwrap_or_default());
    }
    subject(item)
}
