use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent::{Agent, AgentEvent, Approval, Approver, Class, Outcome, Policy, Tool};
use llm::{
    Cancel, Conversation, Input, LlmError, Reply, Stop, StreamEvent, ToolCall, ToolResult,
    ToolSpec, Usage,
};
use serde_json::{Value, json};

struct Script {
    replies: VecDeque<Reply>,
    inputs: Vec<Input>,
}

impl Conversation for Script {
    fn send(
        &mut self,
        input: Input,
        _cancel: &Cancel,
        on: &mut dyn FnMut(StreamEvent),
    ) -> Result<Reply, LlmError> {
        self.inputs.push(input);
        let reply = self.replies.pop_front().expect("no scripted reply left");
        if !reply.text.is_empty() {
            on(StreamEvent::Text(reply.text.clone()));
        }
        Ok(reply)
    }
}

fn script(replies: Vec<Reply>) -> Script {
    Script {
        replies: replies.into(),
        inputs: Vec::new(),
    }
}

fn reply(stop: Stop, text: &str, calls: Vec<ToolCall>) -> Reply {
    Reply {
        stop,
        text: text.into(),
        calls,
        usage: Usage::default(),
    }
}

fn call(id: &str, name: &str, input: Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        input,
    }
}

struct Fake {
    name: &'static str,
    class: Class,
    delay: Duration,
}

impl Tool for Fake {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.into(),
            description: String::new(),
            schema: json!({"type": "object", "required": ["arg"],
                "properties": {"arg": {"type": "string"}}}),
        }
    }

    fn class(&self, _input: &Value) -> Class {
        self.class
    }

    fn subject(&self, input: &Value) -> String {
        input["arg"].as_str().unwrap_or_default().to_string()
    }

    fn preview(&self, input: &Value) -> Option<String> {
        Some(format!("+{}", input["arg"].as_str().unwrap_or_default()))
    }

    fn run(&self, input: &Value, _cancel: &Cancel) -> Result<String, String> {
        std::thread::sleep(self.delay);
        let arg = input["arg"].as_str().unwrap_or_default();
        if arg == "fail" {
            Err("it failed".into())
        } else {
            Ok(format!("{}:{arg}", self.name))
        }
    }
}

fn tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(Fake {
            name: "read",
            class: Class::Read,
            delay: Duration::from_millis(300),
        }),
        Arc::new(Fake {
            name: "write",
            class: Class::Write,
            delay: Duration::ZERO,
        }),
        Arc::new(Fake {
            name: "run",
            class: Class::Execute,
            delay: Duration::ZERO,
        }),
    ]
}

struct Answer {
    yes: bool,
    asked: Vec<Approval>,
}

impl Approver for Answer {
    fn approve(&mut self, request: &Approval) -> bool {
        self.asked.push(request.clone());
        self.yes
    }
}

fn answer(yes: bool) -> Answer {
    Answer {
        yes,
        asked: Vec::new(),
    }
}

fn results(input: &Input) -> Vec<ToolResult> {
    match input {
        Input::Results(results) => results.clone(),
        other => panic!("expected results, got {other:?}"),
    }
}

#[test]
fn parallel_calls_run_together_and_return_in_order() {
    let mut chat = script(vec![
        reply(
            Stop::Tools,
            "",
            vec![
                call("1", "read", json!({"arg": "a"})),
                call("2", "read", json!({"arg": "b"})),
                call("3", "read", json!({"arg": "fail"})),
            ],
        ),
        reply(Stop::Done, "all read", vec![]),
    ]);
    let agent = Agent::new(tools(), Policy::default(), 10);
    let mut events = Vec::new();
    let started = Instant::now();
    let outcome = agent
        .run(
            &mut chat,
            "go".into(),
            &mut answer(false),
            &Cancel::default(),
            &mut |e| events.push(e),
        )
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_millis(800),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(outcome, Outcome::Done("all read".into()));
    let results = results(&chat.inputs[1]);
    assert_eq!(
        results,
        vec![
            ToolResult::ok("1", "read:a"),
            ToolResult::ok("2", "read:b"),
            ToolResult::error("3", "it failed"),
        ]
    );
    assert!(events.contains(&AgentEvent::Stream(StreamEvent::Text("all read".into()))));
    assert!(events.contains(&AgentEvent::Finished {
        tool: "read".into(),
        ok: false,
        output: "it failed".into()
    }));
}

#[test]
fn writes_ask_and_a_refusal_becomes_an_error_result() {
    let mut chat = script(vec![
        reply(
            Stop::Tools,
            "",
            vec![call("w", "write", json!({"arg": "f.txt"}))],
        ),
        reply(Stop::Done, "ok", vec![]),
    ]);
    let agent = Agent::new(tools(), Policy::default(), 10);
    let mut approver = answer(false);
    agent
        .run(
            &mut chat,
            "go".into(),
            &mut approver,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(
        approver.asked,
        vec![Approval {
            tool: "write".into(),
            subject: "f.txt".into(),
            preview: Some("+f.txt".into()),
        }]
    );
    let results = results(&chat.inputs[1]);
    assert!(results[0].error);
    assert!(results[0].output.contains("declined"));
}

#[test]
fn approved_and_allowed_commands_run() {
    let mut chat = script(vec![
        reply(
            Stop::Tools,
            "",
            vec![
                call("a", "run", json!({"arg": "cargo test"})),
                call("b", "write", json!({"arg": "x"})),
            ],
        ),
        reply(Stop::Done, "", vec![]),
    ]);
    let policy = Policy {
        allow_commands: vec!["cargo test".into()],
        ..Policy::default()
    };
    let agent = Agent::new(tools(), policy, 10);
    let mut approver = answer(true);
    agent
        .run(
            &mut chat,
            "go".into(),
            &mut approver,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(approver.asked.len(), 1);
    assert_eq!(
        results(&chat.inputs[1]),
        vec![
            ToolResult::ok("a", "run:cargo test"),
            ToolResult::ok("b", "write:x")
        ]
    );
}

#[test]
fn bad_input_and_unknown_tools_are_reported_to_the_model() {
    let mut chat = script(vec![
        reply(
            Stop::Tools,
            "",
            vec![
                call("1", "read", Value::String("{\"arg\": ".into())),
                call("2", "nope", json!({})),
                call("3", "read", json!({"arg": 5})),
            ],
        ),
        reply(Stop::Done, "", vec![]),
    ]);
    let agent = Agent::new(tools(), Policy::default(), 10);
    agent
        .run(
            &mut chat,
            "go".into(),
            &mut answer(true),
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    let results = results(&chat.inputs[1]);
    assert!(results.iter().all(|result| result.error));
    assert!(results[0].output.contains("invalid input"));
    assert!(results[1].output.contains("unknown tool"));
}

#[test]
fn stops_are_reported_and_steps_are_limited() {
    let agent = Agent::new(tools(), Policy::default(), 2);
    let mut chat = script(vec![reply(Stop::MaxTokens, "", vec![])]);
    let outcome = agent
        .run(
            &mut chat,
            "go".into(),
            &mut answer(true),
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert!(matches!(outcome, Outcome::Stopped(reason) if reason.contains("output limit")));

    let mut chat = script(vec![reply(Stop::Refused(Some("no".into())), "", vec![])]);
    let outcome = agent
        .run(
            &mut chat,
            "go".into(),
            &mut answer(true),
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(outcome, Outcome::Stopped("the model declined: no".into()));

    let looping = || {
        reply(
            Stop::Tools,
            "",
            vec![call("1", "write", json!({"arg": "x"}))],
        )
    };
    let mut chat = script(vec![looping(), looping(), looping()]);
    let outcome = agent
        .run(
            &mut chat,
            "go".into(),
            &mut answer(true),
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(outcome, Outcome::Stopped("stopped after 2 steps".into()));
    assert_eq!(chat.inputs.len(), 2);
}

#[test]
fn a_paused_turn_continues_without_new_input() {
    let mut chat = script(vec![
        reply(Stop::Paused, "", vec![]),
        reply(Stop::Done, "done", vec![]),
    ]);
    let agent = Agent::new(tools(), Policy::default(), 10);
    agent
        .run(
            &mut chat,
            "go".into(),
            &mut answer(true),
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(chat.inputs[1], Input::Continue);
}

#[test]
fn cancelling_while_tools_run_stops_the_loop() {
    let mut chat = script(vec![reply(
        Stop::Tools,
        "",
        vec![call("1", "read", json!({"arg": "a"}))],
    )]);
    let agent = Agent::new(tools(), Policy::default(), 10);
    let cancel = Cancel::default();
    let trigger = cancel.clone();
    let error = agent
        .run(
            &mut chat,
            "go".into(),
            &mut answer(true),
            &cancel,
            &mut |event| {
                if matches!(event, AgentEvent::Running { .. }) {
                    trigger.cancel();
                }
            },
        )
        .unwrap_err();
    assert_eq!(error, LlmError::Cancelled);
}
