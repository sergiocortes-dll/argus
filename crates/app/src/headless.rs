use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use agent::{
    Agent, AgentEvent, Approval, Approver, Environment, Outcome, Policy, Rule, briefing,
    system_prompt, team_context,
};
use anyhow::{Context, Result};
use llm::{Cancel, LlmError, StreamEvent};

use crate::config::Settings;
use crate::trace::Trace;

pub(crate) struct Instruction<'a> {
    pub prompt: &'a str,
    pub team: &'a str,
    pub root: &'a Path,
    pub cwd: &'a Path,
    pub home: &'a Path,
    pub key: Option<String>,
    pub parent: Option<&'a str>,
    pub profile: Option<&'a crate::config::Profile>,
    pub read_only: bool,
    pub rules: Vec<Rule>,
    pub interactive: bool,
    pub resume: Option<&'a str>,
    pub fork: bool,
    // What this agent must not see, on top of the rules of the team.
    pub hidden: Vec<String>,
}

pub(crate) struct Ran {
    pub result: Result<Outcome, LlmError>,
    pub run: Option<String>,
    pub session: Option<String>,
}

// With the documents hidden, the searches that could show them go too.
pub(crate) fn hide(policy: &mut Policy, hidden: &[String]) {
    if hidden.is_empty() {
        return;
    }
    policy.deny.extend(hidden.iter().cloned());
    if !hidden.iter().any(|name| name.ends_with("/docs")) {
        return;
    }
    let searches = |action: &String| action.starts_with("docs.") || action == crate::builtins::ASK;
    policy.allow_actions.retain(|action| !searches(action));
}

struct Refuse(Rc<RefCell<Trace>>);

impl Approver for Refuse {
    fn approve(&mut self, request: &Approval) -> bool {
        self.0.borrow_mut().approval(request, false);
        println!(
            "✗ {} {} needs approval; headless runs only what the team allows",
            request.tool, request.subject
        );
        false
    }
}

struct AskTerminal(Rc<RefCell<Trace>>);

impl Approver for AskTerminal {
    fn approve(&mut self, request: &Approval) -> bool {
        let allowed = ask_terminal(request);
        self.0.borrow_mut().approval(request, allowed);
        allowed
    }
}

const PREVIEW_LINES: usize = 20;

pub(crate) fn ask_terminal(request: &Approval) -> bool {
    ask(
        request,
        &mut std::io::stdin().lock(),
        &mut std::io::stdout().lock(),
    )
}

fn ask(
    request: &Approval,
    input: &mut impl std::io::BufRead,
    out: &mut impl std::io::Write,
) -> bool {
    let _ = writeln!(
        out,
        "\n? {} wants to run: {}",
        request.tool, request.subject
    );
    if let Some(preview) = &request.preview {
        let lines: Vec<&str> = preview.lines().collect();
        for line in lines.iter().take(PREVIEW_LINES) {
            let _ = writeln!(out, "  │ {line}");
        }
        if lines.len() > PREVIEW_LINES {
            let _ = writeln!(out, "  │ … {} more lines", lines.len() - PREVIEW_LINES);
        }
    }
    let _ = write!(out, "  allow? [y/N] ");
    let _ = out.flush();
    let mut answer = String::new();
    if input.read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim(), "y" | "Y" | "yes" | "s" | "si" | "sí")
}

pub(crate) fn instruct(
    settings: &Settings,
    task: Instruction,
    on: &mut dyn FnMut(&AgentEvent),
) -> Result<Ran> {
    let rules = teams_infra::load_agent_rules(task.root)?;
    let mut policy = Policy {
        read_only: rules.read_only || task.read_only,
        deny: rules.deny,
        allow_commands: rules.allow_commands,
        allow_actions: rules.allow_actions,
        workdir: Some(task.cwd.to_string_lossy().into_owned()),
        read_only_actions: actions::read_only_names(
            &crate::builtins::catalog(task.root, task.home, task.team).0,
        ),
    };
    hide(&mut policy, &task.hidden);
    let mut rule_files: Vec<Rule> = teams_infra::load_rule_files(task.root)
        .into_iter()
        .map(|(name, text)| Rule { name, text })
        .collect();
    rule_files.extend(task.rules);
    let profile = task.profile.unwrap_or(&settings.agent.profile);
    let engine_name = if profile.model.is_empty() {
        profile.name.clone()
    } else {
        format!("{}:{}", profile.name, profile.model)
    };
    let environment = Environment {
        os: std::env::consts::OS.to_string(),
        shell: settings.shell.program.clone(),
        cwd: task.cwd.to_string_lossy().replace('\\', "/"),
        git_status: crate::agent_ui::git_status(task.cwd),
        blocks: Vec::new(),
    };
    let recorder = runs::RunStore::new(task.root)
        .start(task.prompt, &engine_name, &environment.cwd, task.parent)
        .context("cannot start the run trace")?;
    let trace = Rc::new(RefCell::new(Trace::new(Some(recorder))));
    trace.borrow_mut().user(task.prompt);
    let run = trace.borrow().id();
    let cancel = Cancel::default();
    let mut forward = |event: AgentEvent| {
        trace.borrow_mut().event(&event);
        on(&event);
    };
    let prompt = briefing(&environment, task.prompt);
    let mut session = None;
    let result = match profile.engine() {
        Some(engine) => {
            let system = team_context(Some(task.team), &rule_files);
            let (catalog, _) = crate::builtins::catalog(task.root, task.home, task.team);
            let mut mcp = crate::mcp::spec(task.home, task.team, run.as_deref(), &policy, &catalog);
            let channel = if task.interactive {
                crate::approval::Channel::open(Box::new(ask_terminal))
                    .map_err(|e| log::warn!("approvals: {e:#}"))
                    .ok()
            } else {
                None
            };
            if let Some(mcp) = mcp.as_mut().filter(|_| !task.hidden.is_empty()) {
                mcp.args.extend(["--hide".into(), task.hidden.join("|")]);
            }
            if let (Some(mcp), Some(channel)) = (&mut mcp, &channel) {
                mcp.env.extend(channel.env());
            }
            let request = engines::Request {
                prompt: &prompt,
                system: &system,
                cwd: task.cwd,
                resume: task.resume,
                fork: task.fork,
                policy: &policy,
                mcp: mcp.as_ref(),
            };
            let finish = engine.run(&request, &cancel, &mut forward);
            session = finish.session;
            let outcome = finish.outcome;
            for (approval, allowed) in channel.iter().flat_map(|c| c.decisions()) {
                trace.borrow_mut().approval(&approval, allowed);
            }
            outcome
        }
        None => {
            let provider: std::sync::Arc<dyn llm::LlmProvider> =
                match std::env::var_os("ARGUS_SCRIPTED_LLM") {
                    Some(path) => {
                        std::sync::Arc::new(crate::fake_llm::Scripted::load(Path::new(&path))?)
                    }
                    None => crate::agent_ui::build_provider(profile, task.key)
                        .map_err(anyhow::Error::msg)?,
                };
            let mut tools = agent_infra::tools(task.cwd);
            let (found, errors) = crate::builtins::catalog(task.root, task.home, task.team);
            for error in errors {
                log::warn!("action: {error}");
            }
            if let Some(tool) = actions::ActionTool::new(task.root.to_path_buf(), found) {
                tools.push(std::sync::Arc::new(tool));
            }
            let agent = Agent::new(tools, policy, settings.agent.max_steps);
            let mut chat =
                provider.start(&system_prompt(Some(task.team), &rule_files), &agent.specs());
            if task.interactive {
                let mut approver = AskTerminal(trace.clone());
                agent.run(&mut *chat, prompt, &mut approver, &cancel, &mut forward)
            } else {
                let mut approver = Refuse(trace.clone());
                agent.run(&mut *chat, prompt, &mut approver, &cancel, &mut forward)
            }
        }
    };
    drop(forward);
    if let Ok(trace) = Rc::try_unwrap(trace) {
        trace.into_inner().finish(&result);
    }
    Ok(Ran {
        result,
        run,
        session,
    })
}

pub(crate) fn print_event(event: &AgentEvent) {
    match event {
        AgentEvent::Stream(StreamEvent::Text(text)) => print!("{text}"),
        AgentEvent::Stream(_) => {}
        AgentEvent::Running { tool, subject } => println!("⚙ {tool} {subject}"),
        AgentEvent::Finished { tool, ok, output } => {
            let mark = if *ok { '✓' } else { '✗' };
            println!(
                "  {mark} {tool}: {}",
                output.lines().next().unwrap_or_default()
            );
        }
        AgentEvent::Denied { tool, reason } => println!("✗ {tool}: {reason}"),
        AgentEvent::Usage(usage) => {
            println!(
                " · {} in · {} out",
                usage.input + usage.cache_read + usage.cache_write,
                usage.output
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(preview: Option<String>) -> Approval {
        Approval {
            tool: "bash".into(),
            subject: "git push".into(),
            preview,
        }
    }

    #[test]
    fn only_a_yes_allows() {
        for (answer, allowed) in [
            ("y\n", true),
            ("si\n", true),
            ("\n", false),
            ("no\n", false),
            ("", false),
        ] {
            let mut out = Vec::new();
            assert_eq!(
                ask(&request(None), &mut answer.as_bytes(), &mut out),
                allowed,
                "{answer:?}"
            );
        }
    }

    #[test]
    fn a_long_preview_is_cut() {
        let preview = (0..30)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut out = Vec::new();
        ask(&request(Some(preview)), &mut "n\n".as_bytes(), &mut out);
        let shown = String::from_utf8(out).unwrap();
        assert!(shown.contains("bash wants to run: git push"));
        assert!(shown.contains("line 19") && !shown.contains("line 20"));
        assert!(shown.contains("… 10 more lines"));
    }

    #[test]
    fn hidden_documents_cannot_be_searched_either() {
        let policy = |hidden: &str| {
            let mut policy = Policy {
                allow_actions: vec!["docs.find".into(), "verify".into(), "tasker.ask".into()],
                ..Policy::default()
            };
            hide(&mut policy, &[hidden.into()]);
            policy
        };
        let secrets = policy("teams/acme/secrets");
        assert_eq!(secrets.allow_actions.len(), 3);
        assert_eq!(secrets.deny, ["teams/acme/secrets"]);
        assert_eq!(policy("teams/acme/docs").allow_actions, ["verify"]);
    }
}
