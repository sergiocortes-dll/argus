mod claude;
mod codex;

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use agent::{AgentEvent, Outcome, Policy};
use llm::{Cancel, LlmError, StreamEvent};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    ClaudeCode,
    Codex,
    Text,
}

impl Dialect {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "claude-code" => Some(Self::ClaudeCode),
            "codex" => Some(Self::Codex),
            "cli" => Some(Self::Text),
            _ => None,
        }
    }

    pub fn program(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Text => "",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliEngine {
    pub dialect: Dialect,
    pub program: String,
    pub model: Option<String>,
    pub args: Vec<String>,
    pub timeout: Duration,
}

pub struct Request<'a> {
    pub prompt: &'a str,
    pub system: &'a str,
    pub cwd: &'a Path,
    pub resume: Option<&'a str>,
    // Leaves the resumed session as it was.
    pub fork: bool,
    pub policy: &'a Policy,
    pub mcp: Option<&'a McpServer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub allowed: Vec<String>,
    pub approve: bool,
}

#[derive(Debug)]
pub struct Finish {
    pub outcome: Result<Outcome, LlmError>,
    pub session: Option<String>,
}

#[derive(Default)]
pub(crate) struct State {
    pub session: Option<String>,
    pub text: String,
    pub result: Option<Result<Outcome, LlmError>>,
}

impl CliEngine {
    pub fn command(&self, request: &Request) -> Command {
        let mut cmd = Command::new(resolve(&self.program));
        cmd.current_dir(request.cwd);
        match self.dialect {
            Dialect::ClaudeCode => claude::args(&mut cmd, self, request),
            Dialect::Codex => codex::args(&mut cmd, self, request),
            Dialect::Text => {}
        }
        cmd.args(&self.args);
        cmd
    }

    pub fn input(&self, request: &Request) -> String {
        match self.dialect {
            Dialect::ClaudeCode => request.prompt.to_string(),
            Dialect::Codex | Dialect::Text if request.resume.is_none() => {
                format!("{}\n\n{}", request.system, request.prompt)
            }
            Dialect::Codex | Dialect::Text => request.prompt.to_string(),
        }
    }

    pub fn run(
        &self,
        request: &Request,
        cancel: &Cancel,
        on: &mut dyn FnMut(AgentEvent),
    ) -> Finish {
        let mut state = State::default();
        let mut tools = claude::Tools::default();
        let ended = agent_infra::stream_process(
            self.command(request),
            &self.input(request),
            self.timeout,
            cancel,
            &mut |line| match self.dialect {
                Dialect::ClaudeCode => claude::line(line, &mut state, &mut tools, on),
                Dialect::Codex => codex::line(line, &mut state, on),
                Dialect::Text => {
                    let text = format!("{line}\n");
                    state.text.push_str(&text);
                    on(AgentEvent::Stream(StreamEvent::Text(text)));
                }
            },
        );
        let outcome = match ended {
            Err(error) => Err(LlmError::Api(error)),
            Ok(ended) if cancel.cancelled() => {
                let _ = ended;
                Err(LlmError::Cancelled)
            }
            Ok(ended) => match (state.result.take(), ended.stopped, ended.code) {
                (_, Some(reason), _) => Ok(Outcome::Stopped(reason)),
                (Some(result), _, _) => result,
                (None, None, Some(0)) => Ok(Outcome::Done(state.text.trim().to_string())),
                (None, None, code) => {
                    Err(LlmError::Api(failure(&self.program, code, &ended.stderr)))
                }
            },
        };
        Finish {
            outcome,
            session: state.session,
        }
    }
}

fn failure(program: &str, code: Option<i32>, stderr: &str) -> String {
    let tail: Vec<&str> = stderr.trim().lines().rev().take(5).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    let code = code.map_or("a signal".to_string(), |c| format!("code {c}"));
    if tail.is_empty() {
        format!("{program} exited with {code}")
    } else {
        format!("{program} exited with {code}: {}", tail.join("\n"))
    }
}

fn resolve(program: &str) -> std::path::PathBuf {
    let path = Path::new(program);
    if !cfg!(windows) || path.components().count() > 1 || path.extension().is_some() {
        return path.to_path_buf();
    }
    let Some(dirs) = std::env::var_os("PATH") else {
        return path.to_path_buf();
    };
    for dir in std::env::split_paths(&dirs) {
        for ext in ["exe", "cmd", "bat"] {
            let candidate = dir.join(format!("{program}.{ext}"));
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    path.to_path_buf()
}

pub(crate) fn subject(input: &serde_json::Value) -> String {
    for key in [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
    ] {
        if let Some(text) = input[key].as_str() {
            return clip(text, 160);
        }
    }
    clip(&input.to_string(), 160)
}

pub(crate) fn clip(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() <= max && line.len() == text.len() {
        return line.to_string();
    }
    let mut out: String = line.chars().take(max).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(dialect: Dialect, lines: &[&str]) -> (Vec<AgentEvent>, State) {
        let mut state = State::default();
        let mut tools = claude::Tools::default();
        let mut events = Vec::new();
        for line in lines {
            let on = &mut |event| events.push(event);
            match dialect {
                Dialect::ClaudeCode => claude::line(line, &mut state, &mut tools, on),
                Dialect::Codex => codex::line(line, &mut state, on),
                Dialect::Text => unreachable!(),
            }
        }
        (events, state)
    }

    #[test]
    fn claude_stream_becomes_agent_events() {
        let (events, state) = collect(
            Dialect::ClaudeCode,
            &[
                r#"{"type":"system","subtype":"init","session_id":"s-1"}"#,
                r#"{"type":"assistant","session_id":"s-1","message":{"content":[{"type":"thinking","thinking":""},{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"hello.txt"}}]}}"#,
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"1\tpineapple"}]}}"#,
                "not json",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"pineapple"}]}}"#,
                r#"{"type":"result","subtype":"success","is_error":false,"result":"pineapple","session_id":"s-1","permission_denials":[{"tool_name":"Bash","tool_input":{"command":"rm -rf x"}}],"usage":{"input_tokens":4,"output_tokens":268,"cache_read_input_tokens":65955,"cache_creation_input_tokens":31516}}"#,
            ],
        );
        assert_eq!(state.session.as_deref(), Some("s-1"));
        assert!(matches!(&state.result, Some(Ok(Outcome::Done(text))) if text == "pineapple"));
        assert!(
            matches!(&events[0], AgentEvent::Running { tool, subject } if tool == "Read" && subject == "hello.txt")
        );
        assert!(
            matches!(&events[1], AgentEvent::Finished { tool, ok: true, output } if tool == "Read" && output.contains("pineapple"))
        );
        assert!(
            matches!(&events[2], AgentEvent::Stream(StreamEvent::Text(t)) if t == "pineapple\n")
        );
        assert!(
            matches!(&events[3], AgentEvent::Denied { tool, reason } if tool == "Bash" && reason.contains("rm -rf x"))
        );
        assert!(
            matches!(&events[4], AgentEvent::Usage(u) if u.output == 268 && u.cache_read == 65955)
        );
    }

    #[test]
    fn claude_errors_and_turn_limits() {
        let (_, state) = collect(
            Dialect::ClaudeCode,
            &[r#"{"type":"result","subtype":"error_max_turns","is_error":true}"#],
        );
        assert!(matches!(state.result, Some(Ok(Outcome::Stopped(_)))));
        let (_, state) = collect(
            Dialect::ClaudeCode,
            &[
                r#"{"type":"result","subtype":"success","is_error":true,"result":"Credit balance is too low"}"#,
            ],
        );
        assert!(matches!(state.result, Some(Err(LlmError::Api(m))) if m.contains("Credit")));
    }

    #[test]
    fn codex_stream_becomes_agent_events() {
        let (events, state) = collect(
            Dialect::Codex,
            &[
                r#"{"type":"thread.started","thread_id":"th-9"}"#,
                r#"{"type":"item.started","item":{"id":"i1","type":"command_execution","command":"cargo test","status":"in_progress"}}"#,
                r#"{"type":"item.completed","item":{"id":"i1","type":"command_execution","command":"cargo test","aggregated_output":"1 failed","exit_code":101,"status":"failed"}}"#,
                r#"{"type":"item.completed","item":{"id":"i2","type":"file_change","changes":[{"path":"src/lib.rs","kind":"update"}],"status":"completed"}}"#,
                r#"{"type":"item.completed","item":{"id":"i3","type":"agent_message","text":"Fixed."}}"#,
                r#"{"type":"turn.completed","usage":{"input_tokens":10,"cached_input_tokens":4,"output_tokens":3}}"#,
            ],
        );
        assert_eq!(state.session.as_deref(), Some("th-9"));
        assert!(
            matches!(&events[0], AgentEvent::Running { tool, subject } if tool == "command" && subject == "cargo test")
        );
        assert!(
            matches!(&events[1], AgentEvent::Finished { ok: false, output, .. } if output == "1 failed")
        );
        assert!(
            matches!(&events[2], AgentEvent::Finished { tool, ok: true, output } if tool == "file_change" && output == "update src/lib.rs")
        );
        assert!(matches!(&state.result, Some(Ok(Outcome::Done(text))) if text == "Fixed."));
    }

    fn policy() -> Policy {
        Policy {
            read_only: false,
            deny: vec!["secrets/".into()],
            allow_commands: vec!["cargo test".into()],
            allow_actions: Vec::new(),
            read_only_actions: Vec::new(),
            workdir: None,
        }
    }

    fn args(engine: &CliEngine, request: &Request) -> Vec<String> {
        engine
            .command(request)
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn team_policy_maps_to_engine_flags() {
        let policy = policy();
        let request = Request {
            prompt: "fix it",
            system: "rules",
            cwd: Path::new("."),
            resume: Some("s-1"),
            fork: true,
            policy: &policy,
            mcp: None,
        };
        let claude = CliEngine {
            dialect: Dialect::ClaudeCode,
            program: "claude".into(),
            model: Some("haiku".into()),
            args: Vec::new(),
            timeout: Duration::from_secs(60),
        };
        let line = args(&claude, &request).join(" ");
        assert!(line.contains("--resume s-1 --fork-session"));
        assert!(line.contains("--permission-mode acceptEdits"));
        assert!(line.contains("--disallowedTools=Read(**/secrets/**),Edit(**/secrets/**)"));
        assert!(line.contains("--allowedTools=Bash(cargo test:*)"));
        assert!(!line.contains("fix it"));
        assert_eq!(claude.input(&request), "fix it");
        let read_only = Policy {
            read_only: true,
            ..policy.clone()
        };
        let request = Request {
            policy: &read_only,
            resume: None,
            ..request
        };
        assert!(
            args(&claude, &request)
                .join(" ")
                .contains("--permission-mode default --disallowedTools=Edit,Write,NotebookEdit,Read(**/secrets/**)")
        );
        let codex = CliEngine {
            dialect: Dialect::Codex,
            program: "codex".into(),
            ..claude.clone()
        };
        assert_eq!(
            args(&codex, &request).join(" "),
            "exec --json --skip-git-repo-check --sandbox read-only --model haiku -"
        );
        assert_eq!(codex.input(&request), "rules\n\nfix it");
        let server = McpServer {
            command: "argus".into(),
            args: vec!["mcp".into(), "serve".into()],
            env: vec![("ARGUS_HOME".into(), "/h".into())],
            allowed: vec!["verify".into()],
            approve: true,
        };
        let request = Request {
            policy: &policy,
            mcp: Some(&server),
            ..request
        };
        let line = args(&claude, &request);
        let config = &line[line.iter().position(|a| a == "--mcp-config").unwrap() + 1];
        let config: serde_json::Value = serde_json::from_str(config).unwrap();
        assert_eq!(
            config["mcpServers"]["argus"]["args"],
            serde_json::json!(["mcp", "serve"])
        );
        assert_eq!(config["mcpServers"]["argus"]["env"]["ARGUS_HOME"], "/h");
        assert!(line.contains(&"--strict-mcp-config".to_string()));
        assert!(
            line.join(" ")
                .contains("--permission-prompt-tool mcp__argus__approve")
        );
        assert!(line.contains(&"--allowedTools=Bash(cargo test:*),mcp__argus__verify".to_string()));
    }

    #[test]
    fn any_cli_streams_its_output_as_text() {
        let (program, args) = if cfg!(windows) {
            ("cmd", vec!["/C".to_string(), "findstr x*".to_string()])
        } else {
            ("cat", Vec::new())
        };
        let engine = CliEngine {
            dialect: Dialect::Text,
            program: program.into(),
            model: None,
            args,
            timeout: Duration::from_secs(30),
        };
        let policy = Policy::default();
        let request = Request {
            prompt: "say hi",
            system: "be brief",
            cwd: Path::new("."),
            resume: None,
            fork: false,
            policy: &policy,
            mcp: None,
        };
        let mut texts = String::new();
        let finish = engine.run(&request, &Cancel::default(), &mut |event| {
            if let AgentEvent::Stream(StreamEvent::Text(text)) = event {
                texts.push_str(&text);
            }
        });
        assert!(texts.contains("say hi"), "{texts:?}");
        assert!(matches!(finish.outcome, Ok(Outcome::Done(text)) if text.contains("be brief")));
        let failing = CliEngine {
            program: "argus-no-such-cli".into(),
            args: Vec::new(),
            ..engine
        };
        assert!(
            matches!(failing.run(&request, &Cancel::default(), &mut |_| {}).outcome, Err(LlmError::Api(m)) if m.contains("cannot start"))
        );
    }
}
