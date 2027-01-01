use std::collections::HashMap;
use std::process::Command;

use agent::{AgentEvent, Outcome};
use llm::{LlmError, StreamEvent, Usage};
use serde_json::Value;

use crate::{CliEngine, Request, State, clip, subject};

#[derive(Default)]
pub(crate) struct Tools(HashMap<String, String>);

pub(crate) fn args(cmd: &mut Command, engine: &CliEngine, request: &Request) {
    cmd.args(["-p", "--output-format", "stream-json", "--verbose"]);
    if !request.system.is_empty() {
        cmd.args(["--append-system-prompt", request.system]);
    }
    if let Some(model) = &engine.model {
        cmd.args(["--model", model]);
    }
    if let Some(session) = request.resume {
        cmd.args(["--resume", session]);
        if request.fork {
            cmd.arg("--fork-session");
        }
    }
    let policy = request.policy;
    let mode = if policy.read_only {
        "default"
    } else {
        "acceptEdits"
    };
    cmd.args(["--permission-mode", mode]);
    let denied: Vec<String> = policy
        .deny
        .iter()
        .map(|rule| rule.trim().trim_matches('/'))
        .filter(|rule| !rule.is_empty())
        .flat_map(|rule| {
            [
                format!("Read(**/{rule}/**)"),
                format!("Edit(**/{rule}/**)"),
                format!("Read(**/{rule})"),
                format!("Edit(**/{rule})"),
                format!("Bash(*{rule}*)"),
            ]
        })
        .collect();
    let denied: Vec<String> = if policy.read_only {
        ["Edit", "Write", "NotebookEdit"]
            .map(String::from)
            .into_iter()
            .chain(denied)
            .collect()
    } else {
        denied
    };
    if !denied.is_empty() {
        cmd.arg(format!("--disallowedTools={}", denied.join(",")));
    }
    let mut servers = serde_json::Map::new();
    if let Some(mcp) = request.mcp {
        let env: serde_json::Map<String, serde_json::Value> = mcp
            .env
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::from(v.clone())))
            .collect();
        servers.insert(
            "argus".into(),
            serde_json::json!({"type": "stdio", "command": mcp.command, "args": mcp.args, "env": env}),
        );
    }
    if request.mcp.is_some_and(|mcp| mcp.approve) {
        cmd.args(["--permission-prompt-tool", "mcp__argus__approve"]);
    }
    cmd.args([
        "--strict-mcp-config",
        "--mcp-config",
        &serde_json::json!({ "mcpServers": servers }).to_string(),
    ]);
    let allowed: Vec<String> = policy
        .allow_commands
        .iter()
        .filter(|_| !policy.read_only)
        .map(|command| command.trim())
        .filter(|command| !command.is_empty())
        .map(|command| format!("Bash({command}:*)"))
        .chain(
            request
                .mcp
                .into_iter()
                .flat_map(|mcp| mcp.allowed.iter().map(|tool| format!("mcp__argus__{tool}"))),
        )
        .collect();
    if !allowed.is_empty() {
        cmd.arg(format!("--allowedTools={}", allowed.join(",")));
    }
}

pub(crate) fn line(
    line: &str,
    state: &mut State,
    tools: &mut Tools,
    on: &mut dyn FnMut(AgentEvent),
) {
    let Ok(event) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if let Some(session) = event["session_id"].as_str() {
        state.session = Some(session.to_string());
    }
    match event["type"].as_str() {
        Some("assistant") => {
            for block in event["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("text") => {
                        let text = block["text"].as_str().unwrap_or_default();
                        if !text.is_empty() {
                            state.text = text.to_string();
                            on(AgentEvent::Stream(StreamEvent::Text(format!("{text}\n"))));
                        }
                    }
                    Some("thinking") => {
                        let text = block["thinking"].as_str().unwrap_or_default();
                        if !text.is_empty() {
                            on(AgentEvent::Stream(StreamEvent::Thinking(text.to_string())));
                        }
                    }
                    Some("tool_use") => {
                        let name = block["name"].as_str().unwrap_or("tool").to_string();
                        if let Some(id) = block["id"].as_str() {
                            tools.0.insert(id.to_string(), name.clone());
                        }
                        on(AgentEvent::Running {
                            tool: name,
                            subject: subject(&block["input"]),
                        });
                    }
                    _ => {}
                }
            }
        }
        Some("user") => {
            for block in event["message"]["content"].as_array().into_iter().flatten() {
                if block["type"] != "tool_result" {
                    continue;
                }
                let id = block["tool_use_id"].as_str().unwrap_or_default();
                let tool = tools.0.get(id).cloned().unwrap_or_else(|| "tool".into());
                on(AgentEvent::Finished {
                    tool,
                    ok: !block["is_error"].as_bool().unwrap_or(false),
                    output: content_text(&block["content"]),
                });
            }
        }
        Some("result") => {
            for denial in event["permission_denials"].as_array().into_iter().flatten() {
                on(AgentEvent::Denied {
                    tool: denial["tool_name"].as_str().unwrap_or("tool").to_string(),
                    reason: format!("was not allowed: {}", subject(&denial["tool_input"])),
                });
            }
            let usage = &event["usage"];
            on(AgentEvent::Usage(Usage {
                input: usage["input_tokens"].as_u64().unwrap_or(0),
                output: usage["output_tokens"].as_u64().unwrap_or(0),
                cache_read: usage["cache_read_input_tokens"].as_u64().unwrap_or(0),
                cache_write: usage["cache_creation_input_tokens"].as_u64().unwrap_or(0),
            }));
            let text = event["result"].as_str().unwrap_or_default().to_string();
            state.result = Some(match event["subtype"].as_str() {
                Some("success") if !event["is_error"].as_bool().unwrap_or(false) => {
                    Ok(Outcome::Done(text))
                }
                Some("error_max_turns") => Ok(Outcome::Stopped("reached the turn limit".into())),
                Some(other) if text.is_empty() => Err(LlmError::Api(other.replace('_', " "))),
                _ => Err(LlmError::Api(clip(&text, 400))),
            });
        }
        _ => {}
    }
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}
