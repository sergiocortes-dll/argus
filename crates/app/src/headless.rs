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
    pub role: Option<Rule>,
}

pub(crate) struct Ran {
    pub result: Result<Outcome, LlmError>,
    pub run: Option<String>,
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

pub(crate) fn instruct(
    settings: &Settings,
    task: Instruction,
    on: &mut dyn FnMut(&AgentEvent),
) -> Result<Ran> {
    let rules = teams_infra::load_agent_rules(task.root)?;
    let policy = Policy {
        read_only: rules.read_only || task.read_only,
        deny: rules.deny,
        allow_commands: rules.allow_commands,
        allow_actions: rules.allow_actions,
    };
    let mut rule_files: Vec<Rule> = teams_infra::load_rule_files(task.root)
        .into_iter()
        .map(|(name, text)| Rule { name, text })
        .collect();
    rule_files.extend(task.role);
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
    let result = match profile.engine() {
        Some(engine) => {
            let system = team_context(Some(task.team), &rule_files);
            let (catalog, _) = crate::builtins::catalog(task.root, task.home, task.team);
            let mcp = crate::mcp::spec(task.home, task.team, run.as_deref(), &policy, &catalog);
            let request = engines::Request {
                prompt: &prompt,
                system: &system,
                cwd: task.cwd,
                resume: None,
                policy: &policy,
                mcp: mcp.as_ref(),
            };
            engine.run(&request, &cancel, &mut forward).outcome
        }
        None => {
            let provider =
                crate::agent_ui::build_provider(profile, task.key).map_err(anyhow::Error::msg)?;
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
            let mut approver = Refuse(trace.clone());
            agent.run(&mut *chat, prompt, &mut approver, &cancel, &mut forward)
        }
    };
    drop(forward);
    if let Ok(trace) = Rc::try_unwrap(trace) {
        trace.into_inner().finish(&result);
    }
    Ok(Ran { result, run })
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
                "· {} in · {} out",
                usage.input + usage.cache_read + usage.cache_write,
                usage.output
            )
        }
    }
}
