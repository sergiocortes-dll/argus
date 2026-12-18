mod support;

use std::time::Duration;

use llm::{Cancel, Input, LlmError, LlmProvider, Stop, StreamEvent, ToolResult, ToolSpec};
use llm_infra::{OpenAi, OpenAiConfig};
use serde_json::{Value, json};
use support::{Reply, serve};

fn chunks(chunks: &[Value]) -> String {
    let mut text: String = chunks
        .iter()
        .map(|chunk| format!("data: {chunk}\n\n"))
        .collect();
    text.push_str("data: [DONE]\n\n");
    text
}

fn delta(delta: Value, finish: Option<&str>) -> Value {
    json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
}

fn usage() -> Value {
    json!({"choices": [], "usage": {"prompt_tokens": 12, "completion_tokens": 4,
        "prompt_tokens_details": {"cached_tokens": 8}}})
}

fn provider(url: &str, key: Option<&str>) -> OpenAi {
    OpenAi::new(OpenAiConfig {
        base_url: format!("{url}/v1"),
        model: "qwen3".to_string(),
        api_key: key.map(str::to_string),
    })
}

fn tool() -> ToolSpec {
    ToolSpec {
        name: "list_dir".to_string(),
        description: "List a directory".to_string(),
        schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
    }
}

#[test]
fn tool_calls_stream_and_are_sent_back() {
    let first = chunks(&[
        delta(json!({"role": "assistant", "reasoning": "Think"}), None),
        delta(json!({"content": "Looking"}), None),
        delta(
            json!({"tool_calls": [{"index": 0, "id": "call_a", "type": "function",
                "function": {"name": "list_dir", "arguments": "{\"pa"}}]}),
            None,
        ),
        delta(
            json!({"tool_calls": [{"index": 0, "function": {"arguments": "th\": \".\"}"}}]}),
            None,
        ),
        delta(json!({}), Some("tool_calls")),
        usage(),
    ]);
    let second = chunks(&[delta(json!({"content": "Two files."}), Some("stop"))]);
    let (url, seen) = serve(vec![Reply::Stream(first), Reply::Stream(second)]);
    let openai = provider(&url, Some("sk-test"));
    let mut chat = openai.start("Be brief.", &[tool()]);

    let mut events = Vec::new();
    let reply = chat
        .send(Input::Text("ls".into()), &Cancel::default(), &mut |e| {
            events.push(e)
        })
        .unwrap();
    assert_eq!(reply.stop, Stop::Tools);
    assert_eq!(reply.text, "Looking");
    assert_eq!(reply.calls.len(), 1);
    assert_eq!(reply.calls[0].id, "call_a");
    assert_eq!(reply.calls[0].input, json!({"path": "."}));
    assert_eq!(reply.usage.input, 12);
    assert_eq!(reply.usage.cache_read, 8);
    assert_eq!(
        events,
        vec![
            StreamEvent::Thinking("Think".into()),
            StreamEvent::Text("Looking".into()),
            StreamEvent::ToolStarted("list_dir".into()),
        ]
    );

    let reply = chat
        .send(
            Input::Results(vec![ToolResult::ok("call_a", "a\nb")]),
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(reply.stop, Stop::Done);
    assert_eq!(reply.text, "Two files.");

    let seen = seen.lock().unwrap();
    assert!(seen[0].headers.contains("authorization: bearer sk-test"));
    let body = &seen[0].body;
    assert_eq!(body["model"], "qwen3");
    assert_eq!(body["stream"], true);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["tools"][0]["function"]["name"], "list_dir");
    let messages = seen[1].body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 4);
    let assistant = &messages[2];
    assert_eq!(assistant["tool_calls"][0]["id"], "call_a");
    assert_eq!(
        assistant["tool_calls"][0]["function"]["arguments"],
        "{\"path\": \".\"}"
    );
    assert_eq!(messages[3]["role"], "tool");
    assert_eq!(messages[3]["tool_call_id"], "call_a");
    assert_eq!(messages[3]["content"], "a\nb");
}

#[test]
fn length_stops_without_calls_and_is_not_kept() {
    let cut = chunks(&[
        delta(
            json!({"tool_calls": [{"index": 0, "id": "c", "function": {"name": "list_dir", "arguments": "{\"pa"}}]}),
            None,
        ),
        delta(json!({}), Some("length")),
    ]);
    let ok = chunks(&[delta(json!({"content": "fine"}), Some("stop"))]);
    let (url, seen) = serve(vec![Reply::Stream(cut), Reply::Stream(ok)]);
    let openai = provider(&url, None);
    let mut chat = openai.start("", &[tool()]);
    let reply = chat
        .send(Input::Text("x".into()), &Cancel::default(), &mut |_| {})
        .unwrap();
    assert_eq!(reply.stop, Stop::MaxTokens);
    assert!(reply.calls.is_empty());
    chat.send(Input::Text("y".into()), &Cancel::default(), &mut |_| {})
        .unwrap();
    let seen = seen.lock().unwrap();
    assert!(!seen[0].headers.contains("authorization"));
    let roles: Vec<_> = seen[1].body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(roles, ["user", "user"]);
}

#[test]
fn an_unauthorized_status_is_an_auth_error() {
    let (url, _) = serve(vec![Reply::Status(
        401,
        json!({"error": {"message": "bad key"}}),
    )]);
    let openai = provider(&url, Some("wrong"));
    let mut chat = openai.start("", &[]);
    let error = chat
        .send(Input::Text("x".into()), &Cancel::default(), &mut |_| {})
        .unwrap_err();
    assert!(
        matches!(&error, LlmError::Auth(text) if text.contains("bad key")),
        "{error:?}"
    );
}

#[test]
fn a_stream_without_an_end_is_an_error() {
    let (url, _) = serve(vec![Reply::Stream(
        "data: {\"choices\": []}\n\n".to_string(),
    )]);
    let openai = provider(&url, None);
    let mut chat = openai.start("", &[]);
    let error = chat
        .send(Input::Text("x".into()), &Cancel::default(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(error, LlmError::Network(_)), "{error:?}");
}

#[test]
fn cancel_stops_a_stream_that_hangs() {
    let (url, _) = serve(vec![Reply::Hang(
        "data: {\"choices\": [{\"index\": 0, \"delta\": {\"content\": \"partial\"}}]}\n\n"
            .to_string(),
    )]);
    let openai = provider(&url, None);
    let mut chat = openai.start("", &[]);
    let cancel = Cancel::default();
    let trigger = cancel.clone();
    let started = std::time::Instant::now();
    let error = chat
        .send(Input::Text("x".into()), &cancel, &mut |event| {
            if matches!(event, StreamEvent::Text(_)) {
                trigger.cancel();
            }
        })
        .unwrap_err();
    assert_eq!(error, LlmError::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
#[ignore = "needs a local Ollama: ARGUS_OLLAMA_MODEL=<model> cargo test -p llm-infra -- --ignored"]
fn ollama_answers_with_a_tool_call() {
    let model = std::env::var("ARGUS_OLLAMA_MODEL").expect("ARGUS_OLLAMA_MODEL");
    let openai = OpenAi::new(OpenAiConfig {
        base_url: "http://127.0.0.1:11434/v1".to_string(),
        model,
        api_key: None,
    });
    let mut chat = openai.start("Use the tools to answer.", &[tool()]);
    let reply = chat
        .send(
            Input::Text("List the current directory.".into()),
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
    assert_eq!(reply.stop, Stop::Tools, "{reply:?}");
    assert_eq!(reply.calls[0].name, "list_dir");
}
