use agent::{AgentEvent, Approval, Outcome};
use llm::{LlmError, StreamEvent};
use runs::{Decision, Event, Recorder, Role};

pub(crate) struct Trace {
    recorder: Option<Recorder>,
    text: String,
    thinking: String,
}

impl Trace {
    pub(crate) fn new(recorder: Option<Recorder>) -> Self {
        Self {
            recorder,
            text: String::new(),
            thinking: String::new(),
        }
    }

    pub(crate) fn id(&self) -> Option<String> {
        self.recorder.as_ref().map(|r| r.id().to_string())
    }

    pub(crate) fn user(&mut self, text: &str) {
        self.record(Event::Message {
            role: Role::User,
            text: text.to_string(),
        });
    }

    pub(crate) fn event(&mut self, event: &AgentEvent) {
        match event {
            AgentEvent::Stream(StreamEvent::Text(text)) => self.text.push_str(text),
            AgentEvent::Stream(StreamEvent::Thinking(text)) => self.thinking.push_str(text),
            AgentEvent::Stream(StreamEvent::ToolStarted(_)) => {}
            AgentEvent::Running { tool, subject } => {
                self.flush();
                self.record(Event::Tool {
                    tool: tool.clone(),
                    subject: subject.clone(),
                });
            }
            AgentEvent::Finished { tool, ok, output } => self.record(Event::ToolDone {
                tool: tool.clone(),
                ok: *ok,
                output: output.clone(),
            }),
            AgentEvent::Denied { tool, reason } => {
                self.flush();
                self.record(Event::ToolDone {
                    tool: tool.clone(),
                    ok: false,
                    output: reason.clone(),
                });
            }
            AgentEvent::Usage(usage) => {
                self.flush();
                self.record(Event::Usage {
                    input: usage.input,
                    output: usage.output,
                    cache_read: usage.cache_read,
                    cache_write: usage.cache_write,
                });
            }
        }
    }

    pub(crate) fn approval(&mut self, request: &Approval, allowed: bool) {
        self.flush();
        self.record(Event::Approval {
            tool: request.tool.clone(),
            subject: request.subject.clone(),
            decision: if allowed {
                Decision::Allowed
            } else {
                Decision::Declined
            },
        });
    }

    pub(crate) fn finish(mut self, result: &Result<Outcome, LlmError>) {
        self.flush();
        let (outcome, reason) = match result {
            Ok(Outcome::Done(_)) => (runs::Outcome::Done, String::new()),
            Ok(Outcome::Stopped(reason)) => (runs::Outcome::Stopped, reason.clone()),
            Err(LlmError::Cancelled) => (runs::Outcome::Cancelled, String::new()),
            Err(error) => (runs::Outcome::Failed, error.to_string()),
        };
        if let Some(recorder) = self.recorder.take()
            && let Err(error) = recorder.finish(outcome, &reason)
        {
            log::warn!("run trace: {error:#}");
        }
    }

    fn flush(&mut self) {
        for (role, buffer) in [(Role::Thinking, 0), (Role::Assistant, 1)] {
            let text = std::mem::take(if buffer == 0 {
                &mut self.thinking
            } else {
                &mut self.text
            });
            if !text.trim().is_empty() {
                self.record(Event::Message { role, text });
            }
        }
    }

    fn record(&mut self, event: Event) {
        if let Some(recorder) = &mut self.recorder
            && let Err(error) = recorder.record(event)
        {
            log::warn!("run trace: {error:#}");
            self.recorder = None;
        }
    }
}

#[derive(Debug)]
pub(crate) struct ActionRun {
    pub ok: bool,
    pub output: String,
    pub run: String,
    pub set: std::collections::BTreeMap<String, String>,
}

pub(crate) fn run_action(
    root: &std::path::Path,
    action: &actions::Action,
    given: &std::collections::BTreeMap<String, String>,
    cancel: &llm::Cancel,
    parent: Option<&str>,
) -> anyhow::Result<ActionRun> {
    let inputs = action.resolve(given)?;
    let instruction = std::iter::once(format!("action {}", action.name))
        .chain(inputs.iter().map(|(k, v)| format!("{k}={v}")))
        .collect::<Vec<_>>()
        .join(" ");
    let cwd = root.to_string_lossy().replace('\\', "/");
    let mut recorder = runs::RunStore::new(root).start(&instruction, "action", &cwd, parent)?;
    let outcome = action.run(root, &inputs, cancel)?;
    recorder.record(Event::Action {
        name: action.name.clone(),
        inputs,
        ok: outcome.ok,
        output: outcome.output.clone(),
        duration_ms: outcome.duration.as_millis() as u64,
    })?;
    let run = recorder.id().to_string();
    let result = if outcome.ok {
        runs::Outcome::Done
    } else {
        runs::Outcome::Failed
    };
    recorder.finish(result, "")?;
    Ok(ActionRun {
        ok: outcome.ok,
        output: outcome.output,
        run,
        set: outcome.set,
    })
}

pub(crate) fn describe(entry: &runs::Entry) -> String {
    let (_, _, _, h, m, s) = runs::utc(entry.at);
    let time = format!("{h:02}:{m:02}:{s:02}");
    let body = match &entry.event {
        Event::Started {
            engine,
            cwd,
            parent,
            ..
        } => match parent {
            Some(parent) => format!("started on {engine} in {cwd}, continuing {parent}"),
            None => format!("started on {engine} in {cwd}"),
        },
        Event::Message { role, text } => {
            let who = match role {
                Role::User => "you",
                Role::Assistant => "agent",
                Role::Thinking => "thinking",
            };
            format!("{who}: {}", text.trim())
        }
        Event::Tool { tool, subject } => format!("tool {tool} {subject}"),
        Event::Approval {
            tool,
            subject,
            decision,
        } => format!("{decision:?} {tool} {subject}").to_lowercase(),
        Event::ToolDone { tool, ok, output } => {
            let mark = if *ok { "ok" } else { "failed" };
            let first = output.lines().next().unwrap_or_default();
            format!("{mark} {tool}: {first}")
        }
        Event::Action {
            name,
            inputs,
            ok,
            output,
            duration_ms,
        } => {
            let mark = if *ok { "ok" } else { "failed" };
            let args: Vec<String> = inputs.iter().map(|(k, v)| format!("{k}={v}")).collect();
            let first = output.lines().next().unwrap_or_default();
            format!(
                "action {name} {} {mark} in {duration_ms} ms: {first}",
                args.join(" ")
            )
        }
        Event::Usage {
            input,
            output,
            cache_read,
            ..
        } => {
            format!("tokens {input} in ({cache_read} cached) / {output} out")
        }
        Event::Finished { outcome, reason } if reason.is_empty() => {
            format!("finished: {outcome:?}").to_lowercase()
        }
        Event::Finished { outcome, reason } => {
            format!(
                "finished: {}: {reason}",
                format!("{outcome:?}").to_lowercase()
            )
        }
    };
    format!("{time}  {body}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use llm::Usage;

    #[test]
    fn streamed_text_becomes_one_message_per_turn() {
        let root = std::env::temp_dir().join(format!("argus-trace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = runs::RunStore::new(&root);
        let mut trace = Trace::new(Some(store.start("go", "fake", ".", None).unwrap()));
        let id = trace.id().unwrap();
        trace.user("go");
        for word in ["Reading ", "the ", "file."] {
            trace.event(&AgentEvent::Stream(StreamEvent::Text(word.into())));
        }
        trace.event(&AgentEvent::Running {
            tool: "read_file".into(),
            subject: "a.rs".into(),
        });
        trace.event(&AgentEvent::Finished {
            tool: "read_file".into(),
            ok: true,
            output: "1\tfn main".into(),
        });
        trace.event(&AgentEvent::Usage(Usage {
            input: 10,
            output: 5,
            ..Usage::default()
        }));
        trace.finish(&Ok(Outcome::Done("done".into())));
        let events: Vec<Event> = store
            .events(&id)
            .unwrap()
            .into_iter()
            .map(|e| e.event)
            .collect();
        assert_eq!(
            events[2],
            Event::Message {
                role: Role::Assistant,
                text: "Reading the file.".into()
            }
        );
        assert!(matches!(events[3], Event::Tool { .. }));
        assert!(matches!(
            events.last(),
            Some(Event::Finished {
                outcome: runs::Outcome::Done,
                ..
            })
        ));
        assert_eq!(store.summary(&id).unwrap().tools, 1);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
