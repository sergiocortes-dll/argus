use std::cell::RefCell;
use std::fmt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use agent::{
    Agent, AgentEvent, Approval, Approver, Environment, Outcome, Policy, RecentBlock, Rule,
    briefing, system_prompt, team_context,
};
use llm::{Cancel, Conversation, LlmError, LlmProvider, StreamEvent, Usage};
use render::GridCell;
use teams_application::Credentials;
use terminal_infra::{BlockPart, Key, NamedKey};
use winit::event_loop::EventLoopProxy;

use crate::config::{Profile, ProviderKind};
use crate::follow::{Follow, FollowMsg};
use crate::shortcuts::Action;
use crate::trace::Trace;
use crate::view::{ACTIVE_FG, TAB_BG, TAB_FG, cell};
use crate::{App, AppEvent};

const ANSWER_FG: [u8; 3] = [0xd8, 0xde, 0xe9];
const DIM_FG: [u8; 3] = [0x7f, 0x84, 0x8e];
const TOOL_FG: [u8; 3] = [0x61, 0xaf, 0xef];
const OK_FG: [u8; 3] = [0x98, 0xc3, 0x79];
const ERROR_FG: [u8; 3] = [0xe0, 0x6c, 0x75];
const ASK_FG: [u8; 3] = [0xe5, 0xc0, 0x7b];
const RECENT_BLOCKS: usize = 3;
const FIX_PROMPT: &str = "Explain why this command failed and how to fix it.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    User,
    Answer,
    Thinking,
    Tool,
    Ok,
    Failed,
    Note,
    Error,
}

pub(crate) enum Session {
    Chat(Box<dyn Conversation>),
    Engine(String),
}

enum Backend {
    Llm(Arc<dyn LlmProvider>),
    Cli(engines::CliEngine),
}

pub(crate) struct ChatBox(Option<Session>);

impl fmt::Debug for ChatBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ChatBox")
    }
}

#[derive(Debug)]
pub(crate) enum AgentMsg {
    Event(AgentEvent),
    Ask(Approval, mpsc::Sender<bool>),
    Done(Result<Outcome, LlmError>, ChatBox, Option<String>),
}

struct Pending {
    approval: Approval,
    reply: mpsc::Sender<bool>,
}

struct Running {
    id: u64,
    cancel: Cancel,
}

#[derive(Default)]
pub(crate) struct AgentView {
    pub open: bool,
    input: String,
    lines: Vec<(Kind, String)>,
    scroll: usize,
    running: Option<Running>,
    pending: Option<Pending>,
    chat: Option<Session>,
    usage: Usage,
    focus: Option<RecentBlock>,
    run: Option<String>,
    follow: Option<Follow>,
}

struct UiApprover {
    proxy: EventLoopProxy<AppEvent>,
    id: u64,
    cancel: Cancel,
    trace: Rc<RefCell<Trace>>,
}

impl Approver for UiApprover {
    fn approve(&mut self, request: &Approval) -> bool {
        let (sender, receiver) = mpsc::channel();
        if self
            .proxy
            .send_event(AppEvent::Agent(
                self.id,
                AgentMsg::Ask(request.clone(), sender),
            ))
            .is_err()
        {
            return false;
        }
        let answer = loop {
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(answer) => break answer,
                Err(mpsc::RecvTimeoutError::Timeout) if !self.cancel.cancelled() => {}
                Err(_) => break false,
            }
        };
        self.trace.borrow_mut().approval(request, answer);
        answer
    }
}

impl AgentView {
    pub(crate) fn replay(id: &str, entries: &[runs::Entry]) -> Self {
        let mut view = Self {
            open: true,
            ..Self::default()
        };
        view.push(
            Kind::Note,
            format!("run {id} · replay; Enter starts a new conversation"),
        );
        for entry in entries {
            view.recorded(&entry.event);
        }
        view
    }

    pub(crate) fn following(follow: Follow, title: String) -> Self {
        let mut view = Self {
            open: true,
            follow: Some(follow),
            ..Self::default()
        };
        view.push(Kind::Note, title);
        view
    }

    pub(crate) fn followed(&mut self, id: u64, message: FollowMsg) -> bool {
        if self.follow.as_ref().map(|follow| follow.id) != Some(id) {
            return false;
        }
        match message {
            FollowMsg::Stage(title) => self.push(Kind::Note, title),
            FollowMsg::Entries(entries) => {
                for entry in &entries {
                    self.recorded(&entry.event);
                }
            }
            FollowMsg::End(text) => {
                self.follow = None;
                self.push(Kind::Note, text);
            }
        }
        true
    }

    fn recorded(&mut self, event: &runs::Event) {
        match event {
            runs::Event::Started { .. } => {}
            runs::Event::Message { role, text } => {
                let kind = match role {
                    runs::Role::User => Kind::User,
                    runs::Role::Assistant => Kind::Answer,
                    runs::Role::Thinking => Kind::Thinking,
                };
                self.push(kind, text.clone());
            }
            runs::Event::Tool { tool, subject } => {
                self.event(AgentEvent::Running {
                    tool: tool.clone(),
                    subject: subject.clone(),
                });
            }
            runs::Event::ToolDone { tool, ok, output } => self.event(AgentEvent::Finished {
                tool: tool.clone(),
                ok: *ok,
                output: output.clone(),
            }),
            runs::Event::Action {
                name, ok, output, ..
            } => {
                self.event(AgentEvent::Running {
                    tool: format!("action {name}"),
                    subject: String::new(),
                });
                self.event(AgentEvent::Finished {
                    tool: name.clone(),
                    ok: *ok,
                    output: output.clone(),
                });
            }
            runs::Event::Approval {
                tool,
                subject,
                decision,
            } => {
                let word = format!("{decision:?}").to_lowercase();
                self.push(Kind::Note, format!("  {word}: {tool} {subject}"));
            }
            runs::Event::Usage {
                input,
                output,
                cache_read,
                cache_write,
            } => self.usage.add(Usage {
                input: *input,
                output: *output,
                cache_read: *cache_read,
                cache_write: *cache_write,
            }),
            runs::Event::Finished { outcome, reason } => {
                let outcome = format!("{outcome:?}").to_lowercase();
                let text = if reason.is_empty() {
                    format!("finished: {outcome}")
                } else {
                    format!("finished: {outcome}: {reason}")
                };
                self.push(Kind::Note, text);
            }
        }
    }

    pub(crate) fn busy(&self) -> bool {
        self.running.is_some()
    }

    fn push(&mut self, kind: Kind, text: impl Into<String>) {
        self.lines.push((kind, text.into()));
        self.scroll = 0;
    }

    fn append(&mut self, kind: Kind, text: &str) {
        match self.lines.last_mut() {
            Some((last, line)) if *last == kind => line.push_str(text),
            _ => self.lines.push((kind, text.to_string())),
        }
        self.scroll = 0;
    }

    fn event(&mut self, event: AgentEvent) {
        match event {
            AgentEvent::Stream(StreamEvent::Text(text)) => self.append(Kind::Answer, &text),
            AgentEvent::Stream(StreamEvent::Thinking(text)) => self.append(Kind::Thinking, &text),
            AgentEvent::Stream(StreamEvent::ToolStarted(_)) => {}
            AgentEvent::Running { tool, subject } => {
                self.push(Kind::Tool, format!("⚙ {tool} {subject}"))
            }
            AgentEvent::Finished { tool, ok, output } => {
                let first = output
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .replace('\t', "  ");
                let more = output.lines().count().saturating_sub(1);
                let tail = if more > 0 {
                    format!("  (+{more} lines)")
                } else {
                    String::new()
                };
                let kind = if ok { Kind::Ok } else { Kind::Failed };
                let mark = if ok { "✓" } else { "✗" };
                self.push(kind, format!("  {mark} {tool}: {first}{tail}"));
            }
            AgentEvent::Denied { tool, reason } => {
                self.push(Kind::Failed, format!("  ✗ {tool}: {reason}"));
            }
            AgentEvent::Usage(usage) => self.usage.add(usage),
        }
    }

    fn rows(&self, width: usize) -> Vec<(Kind, String)> {
        let mut rows = Vec::new();
        for (kind, text) in &self.lines {
            let text = text.trim_end_matches('\n');
            for (n, line) in text.replace('\t', "    ").split('\n').enumerate() {
                let prefix = match (kind, n) {
                    (Kind::User, 0) => "› ",
                    (Kind::User, _) => "  ",
                    _ => "",
                };
                wrap(&format!("{prefix}{line}"), width, |piece| {
                    rows.push((*kind, piece));
                });
            }
        }
        rows
    }

    pub(crate) fn draw(&self, profile: &Profile, cells: &mut [GridCell], cols: usize, rows: usize) {
        if cols < 10 || rows < 6 {
            return;
        }
        let width = cols - 2;
        let height = (rows * 3 / 5).max(6).min(rows);
        let top = rows - height;
        let mut lines: Vec<(String, [u8; 3], bool)> = Vec::new();
        let status = if self.pending.is_some() {
            "waiting for you"
        } else if self.running.is_some() {
            "working · Esc stops"
        } else if self.follow.is_some() {
            "live · Esc closes"
        } else {
            "Enter sends · Esc closes · /new starts over"
        };
        let spent = if self.usage.input + self.usage.output > 0 {
            format!(
                " · {} in {} out",
                tokens(self.usage.input),
                tokens(self.usage.output)
            )
        } else {
            String::new()
        };
        lines.push((
            format!(
                " agent · {} {}{spent} · {status}",
                profile.name, profile.model
            ),
            ACTIVE_FG,
            true,
        ));
        let footer: Vec<(String, [u8; 3], bool)> = match &self.pending {
            Some(pending) => {
                let mut out = vec![(
                    format!(
                        " Allow {} {} ? y / n",
                        pending.approval.tool, pending.approval.subject
                    ),
                    ASK_FG,
                    true,
                )];
                if let Some(preview) = &pending.approval.preview {
                    for line in preview.lines().take(height / 2) {
                        let color = if line.starts_with('+') {
                            OK_FG
                        } else if line.starts_with('-') {
                            ERROR_FG
                        } else {
                            DIM_FG
                        };
                        wrap(&format!("   {line}"), width, |piece| {
                            out.push((piece, color, false))
                        });
                    }
                }
                out
            }
            None => vec![(format!(" › {}▏", self.input), ACTIVE_FG, false)],
        };
        let body = height.saturating_sub(1 + footer.len()).max(1);
        let all = self.rows(width.saturating_sub(1));
        let end = all
            .len()
            .saturating_sub(self.scroll.min(all.len().saturating_sub(body)));
        let start = end.saturating_sub(body);
        for (kind, text) in &all[start..end] {
            let (color, bold) = match kind {
                Kind::User => (ACTIVE_FG, true),
                Kind::Answer => (ANSWER_FG, false),
                Kind::Thinking | Kind::Note => (DIM_FG, false),
                Kind::Tool => (TOOL_FG, false),
                Kind::Ok => (OK_FG, false),
                Kind::Failed | Kind::Error => (ERROR_FG, false),
            };
            lines.push((format!(" {text}"), color, bold));
        }
        while lines.len() + footer.len() < height {
            lines.push((String::new(), TAB_FG, false));
        }
        lines.extend(footer);
        for (offset, (text, fg, bold)) in lines.iter().take(height).enumerate() {
            let row = top + offset;
            let line = &mut cells[row * cols + 1..row * cols + 1 + width];
            line.fill(cell(' ', *fg, TAB_BG, *bold));
            for (slot, ch) in line.iter_mut().zip(text.chars()) {
                *slot = cell(ch, *fg, TAB_BG, *bold);
            }
        }
    }
}

fn tokens(count: u64) -> String {
    if count < 1000 {
        count.to_string()
    } else {
        format!("{:.1}k", count as f64 / 1000.0)
    }
}

fn wrap(text: &str, width: usize, mut out: impl FnMut(String)) {
    let width = width.max(1);
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        out(String::new());
        return;
    }
    for piece in chars.chunks(width) {
        out(piece.iter().collect());
    }
}

impl App {
    pub(crate) fn toggle_agent(&mut self) {
        let fix = self.failed_selected_block();
        let view = self.agent.get_or_insert_with(AgentView::default);
        view.open = !view.open || fix.is_some();
        if view.open
            && let Some(block) = fix
        {
            if view.input.is_empty() && view.running.is_none() {
                view.input = FIX_PROMPT.to_string();
            }
            view.focus = Some(block);
        }
        self.pacer.mark_dirty();
    }

    fn failed_selected_block(&self) -> Option<RecentBlock> {
        let pane = self
            .workspace
            .focused()
            .and_then(|id| self.workspace.pane(id))?;
        let id = pane.block?;
        let block = pane.emulator.blocks().find(|b| b.id == id && b.failed())?;
        Some(RecentBlock {
            command: block.command.clone(),
            exit: block.exit,
            output: pane
                .emulator
                .block_text(id, BlockPart::Output)
                .unwrap_or_default(),
        })
    }

    pub(crate) fn agent_open(&self) -> bool {
        self.agent.as_ref().is_some_and(|view| view.open)
    }

    pub(crate) fn agent_key(&mut self, key: &Key<'_>) {
        let action = self.settings.keymap.action(key, self.mods, self.logo);
        if action == Some(Action::Agent) {
            self.toggle_agent();
            return;
        }
        if action == Some(Action::Runs) {
            self.open_runs_panel();
            return;
        }
        if action == Some(Action::Pipelines) {
            self.open_pipelines_panel();
            return;
        }
        let paste = action == Some(Action::Paste)
            || matches!(key, Key::Char { base: "v" | "V", .. }
                if self.mods.ctrl && !self.mods.shift && !self.mods.alt && !self.logo);
        let plain = !self.mods.ctrl && !self.mods.alt && !self.logo;
        let pasted = if paste { self.clipboard.get() } else { None };
        let Some(view) = self.agent.as_mut() else {
            return;
        };
        if let Some(pending) = view.pending.take() {
            let answer = match key {
                Key::Char {
                    base: "y" | "Y", ..
                }
                | Key::Named(NamedKey::Enter) => Some(true),
                Key::Char {
                    base: "n" | "N", ..
                }
                | Key::Named(NamedKey::Escape) => Some(false),
                _ => None,
            };
            match answer {
                Some(answer) => {
                    let _ = pending.reply.send(answer);
                    let word = if answer { "allowed" } else { "declined" };
                    view.push(
                        Kind::Note,
                        format!(
                            "  {word}: {} {}",
                            pending.approval.tool, pending.approval.subject
                        ),
                    );
                }
                None => view.pending = Some(pending),
            }
            self.pacer.mark_dirty();
            return;
        }
        match key {
            _ if pasted.is_some() => {
                let text = pasted.unwrap_or_default();
                view.input
                    .push_str(&text.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            Key::Named(NamedKey::Escape) => match &view.running {
                Some(running) => running.cancel.cancel(),
                None => {
                    view.follow = None;
                    view.open = false;
                }
            },
            Key::Named(NamedKey::Enter) => {
                if view.running.is_none() && view.follow.is_none() {
                    let input = std::mem::take(&mut view.input);
                    self.submit_agent(input.trim().to_string());
                }
            }
            Key::Named(NamedKey::Backspace) => {
                view.input.pop();
            }
            Key::Named(NamedKey::PageUp) => view.scroll += 10,
            Key::Named(NamedKey::PageDown) => view.scroll = view.scroll.saturating_sub(10),
            Key::Named(NamedKey::Space) if plain => view.input.push(' '),
            Key::Char {
                text: Some(text), ..
            } if plain => view.input.extend(text.chars().filter(|c| !c.is_control())),
            _ => {}
        }
        self.pacer.mark_dirty();
    }

    fn submit_agent(&mut self, prompt: String) {
        if prompt.is_empty() {
            return;
        }
        if prompt == "/new" {
            if let Some(view) = &mut self.agent {
                view.chat = None;
                view.run = None;
                view.lines.clear();
                view.usage = Usage::default();
                view.focus = None;
                view.push(Kind::Note, "new conversation");
            }
            return;
        }
        let cli = self
            .fake_llm
            .is_none()
            .then(|| self.settings.agent.profile.engine())
            .flatten();
        let backend = match cli {
            Some(engine) => Backend::Cli(engine),
            None => match self.llm_provider() {
                Ok(provider) => Backend::Llm(provider),
                Err(error) => {
                    if let Some(view) = &mut self.agent {
                        view.push(Kind::Error, error);
                    }
                    return;
                }
            },
        };
        let team = self
            .teams
            .as_ref()
            .and_then(|teams| teams.active_team().ok());
        let mcp_catalog = self
            .action_catalog()
            .ok()
            .and_then(|(_, found, _)| Some((self.team_env.as_ref()?.home.clone(), found)));
        let action_tool = self
            .action_catalog()
            .ok()
            .and_then(|(root, found, errors)| {
                for error in errors {
                    log::warn!("action: {error}");
                }
                actions::ActionTool::new(root, found)
            });
        let runs_root = match (&team, &self.team_env) {
            (Some((root, _)), _) => root.clone(),
            (None, Some(env)) => env.home.clone(),
            (None, None) => std::env::temp_dir().join("argus"),
        };
        let engine = if self.fake_llm.is_some() {
            "fake".to_string()
        } else {
            let profile = &self.settings.agent.profile;
            format!("{}:{}", profile.name, profile.model)
        };
        let (policy, rules, team_name) = match &team {
            Some((root, team)) => match teams_infra::load_agent_rules(root) {
                Ok(rules) => (
                    Policy {
                        read_only: rules.read_only,
                        deny: rules.deny,
                        allow_commands: rules.allow_commands,
                        allow_actions: rules.allow_actions,
                        read_only_actions: mcp_catalog
                            .as_ref()
                            .map(|(_, found)| actions::read_only_names(found))
                            .unwrap_or_default(),
                        workdir: None,
                    },
                    teams_infra::load_rule_files(root)
                        .into_iter()
                        .map(|(name, text)| Rule { name, text })
                        .collect(),
                    Some(team.name().to_string()),
                ),
                Err(error) => {
                    if let Some(view) = &mut self.agent {
                        view.push(Kind::Error, format!("{error:#}"));
                    }
                    return;
                }
            },
            None => (Policy::default(), Vec::new(), None),
        };
        let root = self
            .focused_cwd()
            .or_else(|| self.team_cwd())
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let policy = Policy {
            workdir: Some(root.to_string_lossy().into_owned()),
            ..policy
        };
        if self.script.is_some()
            && let Some(env) = &self.team_env
            && !agent_infra::Workspace::new(&env.home).inside(&root)
        {
            if let Some(view) = &mut self.agent {
                view.push(
                    Kind::Error,
                    format!("script mode: {} is outside the script home", root.display()),
                );
            }
            return;
        }
        let mut blocks = self.recent_blocks();
        let id = self.next_job;
        self.next_job += 1;
        let cancel = Cancel::default();
        let max_steps = self.settings.agent.max_steps;
        let shell = self.settings.shell.program.clone();
        let proxy = self.proxy.clone();
        let Some(view) = &mut self.agent else {
            return;
        };
        if let Some(focus) = view.focus.take() {
            blocks.retain(|block| block != &focus);
            blocks.push(focus);
        }
        view.push(Kind::User, prompt.clone());
        view.running = Some(Running {
            id,
            cancel: cancel.clone(),
        });
        let chat = view.chat.take();
        let parent = chat.as_ref().and(view.run.clone());
        let system = match &backend {
            Backend::Llm(_) => system_prompt(team_name.as_deref(), &rules),
            Backend::Cli(_) => team_context(team_name.as_deref(), &rules),
        };
        thread::spawn(move || {
            let environment = Environment {
                os: std::env::consts::OS.to_string(),
                shell,
                cwd: root.to_string_lossy().replace('\\', "/"),
                git_status: git_status(&root),
                blocks,
            };
            let recorder = runs::RunStore::new(&runs_root)
                .start(&prompt, &engine, &environment.cwd, parent.as_deref())
                .map_err(|error| log::warn!("run trace: {error:#}"))
                .ok();
            let trace = Rc::new(RefCell::new(Trace::new(recorder)));
            trace.borrow_mut().user(&prompt);
            let run = trace.borrow().id();
            let approvals = if matches!(backend, Backend::Cli(_)) {
                let asker = proxy.clone();
                let stop = cancel.clone();
                crate::approval::Channel::open(Box::new(move |approval: &Approval| {
                    let (sender, receiver) = mpsc::channel();
                    if asker
                        .send_event(AppEvent::Agent(id, AgentMsg::Ask(approval.clone(), sender)))
                        .is_err()
                    {
                        return false;
                    }
                    loop {
                        match receiver.recv_timeout(Duration::from_millis(100)) {
                            Ok(answer) => break answer,
                            Err(mpsc::RecvTimeoutError::Timeout) if !stop.cancelled() => {}
                            Err(_) => break false,
                        }
                    }
                }))
                .map_err(|error| log::warn!("approvals: {error:#}"))
                .ok()
            } else {
                None
            };
            let record_approvals = |trace: &RefCell<Trace>| {
                for (approval, allowed) in approvals.iter().flat_map(|c| c.decisions()) {
                    trace.borrow_mut().approval(&approval, allowed);
                }
            };
            let events = proxy.clone();
            let mut on = |event: AgentEvent| {
                record_approvals(&trace);
                trace.borrow_mut().event(&event);
                let _ = events.send_event(AppEvent::Agent(id, AgentMsg::Event(event)));
            };
            let (result, session) = match backend {
                Backend::Llm(provider) => {
                    let mut tools = agent_infra::tools(&root);
                    if let Some(tool) = action_tool {
                        tools.push(std::sync::Arc::new(tool));
                    }
                    let agent = Agent::new(tools, policy, max_steps);
                    let mut chat = match chat {
                        Some(Session::Chat(chat)) => chat,
                        _ => provider.start(&system, &agent.specs()),
                    };
                    let mut approver = UiApprover {
                        proxy: proxy.clone(),
                        id,
                        cancel: cancel.clone(),
                        trace: trace.clone(),
                    };
                    let result = agent.run(
                        &mut *chat,
                        briefing(&environment, &prompt),
                        &mut approver,
                        &cancel,
                        &mut on,
                    );
                    (result, Some(Session::Chat(chat)))
                }
                Backend::Cli(engine) => {
                    let resume = match chat {
                        Some(Session::Engine(session)) => Some(session),
                        _ => None,
                    };
                    let prompt = briefing(&environment, &prompt);
                    let mut mcp = match (&mcp_catalog, &team_name) {
                        (Some((home, catalog)), Some(team)) => {
                            crate::mcp::spec(home, team, run.as_deref(), &policy, catalog)
                        }
                        _ => None,
                    };
                    if let (Some(mcp), Some(channel)) = (&mut mcp, &approvals) {
                        mcp.env.extend(channel.env());
                    }
                    let request = engines::Request {
                        prompt: &prompt,
                        system: &system,
                        cwd: &root,
                        resume: resume.as_deref(),
                        fork: false,
                        policy: &policy,
                        mcp: mcp.as_ref(),
                    };
                    let finish = engine.run(&request, &cancel, &mut on);
                    (finish.outcome, finish.session.map(Session::Engine))
                }
            };
            record_approvals(&trace);
            if let Ok(trace) = Rc::try_unwrap(trace) {
                trace.into_inner().finish(&result);
            }
            let _ = proxy.send_event(AppEvent::Agent(
                id,
                AgentMsg::Done(result, ChatBox(session), run),
            ));
        });
        self.pacer.mark_dirty();
    }

    fn recent_blocks(&self) -> Vec<RecentBlock> {
        let Some(pane) = self
            .workspace
            .focused()
            .and_then(|id| self.workspace.pane(id))
        else {
            return Vec::new();
        };
        let finished: Vec<_> = pane.emulator.blocks().filter(|b| b.finished()).collect();
        finished
            .iter()
            .rev()
            .take(RECENT_BLOCKS)
            .rev()
            .map(|block| RecentBlock {
                command: block.command.clone(),
                exit: block.exit,
                output: pane
                    .emulator
                    .block_text(block.id, BlockPart::Output)
                    .unwrap_or_default(),
            })
            .collect()
    }

    fn llm_provider(&mut self) -> Result<Arc<dyn LlmProvider>, String> {
        if let Some(fake) = &self.fake_llm {
            return Ok(fake.clone());
        }
        let profile = self.settings.agent.profile.clone();
        if let Some((cached, provider)) = &self.llm
            && *cached == profile
        {
            return Ok(provider.clone());
        }
        let key = self.agent_key_for(&profile.name)?;
        let provider = build_provider(&profile, key)?;
        self.llm = Some((profile, provider.clone()));
        Ok(provider)
    }

    fn agent_key_for(&self, profile: &str) -> Result<Option<String>, String> {
        let Some(env) = &self.team_env else {
            return Ok(None);
        };
        env.secrets
            .get(&agent_key_name(profile))
            .map(|found| found.map(|credential| credential.token))
            .map_err(|error| format!("cannot read the agent key: {error:#}"))
    }

    pub(crate) fn agent_message(&mut self, id: u64, message: AgentMsg) {
        let Some(view) = &mut self.agent else {
            return;
        };
        if view.running.as_ref().map(|running| running.id) != Some(id) {
            if let AgentMsg::Ask(_, reply) = message {
                let _ = reply.send(false);
            }
            return;
        }
        match message {
            AgentMsg::Event(event) => view.event(event),
            AgentMsg::Ask(approval, reply) => {
                view.open = true;
                view.pending = Some(Pending { approval, reply });
            }
            AgentMsg::Done(result, ChatBox(chat), run) => {
                view.running = None;
                if let Some(run) = &run {
                    view.run = Some(run.clone());
                }
                view.pending = None;
                match result {
                    Ok(Outcome::Done(_)) => {
                        view.chat = chat;
                    }
                    Ok(Outcome::Stopped(reason)) => {
                        view.chat = chat;
                        view.push(Kind::Note, format!("stopped: {reason}"));
                    }
                    Err(LlmError::Cancelled) => {
                        view.run = None;
                        view.push(Kind::Note, "stopped; the conversation starts over");
                    }
                    Err(error) => {
                        view.run = None;
                        view.push(Kind::Error, error.to_string());
                    }
                }
                if let Some(run) = run {
                    view.push(Kind::Note, format!("run {run}"));
                }
            }
        }
        self.pacer.mark_dirty();
    }
}

pub(crate) fn agent_key_name(profile: &str) -> String {
    format!("argus/agent/{profile}")
}

pub(crate) fn build_provider(
    profile: &crate::config::Profile,
    key: Option<String>,
) -> Result<Arc<dyn LlmProvider>, String> {
    let provider: Arc<dyn LlmProvider> = match profile.provider {
            ProviderKind::Anthropic => Arc::new(
                llm_infra::Anthropic::new(llm_infra::AnthropicConfig {
                    model: profile.model.clone(),
                    effort: profile.effort,
                    api_key: key,
                    base_url: profile.base_url.clone(),
                    max_retries: None,
                })
                .map_err(|error| {
                    format!("{error}. Sign in with `ant auth login`, set ANTHROPIC_API_KEY, or run `argus agent key {}`", profile.name)
                })?,
            ),
            ProviderKind::Cli(_) => return Err("a CLI engine has no API provider".into()),
            ProviderKind::OpenAi => Arc::new(llm_infra::OpenAi::new(llm_infra::OpenAiConfig {
                base_url: profile.base_url.clone().unwrap_or_default(),
                model: profile.model.clone(),
                api_key: key,
            })),
        };
    Ok(provider)
}

pub(crate) fn git_status(root: &std::path::Path) -> Option<String> {
    let mut command = Command::new("git");
    command
        .args(["status", "--short", "--branch"])
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_wrap_and_prefix_the_user_turn() {
        let mut view = AgentView::default();
        view.push(Kind::User, "hello there");
        view.append(Kind::Answer, "abc");
        view.append(Kind::Answer, "def\nxy");
        assert_eq!(
            view.rows(5),
            vec![
                (Kind::User, "› hel".to_string()),
                (Kind::User, "lo th".to_string()),
                (Kind::User, "ere".to_string()),
                (Kind::Answer, "abcde".to_string()),
                (Kind::Answer, "f".to_string()),
                (Kind::Answer, "xy".to_string()),
            ]
        );
    }

    #[test]
    fn token_counts_are_short() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(12_345), "12.3k");
    }

    #[test]
    fn tool_events_become_short_lines() {
        let mut view = AgentView::default();
        view.event(AgentEvent::Running {
            tool: "read_file".into(),
            subject: "a.rs".into(),
        });
        view.event(AgentEvent::Finished {
            tool: "read_file".into(),
            ok: true,
            output: "1\tfn main\n2\t}".into(),
        });
        view.event(AgentEvent::Usage(Usage {
            input: 1500,
            ..Usage::default()
        }));
        assert_eq!(view.lines[0], (Kind::Tool, "⚙ read_file a.rs".into()));
        assert_eq!(
            view.lines[1],
            (Kind::Ok, "  ✓ read_file: 1  fn main  (+1 lines)".into())
        );
        assert_eq!(view.usage.input, 1500);
    }
}
