use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use teams_application::Credentials;

use crate::teams::Env;
use agent::{Outcome, Rule};
use anyhow::{Context, Result, bail};
use pipelines::{
    AgentStep, Call, Executor, Pipeline, Review, Stage, State, Status, Step, StepResult,
};

use crate::config::{Profile, Settings};

pub(crate) struct Exec<'a> {
    pub settings: &'a Settings,
    pub env: &'a Env,
    pub team: &'a str,
    pub root: &'a Path,
    pub interactive: bool,
}

impl Exec<'_> {
    fn key(&self, profile: &str) -> Option<String> {
        self.env
            .secrets
            .get(&crate::agent_ui::agent_key_name(profile))
            .ok()
            .flatten()
            .map(|credential| credential.token)
    }

    fn role(&self, name: &str) -> Result<Rule> {
        let path = self.root.join("roles").join(format!("{name}.md"));
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("role {name} has no {}", path.display()))?;
        Ok(Rule {
            name: format!("role {name}"),
            text,
        })
    }

    fn profiles(&self) -> Vec<String> {
        self.settings.agent.profiles.keys().cloned().collect()
    }

    fn profile(&self, name: Option<&str>) -> Result<&Profile> {
        let Some(name) = name else {
            return Ok(&self.settings.agent.profile);
        };
        let found = self.settings.agent.profiles.get(name);
        found.with_context(|| format!("no agent profile {name:?} in config.toml"))
    }

    fn folder(&self, name: &str) -> String {
        let mut parts: Vec<_> = self.root.components().rev().take(2).collect();
        parts.reverse();
        let folder: PathBuf = parts.into_iter().collect();
        format!("{}/{name}", folder.to_string_lossy())
    }

    // A reviewer does not see what others said about the change; the one for quality, not even why it was made.
    fn hidden(&self, step: &AgentStep, parent: &str, cwd: Option<&Path>) -> Vec<String> {
        let Some(review) = step.review else {
            let root = cwd.is_none().then(|| self.folder("secrets"));
            return root.into_iter().collect();
        };
        let own = format!("pipelines/runs/{parent}.json");
        let mut names = vec!["docs", "runs", "conversations", own.as_str()];
        if review == Review::Quality {
            names.extend(["tasks", "pipelines/runs"]);
        }
        names.into_iter().map(|name| self.folder(name)).collect()
    }

    fn try_agent(&self, call: &Call) -> Result<StepResult> {
        let stage = call.stage;
        let step = stage
            .agent()
            .with_context(|| format!("{} is not an agent stage", stage.name))?;
        let employee = match &step.job {
            Some(job) => Some(staff::find(self.root, job, call.employee)?),
            None => None,
        };
        let sheet = employee.as_ref().map(|employee| &employee.sheet);
        let named = step.profile.as_deref();
        let profile = self.profile(named.or_else(|| sheet?.profile.as_deref()))?;
        let mut rules = Vec::new();
        rules.extend(
            step.role
                .as_deref()
                .map(|name| self.role(name))
                .transpose()?,
        );
        rules.extend(sheet.map(|sheet| Rule {
            name: format!("your job: {}", sheet.job),
            text: sheet.instructions.clone(),
        }));
        let cwd = call.cwd.unwrap_or(self.root);
        if !cwd.is_dir() {
            bail!("{} is not a folder", cwd.display());
        }
        let name = profile.name.as_str();
        let who = employee.as_ref().map(|employee| employee.name.clone());
        let shown = who.as_ref().map_or(String::new(), |who| format!(": {who}"));
        println!("\n▶ {}{shown} on {name}", stage.name);
        let run = |resume: Option<&str>| {
            crate::headless::instruct(
                self.settings,
                crate::headless::Instruction {
                    prompt: call.prompt,
                    team: self.team,
                    root: self.root,
                    cwd,
                    home: &self.env.home,
                    key: self.key(name),
                    parent: Some(call.parent),
                    profile: Some(profile),
                    read_only: step.read_only || sheet.is_some_and(|s| !staff::writes(&s.job)),
                    rules: rules.clone(),
                    interactive: self.interactive,
                    resume,
                    fork: false,
                    hidden: self.hidden(step, call.parent, call.cwd),
                },
                &mut crate::headless::print_event,
            )
        };
        let resume = call.resume.and_then(|session| session.strip_prefix(name));
        let resume = resume.and_then(|session| session.strip_prefix(' '));
        let mut ran = run(resume)?;
        if resume.is_some() && ran.result.as_ref().is_err_and(lost_session) {
            println!("the earlier conversation is gone; starting a new one");
            ran = run(None)?;
        }
        println!();
        let (ok, output) = match ran.result {
            Ok(Outcome::Done(text)) => (true, text),
            Ok(Outcome::Stopped(reason)) => (false, format!("stopped: {reason}")),
            Err(error) => (false, error.to_string()),
        };
        let mut result = StepResult {
            ok,
            output,
            run: ran.run,
            session: ran.session.map(|session| format!("{name} {session}")),
            employee: who,
            ..StepResult::default()
        };
        if ok && step.chooses {
            self.choose(&mut result);
        }
        Ok(result)
    }

    // A reply that cannot be used leaves the usual employees, and says so.
    fn choose(&self, result: &mut StepResult) {
        let usual = staff::JOBS.map(|job| (format!("employee.{job}"), job.to_string()));
        result.set.extend(usual);
        match staff::choice(self.root, &self.profiles(), &result.output) {
            Ok(choice) => {
                for (job, name) in choice.jobs {
                    result.set.insert(format!("employee.{job}"), name);
                }
                let names: Vec<&str> = choice.hires.iter().map(|h| h.name.as_str()).collect();
                if !names.is_empty() {
                    result.ask = Some(format!("Approve the new employee {}", names.join(" and ")));
                }
                let hires: Option<BTreeMap<&str, &staff::Sheet>> = (!names.is_empty()).then(|| {
                    choice
                        .hires
                        .iter()
                        .map(|h| (h.name.as_str(), &h.sheet))
                        .collect()
                });
                let text = hires.and_then(|hires| serde_json::to_string(&hires).ok());
                result.set.insert(HIRES.into(), text.unwrap_or_default());
            }
            Err(error) => {
                let note = format!("\n\nThe usual employees do this work: {error:#}");
                print!("{note}");
                result.output.push_str(&note);
                result.set.insert(HIRES.into(), String::new());
            }
        }
    }

    pub(crate) fn ask_tasker(&self, run: &str, question: &str) -> Result<String> {
        let state = pipelines::RunStore::new(self.root).load(run)?;
        let session = state.sessions.get(staff::TASKER);
        let session = session.with_context(|| format!("run {run} has no tasker to ask"))?;
        let (name, session) = session.split_once(' ').context("the session is damaged")?;
        let tasker = state.vars.get("employee.tasker").map(String::as_str);
        let tasker = staff::find(self.root, staff::TASKER, tasker)?;
        let prompt = format!(
            "Someone who is building part of this work asks you the question below. Answer it in a few sentences from the spec, what the person said and the code. If only the person who asked for the work can answer, say so and say what you would choose. Do not edit any file.\n\n{question}"
        );
        let ran = crate::headless::instruct(
            self.settings,
            crate::headless::Instruction {
                prompt: &prompt,
                team: self.team,
                root: self.root,
                cwd: self.root,
                home: &self.env.home,
                key: self.key(name),
                parent: Some(run),
                profile: Some(self.profile(Some(name))?),
                read_only: true,
                rules: vec![Rule {
                    name: "your job: tasker".into(),
                    text: tasker.sheet.instructions,
                }],
                interactive: false,
                resume: Some(session),
                fork: true,
                hidden: vec![self.folder("secrets")],
            },
            &mut |_| {},
        )?;
        match ran.result {
            Ok(Outcome::Done(text)) => Ok(text),
            Ok(Outcome::Stopped(reason)) => bail!("the tasker stopped: {reason}"),
            Err(error) => bail!("{error}"),
        }
    }
}

pub(crate) const HIRES: &str = "hires";

fn lost_session(error: &llm::LlmError) -> bool {
    let text = error.to_string().to_lowercase();
    text.contains("no conversation found") || text.contains("session not found")
}

pub(crate) fn hires(state: &State) -> BTreeMap<String, staff::Sheet> {
    let text = state.vars.get(HIRES).map_or("", String::as_str);
    serde_json::from_str(text).unwrap_or_default()
}

// The new employees the person just approved start to exist here.
fn hire(root: &Path, state: &mut State) -> Result<()> {
    let hires = hires(state);
    state.vars.remove(HIRES);
    let approved = state.decisions.last().is_some_and(|d| d.feedback.is_none());
    for (name, sheet) in hires.into_iter().filter(|_| approved) {
        let text = staff::Hire { name, sheet };
        let path = staff::hire(root, &text.name, &text.text()?)?;
        println!("new employee {} ({})", text.name, path.display());
    }
    Ok(())
}

impl Executor for Exec<'_> {
    fn recent_commits(&self, cwd: &Path) -> Vec<String> {
        teams_infra::GitCli
            .recent_titles(cwd, 10)
            .unwrap_or_default()
    }

    fn changed(&self, cwd: &Path) -> bool {
        let files = teams_infra::GitCli.changed_files(cwd);
        files.map_or(true, |files| !files.is_empty())
    }

    fn branch_commits(&self, cwd: &Path) -> Vec<String> {
        crate::library::branch_commits(&self.env.home, self.team, self.root, cwd)
            .unwrap_or_default()
    }

    fn employees(&self) -> String {
        staff::list(self.root, &self.profiles())
    }

    fn repositories(&self) -> String {
        use teams_application::TeamStore;
        let team = || {
            let store = teams_infra::FsTeamStore::open(&self.env.home)?;
            anyhow::Ok(store.load(&teams_domain::TeamName::new(self.team)?)?)
        };
        let Ok(team) = team() else {
            return String::new();
        };
        let line = |r: &teams_domain::Repository| {
            format!(
                "- {0}: repositories/{0} (branch {1})\n",
                r.name, r.base_branch
            )
        };
        team.repositories().iter().map(line).collect()
    }

    fn document_format(&self) -> String {
        knowledge::format(self.root)
    }

    fn agent(&mut self, call: Call) -> StepResult {
        self.try_agent(&call).unwrap_or_else(|error| StepResult {
            output: format!("{error:#}"),
            ..StepResult::default()
        })
    }

    fn action(
        &mut self,
        stage: &Stage,
        action: &str,
        inputs: &BTreeMap<String, String>,
        parent: &str,
    ) -> Option<StepResult> {
        let (found, _) = crate::builtins::catalog(self.root, &self.env.home, self.team);
        let action = found.into_iter().find(|a| a.name == action)?;
        println!("\n▶ {} runs action {}", stage.name, action.name);
        let result = crate::trace::run_action(
            self.root,
            &action,
            inputs,
            &llm::Cancel::default(),
            Some(parent),
        );
        Some(match result {
            Ok(run) => {
                println!("{}", run.output);
                StepResult {
                    ok: run.ok,
                    output: run.output,
                    run: Some(run.run),
                    set: run.set,
                    ..StepResult::default()
                }
            }
            Err(error) => StepResult {
                output: format!("{error:#}"),
                ..StepResult::default()
            },
        })
    }
}

pub(crate) fn resolve_folders(
    root: &Path,
    team: &teams_domain::Team,
    pipeline: &Pipeline,
    given: &mut BTreeMap<String, String>,
) {
    for input in pipeline.inputs.iter().filter(|i| pipeline.is_folder(i)) {
        let Some(value) = given.get_mut(&input.name) else {
            continue;
        };
        if Path::new(value.as_str()).is_dir() {
            continue;
        }
        let mut matches = team
            .worktrees()
            .iter()
            .filter(|w| w.task.as_str().eq_ignore_ascii_case(value.trim()));
        if let (Some(only), None) = (matches.next(), matches.next()) {
            *value = teams_application::worktree_dir(root, &only.path)
                .to_string_lossy()
                .into_owned();
        }
    }
}

pub(crate) fn delivered_pr(state: &State) -> Option<(&str, &str)> {
    Some((
        state.vars.get("pr_url")?.as_str(),
        state.vars.get("pr_repo")?.as_str(),
    ))
}

pub(crate) fn review_feedback(comments: &[teams_application::ReviewComment]) -> String {
    comments
        .iter()
        .map(|c| {
            let at = match (&c.path, c.line) {
                (Some(path), Some(line)) => format!(" ({path}:{line})"),
                (Some(path), None) => format!(" ({path})"),
                _ => String::new(),
            };
            format!(
                "[{}] {}{at}: {}",
                c.id,
                c.author,
                c.body.trim().replace('\n', "\n  ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn handled(
    store: &teams_infra::FsTeamStore,
    team: &teams_domain::TeamName,
    state: &State,
    repo: &str,
    number: &str,
) -> Vec<String> {
    let mut handled = ids(state, HANDLED);
    handled.extend(reviewed(store, team, repo, number));
    handled
}

pub(crate) fn reopen(
    state: &mut State,
    pipeline: &Pipeline,
    comments: &[teams_application::ReviewComment],
    failed: &[teams_application::Check],
    unattended: bool,
) -> Result<String> {
    let mut items = review_feedback(comments);
    for (number, check) in failed.iter().enumerate() {
        items.push_str(&format!(
            "\n[check-{}] The check {:?} of the pull request failed. The end of its output:\n{}\n",
            number + 1,
            check.name,
            check.output.trim()
        ));
    }
    let target = pipelines::reopen(state, pipeline, &items, unattended)?;
    let pending: Vec<&str> = comments.iter().map(|c| c.id.as_str()).collect();
    state.vars.insert(PENDING.into(), pending.join(" "));
    Ok(target)
}

pub(crate) fn reopen_with_review(
    env: &Env,
    team: &teams_domain::TeamName,
    pipeline: &Pipeline,
    state: &mut State,
) -> Result<Option<(usize, String)>> {
    let (url, repo) = delivered_pr(state)
        .with_context(|| format!("pipeline run {} has not delivered a pull request", state.id))?;
    let number = teams_application::pull_request_number(url)
        .with_context(|| format!("cannot read the pull request number from {url}"))?;
    let store = teams_infra::FsTeamStore::open(&env.home)?;
    let handled = handled(&store, team, state, repo, number);
    let mut comments =
        teams_application::fetch_review(&store, &env.secrets, &env.hosts, team, repo, number)?;
    comments.retain(|c| !handled.contains(&c.id));
    if comments.is_empty() {
        return Ok(None);
    }
    let target = reopen(state, pipeline, &comments, &[], false)?;
    Ok(Some((comments.len(), target)))
}

const PENDING: &str = "review_pending";
const HANDLED: &str = "review_handled";

fn reviewed_file(
    store: &teams_infra::FsTeamStore,
    team: &teams_domain::TeamName,
    repo: &str,
    number: &str,
) -> Option<std::path::PathBuf> {
    use teams_application::TeamStore;
    let root = store.root(team).ok()??;
    Some(
        root.join(pipelines::PIPELINES_DIR)
            .join("reviewed")
            .join(format!("{repo}-{number}.txt")),
    )
}

fn reviewed(
    store: &teams_infra::FsTeamStore,
    team: &teams_domain::TeamName,
    repo: &str,
    number: &str,
) -> Vec<String> {
    reviewed_file(store, team, repo, number)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| text.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

fn ids(state: &State, key: &str) -> Vec<String> {
    state
        .vars
        .get(key)
        .map(|v| v.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

pub(crate) fn answer_review(
    env: &Env,
    team: &teams_domain::TeamName,
    pipeline: &Pipeline,
    state: &mut State,
) -> Result<usize> {
    if state.status != Status::Done || !state.vars.contains_key(PENDING) {
        return Ok(0);
    }
    let pending = ids(state, PENDING);
    state.vars.remove(PENDING);
    let mut handled = ids(state, HANDLED);
    handled.extend(pending.iter().cloned());
    state.vars.insert(HANDLED.into(), handled.join(" "));
    let Some((url, repo)) = delivered_pr(state) else {
        return Ok(0);
    };
    let number = teams_application::pull_request_number(url)
        .with_context(|| format!("cannot read the pull request number from {url}"))?
        .to_string();
    let repo = repo.to_string();
    let store = teams_infra::FsTeamStore::open(&env.home)?;
    if let Some(path) = reviewed_file(&store, team, &repo, &number) {
        let mut all = reviewed(&store, team, &repo, &number);
        all.extend(pending.iter().cloned());
        all.sort();
        all.dedup();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, all.join("\n") + "\n")?;
    }
    if !pipeline.reply_on_review {
        return Ok(0);
    }
    let pull = teams_application::watch(&store, &env.secrets, &env.hosts, team, &repo, &number)?;
    let replies = pipelines::replies(state);
    let mut sent = 0;
    for comment in pull.comments()? {
        if !pending.contains(&comment.id) {
            continue;
        }
        let reply = replies.iter().find(|reply| reply.id == comment.id);
        let text = match reply {
            // The person decided about this one, so the answer is theirs.
            Some(reply) if reply.kind == pipelines::Answer::Question => continue,
            Some(reply) if !reply.text.is_empty() => reply.text.as_str(),
            _ => "Addressed in the latest push.",
        };
        pull.reply(&comment, text)?;
        sent += 1;
    }
    Ok(sent)
}

fn delivers(pipeline: &Pipeline, state: &State) -> bool {
    pipeline
        .stages
        .iter()
        .skip(state.next)
        .any(|s| matches!(&s.step, Step::Action { action, .. } if action == "deliver"))
}

fn check_delivery(
    env: &Env,
    team: &teams_domain::TeamName,
    pipeline: &Pipeline,
    state: &State,
) -> Result<()> {
    if !delivers(pipeline, state) {
        return Ok(());
    }
    let store = teams_infra::FsTeamStore::open(&env.home)?;
    teams_application::check_connection(&store, &env.secrets, &env.hosts, team)
        .context("git sign-in")
}

// The documents only describe the run, so a problem with them does not stop it.
fn document(exec: &Exec, team: &teams_domain::TeamName, pipeline: &Pipeline, state: &State) {
    use teams_application::TeamStore;
    let recorded = teams_infra::FsTeamStore::open(&exec.env.home)
        .and_then(|store| store.load(team))
        .and_then(|team| crate::library::record(exec.root, &team, Some(pipeline), state));
    if let Err(error) = recorded {
        println!("could not write the documents of the run: {error:#}");
    }
}

pub(crate) fn drive(
    runs: &pipelines::RunStore,
    pipeline: &Pipeline,
    state: &mut State,
    exec: &mut Exec,
    _claim: pipelines::Claim,
) -> Result<()> {
    let team = teams_domain::TeamName::new(exec.team)?;
    if state.status == Status::Running
        && let Err(error) = check_delivery(exec.env, &team, pipeline, state)
    {
        state.status = Status::Failed;
        state.reason = Some(format!("{error:#}"));
        document(exec, &team, pipeline, state);
        return runs.save(state);
    }
    if state.status == Status::Running
        && let Err(error) = hire(exec.root, state)
    {
        state.status = Status::Failed;
        state.reason = Some(format!("{error:#}"));
        return runs.save(state);
    }
    document(exec, &team, pipeline, state);
    pipelines::advance(runs, pipeline, state, exec)?;
    match answer_review(exec.env, &team, pipeline, state) {
        Ok(0) => {}
        Ok(n) => println!("replied to {n} review comment(s) on the pull request"),
        Err(error) => println!("could not reply on the pull request: {error:#}"),
    }
    if state.status == Status::Done
        && pipeline.watch
        && let Err(error) = crate::watch::delivered(exec.root, state)
    {
        println!("could not watch the pull request: {error:#}");
    }
    document(exec, &team, pipeline, state);
    runs.save(state)
}

fn retry_hint(pipeline: &Pipeline, state: &State) -> String {
    let failed = state
        .history
        .last()
        .filter(|r| !r.ok)
        .and_then(|r| pipeline.stages.iter().find(|s| s.name == r.stage));
    match failed.and_then(|stage| stage.back.as_deref().map(|back| (stage, back))) {
        Some((stage, back)) if stage.gate.is_none() => format!(
            "\n  it runs {} again and, if it still fails, gives {back} new attempts to fix it",
            stage.name
        ),
        _ => "\n  argus git login renews an expired git sign-in".into(),
    }
}

pub(crate) fn report(pipeline: &Pipeline, state: &State) -> Result<()> {
    println!(
        "\npipeline run {} ({}): {:?}",
        state.id, state.pipeline, state.status
    );
    match state.status {
        Status::Waiting => {
            let gate = state.gate(pipeline).unwrap_or_default();
            println!("waiting: {gate}");
            println!(
                "  argus pipeline approve {id}   |   argus pipeline reject {id} [feedback...]",
                id = state.id
            );
            Ok(())
        }
        Status::Done => Ok(()),
        Status::Running => Ok(()),
        Status::Failed | Status::Rejected => {
            if state.status == Status::Failed {
                println!(
                    "  fix the cause, then: argus pipeline retry {}{}",
                    state.id,
                    retry_hint(pipeline, state)
                );
            }
            bail!(
                "{}",
                state.reason.clone().unwrap_or_else(|| "stopped".into())
            )
        }
    }
}

pub(crate) fn init(root: &Path, template: &str) -> Result<Vec<String>> {
    let (_, text) = pipelines::TEMPLATES
        .iter()
        .find(|(name, _)| *name == template)
        .with_context(|| {
            let names: Vec<&str> = pipelines::TEMPLATES.iter().map(|(n, _)| *n).collect();
            format!("no template {template:?}; templates: {}", names.join(", "))
        })?;
    let mut written = Vec::new();
    let mut names = vec![(template, *text)];
    // Each repository of a split runs this one.
    names.extend(
        pipelines::TEMPLATES
            .iter()
            .filter(|(name, _)| template == "split" && *name == "generic"),
    );
    for (name, body) in names {
        let path = pipelines::pipelines_dir(root).join(format!("{name}.toml"));
        if path.exists() {
            continue;
        }
        std::fs::create_dir_all(pipelines::pipelines_dir(root))?;
        std::fs::write(&path, body)?;
        written.push(path.display().to_string());
    }
    Ok(written)
}
