use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use llm::{Cancel, Input, LlmError, LlmProvider, Stop, StreamEvent, ToolResult, ToolSpec};
use llm_infra::{Anthropic, AnthropicConfig};
use serde_json::{Value, json};

enum Reply {
    Sse(Vec<Value>),
    Status(u16, Value),
    Hang(Vec<Value>),
}

struct Seen {
    headers: String,
    body: Value,
}

fn serve(replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    thread::spawn(move || {
        for reply in replies {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut headers = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(value) = lower.strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                headers.push_str(&lower);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock().unwrap().push(Seen {
                headers,
                body: serde_json::from_slice(&body).unwrap(),
            });
            let mut stream = stream;
            match reply {
                Reply::Sse(events) => {
                    write!(stream, "{}", sse_head()).unwrap();
                    stream.write_all(sse(&events).as_bytes()).unwrap();
                }
                Reply::Status(code, body) => {
                    let body = body.to_string();
                    write!(
                        stream,
                        "HTTP/1.1 {code} Error\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
                Reply::Hang(events) => {
                    write!(stream, "{}", sse_head()).unwrap();
                    stream.write_all(sse(&events).as_bytes()).unwrap();
                    stream.flush().unwrap();
                    thread::sleep(Duration::from_secs(5));
                }
            }
        }
    });
    (url, seen)
}

fn sse_head() -> &'static str {
    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
}

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| {
            format!(
                "event: {}\ndata: {event}\n\n",
                event["type"].as_str().unwrap()
            )
        })
        .collect()
}

fn start(input: u64) -> Value {
    json!({"type": "message_start", "message": {
        "id": "msg_1", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
        "content": [], "stop_reason": null, "stop_sequence": null,
        "usage": {"input_tokens": input, "output_tokens": 1}}})
}

fn block(index: u64, block: Value) -> Value {
    json!({"type": "content_block_start", "index": index, "content_block": block})
}

fn delta(index: u64, delta: Value) -> Value {
    json!({"type": "content_block_delta", "index": index, "delta": delta})
}

fn stop_block(index: u64) -> Value {
    json!({"type": "content_block_stop", "index": index})
}

fn end(reason: &str, extra: Value) -> Vec<Value> {
    let mut delta = json!({"stop_reason": reason, "stop_sequence": null});
    if let Value::Object(fields) = extra {
        delta.as_object_mut().unwrap().extend(fields);
    }
    vec![
        json!({"type": "message_delta", "delta": delta,
            "usage": {"output_tokens": 20, "cache_read_input_tokens": 7, "cache_creation_input_tokens": 3}}),
        json!({"type": "message_stop"}),
    ]
}

fn text_reply(text: &str) -> Reply {
    let mut events = vec![
        start(5),
        block(0, json!({"type": "text", "text": ""})),
        delta(0, json!({"type": "text_delta", "text": text})),
        stop_block(0),
    ];
    events.extend(end("end_turn", json!({})));
    Reply::Sse(events)
}

fn provider(url: &str) -> Anthropic {
    Anthropic::new(AnthropicConfig {
        api_key: Some("test-key".to_string()),
        base_url: Some(url.to_string()),
        max_retries: Some(0),
        ..AnthropicConfig::default()
    })
    .unwrap()
}

fn read_file_tool() -> ToolSpec {
    ToolSpec {
        name: "read_file".to_string(),
        description: "Read a file".to_string(),
        schema: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
    }
}

#[test]
fn a_tool_turn_streams_and_echoes_history_unchanged() {
    let mut first = vec![
        start(10),
        block(
            0,
            json!({"type": "thinking", "thinking": "", "signature": ""}),
        ),
        delta(0, json!({"type": "thinking_delta", "thinking": "Plan it"})),
        delta(0, json!({"type": "signature_delta", "signature": "sig-1"})),
        stop_block(0),
        block(1, json!({"type": "text", "text": ""})),
        delta(1, json!({"type": "text_delta", "text": "Reading"})),
        stop_block(1),
        block(
            2,
            json!({"type": "tool_use", "id": "tu_1", "name": "read_file", "input": {}}),
        ),
        delta(
            2,
            json!({"type": "input_json_delta", "partial_json": "{\"path\": "}),
        ),
        delta(
            2,
            json!({"type": "input_json_delta", "partial_json": "\"a.txt\"}"}),
        ),
        stop_block(2),
    ];
    first.extend(end("tool_use", json!({})));
    let (url, seen) = serve(vec![Reply::Sse(first), text_reply("It says hi.")]);
    let anthropic = provider(&url);
    let mut chat = anthropic.start("Be brief.", &[read_file_tool()]);

    let mut events = Vec::new();
    let reply = chat
        .send(
            Input::Text("What is in a.txt?".into()),
            &Cancel::default(),
            &mut |e| events.push(e),
        )
        .unwrap();
    assert_eq!(reply.stop, Stop::Tools);
    assert_eq!(reply.text, "Reading");
    assert_eq!(reply.calls.len(), 1);
    assert_eq!(reply.calls[0].id, "tu_1");
    assert_eq!(reply.calls[0].input, json!({"path": "a.txt"}));
    assert_eq!(reply.usage.output, 20);
    assert_eq!(reply.usage.cache_read, 7);
    assert_eq!(
        events,
        vec![
            StreamEvent::Thinking("Plan it".into()),
            StreamEvent::Text("Reading".into()),
            StreamEvent::ToolStarted("read_file".into()),
        ]
    );

    let reply = chat
        .send(
            Input::Results(vec![ToolResult::ok("tu_1", "hi")]),
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(reply.stop, Stop::Done);
    assert_eq!(reply.text, "It says hi.");

    let seen = seen.lock().unwrap();
    let request = &seen[0];
    assert!(request.headers.contains("server-side-fallback-2026-07-01"));
    assert!(
        request.headers.contains("authorization: bearer test-key")
            || request.headers.contains("x-api-key: test-key")
    );
    let body = &request.body;
    assert_eq!(body["model"], "claude-opus-5-5");
    assert_eq!(body["stream"], true);
    assert_eq!(body["fallbacks"], "default");
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["thinking"]["display"], "summarized");
    assert_eq!(body["output_config"]["effort"], "high");
    assert_eq!(body["cache_control"]["type"], "ephemeral");
    assert_eq!(body["tools"][0]["eager_input_streaming"], true);
    assert!(body.get("temperature").is_none());

    let messages = seen[1].body["messages"].as_array().unwrap().clone();
    assert_eq!(messages.len(), 3);
    let assistant = &messages[1]["content"];
    assert_eq!(assistant[0]["type"], "thinking");
    assert_eq!(assistant[0]["signature"], "sig-1");
    assert_eq!(assistant[2]["type"], "tool_use");
    assert_eq!(assistant[2]["input"], json!({"path": "a.txt"}));
    let result = &messages[2]["content"][0];
    assert_eq!(result["type"], "tool_result");
    assert_eq!(result["tool_use_id"], "tu_1");
    assert_eq!(seen[1].body["messages"][0], seen[0].body["messages"][0]);
}

#[test]
fn a_refusal_reports_its_explanation_and_is_not_kept() {
    let mut refused = vec![start(3)];
    refused.extend(end(
        "refusal",
        json!({"stop_details": {"type": "refusal", "category": "cyber", "explanation": "Declined."}}),
    ));
    let (url, seen) = serve(vec![Reply::Sse(refused), text_reply("ok")]);
    let anthropic = provider(&url);
    let mut chat = anthropic.start("", &[]);
    let reply = chat
        .send(Input::Text("x".into()), &Cancel::default(), &mut |_| {})
        .unwrap();
    assert_eq!(reply.stop, Stop::Refused(Some("Declined.".into())));
    chat.send(Input::Text("y".into()), &Cancel::default(), &mut |_| {})
        .unwrap();
    let seen = seen.lock().unwrap();
    let roles: Vec<_> = seen[1].body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(roles, ["user", "user"]);
    assert!(seen[1].body.get("system").is_none());
}

#[test]
fn max_tokens_runs_no_tool_call() {
    let mut cut = vec![
        start(3),
        block(
            0,
            json!({"type": "tool_use", "id": "tu_9", "name": "read_file", "input": {}}),
        ),
        delta(
            0,
            json!({"type": "input_json_delta", "partial_json": "{\"pa"}),
        ),
    ];
    cut.extend(end("max_tokens", json!({})));
    let (url, _) = serve(vec![Reply::Sse(cut)]);
    let anthropic = provider(&url);
    let mut chat = anthropic.start("", &[read_file_tool()]);
    let reply = chat
        .send(Input::Text("x".into()), &Cancel::default(), &mut |_| {})
        .unwrap();
    assert_eq!(reply.stop, Stop::MaxTokens);
    assert!(reply.calls.is_empty());
}

#[test]
fn a_fallback_keeps_only_the_blocks_after_it() {
    let mut fell_back = vec![
        start(3),
        block(
            0,
            json!({"type": "thinking", "thinking": "", "signature": ""}),
        ),
        delta(
            0,
            json!({"type": "signature_delta", "signature": "from-refusing-model"}),
        ),
        stop_block(0),
        block(
            1,
            json!({"type": "fallback", "from": {"model": "claude-opus-5-5"},
            "to": {"model": "claude-opus-4-8"}, "trigger": {"type": "refusal", "category": "cyber"}}),
        ),
        stop_block(1),
        block(2, json!({"type": "text", "text": ""})),
        delta(2, json!({"type": "text_delta", "text": "Answer"})),
        stop_block(2),
    ];
    fell_back.extend(end("end_turn", json!({})));
    let (url, seen) = serve(vec![Reply::Sse(fell_back), text_reply("ok")]);
    let anthropic = provider(&url);
    let mut chat = anthropic.start("", &[]);
    let reply = chat
        .send(Input::Text("x".into()), &Cancel::default(), &mut |_| {})
        .unwrap();
    assert_eq!(reply.text, "Answer");
    chat.send(Input::Text("y".into()), &Cancel::default(), &mut |_| {})
        .unwrap();
    let seen = seen.lock().unwrap();
    let kept = &seen[1].body["messages"][1]["content"];
    assert_eq!(kept[0]["type"], "fallback");
    assert_eq!(kept[1]["text"], "Answer");
    assert_eq!(kept.as_array().unwrap().len(), 2);
}

#[test]
fn a_rejected_key_is_an_auth_error() {
    let (url, _) = serve(vec![Reply::Status(
        401,
        json!({"type": "error", "error": {"type": "authentication_error", "message": "invalid x-api-key"}}),
    )]);
    let anthropic = provider(&url);
    let mut chat = anthropic.start("", &[]);
    let error = chat
        .send(Input::Text("x".into()), &Cancel::default(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, LlmError::Auth(_)), "{error:?}");
}

#[test]
fn cancel_stops_a_stream_that_hangs() {
    let (url, _) = serve(vec![Reply::Hang(vec![
        start(3),
        block(0, json!({"type": "text", "text": ""})),
        delta(0, json!({"type": "text_delta", "text": "partial"})),
    ])]);
    let anthropic = provider(&url);
    let mut chat = anthropic.start("", &[]);
    let cancel = Cancel::default();
    let trigger = cancel.clone();
    let mut texts = Vec::new();
    let started = std::time::Instant::now();
    let error = chat
        .send(Input::Text("x".into()), &cancel, &mut |event| {
            if let StreamEvent::Text(text) = event {
                texts.push(text);
                trigger.cancel();
            }
        })
        .unwrap_err();
    assert_eq!(error, LlmError::Cancelled);
    assert_eq!(texts, ["partial"]);
    assert!(started.elapsed() < Duration::from_secs(3));
}
