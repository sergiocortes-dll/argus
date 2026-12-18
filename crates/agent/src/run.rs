use std::sync::Arc;
use std::thread;

use llm::{
    Cancel, Conversation, Input, LlmError, Stop, StreamEvent, ToolCall, ToolResult, ToolSpec, Usage,
};
use serde_json::Value;

use crate::policy::{Class, Decision, Policy};
use crate::schema::validate;

pub const MAX_OUTPUT: usize = 30_000;

pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;
    fn class(&self, input: &Value) -> Class;
    fn subject(&self, input: &Value) -> String;
    fn preview(&self, _input: &Value) -> Option<String> {
        None
    }
    fn run(&self, input: &Value, cancel: &Cancel) -> Result<String, String>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub tool: String,
    pub subject: String,
    pub preview: Option<String>,
}

pub trait Approver {
    fn approve(&mut self, request: &Approval) -> bool;
}

#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    Stream(StreamEvent),
    Running {
        tool: String,
        subject: String,
    },
    Finished {
        tool: String,
        ok: bool,
        output: String,
    },
    Denied {
        tool: String,
        reason: String,
    },
    Usage(Usage),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done(String),
    Stopped(String),
}

pub struct Agent {
    tools: Vec<Arc<dyn Tool>>,
    policy: Policy,
    max_steps: usize,
}

enum Plan {
    Run(Arc<dyn Tool>),
    Reply(ToolResult),
}

impl Agent {
    pub fn new(tools: Vec<Arc<dyn Tool>>, policy: Policy, max_steps: usize) -> Self {
        Self {
            tools,
            policy,
            max_steps,
        }
    }

    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools.iter().map(|tool| tool.spec()).collect()
    }

    pub fn run(
        &self,
        chat: &mut dyn Conversation,
        prompt: String,
        approver: &mut dyn Approver,
        cancel: &Cancel,
        on: &mut dyn FnMut(AgentEvent),
    ) -> Result<Outcome, LlmError> {
        let mut input = Input::Text(prompt);
        for _ in 0..self.max_steps {
            let reply = chat.send(input, cancel, &mut |event| on(AgentEvent::Stream(event)))?;
            on(AgentEvent::Usage(reply.usage));
            input = match reply.stop {
                Stop::Done => return Ok(Outcome::Done(reply.text)),
                Stop::Paused => Input::Continue,
                Stop::Tools if reply.calls.is_empty() => return Ok(Outcome::Done(reply.text)),
                Stop::Tools => Input::Results(self.call(&reply.calls, approver, cancel, on)?),
                Stop::MaxTokens => {
                    return Ok(Outcome::Stopped("the answer hit the output limit".into()));
                }
                Stop::Refused(reason) => {
                    return Ok(Outcome::Stopped(match reason {
                        Some(reason) => format!("the model declined: {reason}"),
                        None => "the model declined".into(),
                    }));
                }
                Stop::Other(reason) => return Ok(Outcome::Stopped(reason)),
            };
        }
        Ok(Outcome::Stopped(format!(
            "stopped after {} steps",
            self.max_steps
        )))
    }

    fn call(
        &self,
        calls: &[ToolCall],
        approver: &mut dyn Approver,
        cancel: &Cancel,
        on: &mut dyn FnMut(AgentEvent),
    ) -> Result<Vec<ToolResult>, LlmError> {
        let plans: Vec<Plan> = calls
            .iter()
            .map(|call| self.plan(call, approver, on))
            .collect();
        if cancel.cancelled() {
            return Err(LlmError::Cancelled);
        }
        let outputs: Vec<Option<Result<String, String>>> = thread::scope(|scope| {
            let handles: Vec<_> = plans
                .iter()
                .zip(calls)
                .map(|(plan, call)| match plan {
                    Plan::Run(tool) => Some(scope.spawn(move || tool.run(&call.input, cancel))),
                    Plan::Reply(_) => None,
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle.map(|handle| {
                        handle
                            .join()
                            .unwrap_or_else(|_| Err("the tool crashed".into()))
                    })
                })
                .collect()
        });
        if cancel.cancelled() {
            return Err(LlmError::Cancelled);
        }
        Ok(plans
            .into_iter()
            .zip(outputs)
            .zip(calls)
            .map(|((plan, output), call)| match (plan, output) {
                (Plan::Reply(result), _) => result,
                (Plan::Run(_), output) => {
                    let (ok, text) = match output.unwrap_or_else(|| Err("not run".into())) {
                        Ok(text) => (true, clip(text)),
                        Err(text) => (false, clip(text)),
                    };
                    on(AgentEvent::Finished {
                        tool: call.name.clone(),
                        ok,
                        output: text.clone(),
                    });
                    if ok {
                        ToolResult::ok(&call.id, text)
                    } else {
                        ToolResult::error(&call.id, text)
                    }
                }
            })
            .collect())
    }

    fn plan(
        &self,
        call: &ToolCall,
        approver: &mut dyn Approver,
        on: &mut dyn FnMut(AgentEvent),
    ) -> Plan {
        let Some(tool) = self.tools.iter().find(|tool| tool.spec().name == call.name) else {
            return Plan::Reply(ToolResult::error(
                &call.id,
                format!("unknown tool \"{}\"", call.name),
            ));
        };
        if let Err(problem) = validate(&tool.spec().schema, &call.input) {
            return Plan::Reply(ToolResult::error(
                &call.id,
                format!("invalid input: {problem}"),
            ));
        }
        let subject = tool.subject(&call.input);
        let decision = match self.policy.decide(tool.class(&call.input), &subject) {
            Decision::Ask => {
                let request = Approval {
                    tool: call.name.clone(),
                    subject: subject.clone(),
                    preview: tool.preview(&call.input),
                };
                if approver.approve(&request) {
                    Decision::Allow
                } else {
                    Decision::Deny("the user declined this call".into())
                }
            }
            other => other,
        };
        match decision {
            Decision::Deny(reason) => {
                on(AgentEvent::Denied {
                    tool: call.name.clone(),
                    reason: reason.clone(),
                });
                Plan::Reply(ToolResult::error(&call.id, reason))
            }
            _ => {
                on(AgentEvent::Running {
                    tool: call.name.clone(),
                    subject,
                });
                Plan::Run(tool.clone())
            }
        }
    }
}

fn clip(text: String) -> String {
    if text.len() <= MAX_OUTPUT {
        return text;
    }
    let mut end = MAX_OUTPUT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{}\n[output truncated: {} of {} bytes shown]",
        &text[..end],
        end,
        text.len()
    )
}
