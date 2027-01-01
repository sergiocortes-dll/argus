use std::collections::BTreeMap;
use std::path::Path;

use teams_application::Credentials;

use crate::teams::Env;
use agent::{Outcome, Rule};
use anyhow::{Context, Result, bail};
use pipelines::{Executor, Pipeline, Stage, State, Status, Step, StepResult};

use crate::config::Settings;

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

    fn try_agent(
        &self,
        stage: &Stage,
        prompt: &str,
        cwd: Option<&Path>,
        parent: &str,
    ) -> Result<StepResult> {
        let Step::Agent {
            role,
            profile,
            read_only,
            ..
        } = &stage.step
        else {
            bail!("{} is not an agent stage", stage.name);
        };
        let profile = match profile {
            Some(name) => Some(
                self.settings
                    .agent
                    .profiles
                    .get(name)
                    .with_context(|| format!("no agent profile {name:?} in config.toml"))?,
            ),
            None => None,
        };
        let role = role.as_deref().map(|name| self.role(name)).transpose()?;
        let cwd = cwd.unwrap_or(self.root);
        if !cwd.is_dir() {
            bail!("{} is not a folder", cwd.display());
        }
        let name = profile.unwrap_or(&self.settings.agent.profile).name.clone();
        println!("\n▶ {} on {name}", stage.name);
        let ran = crate::headless::instruct(
            self.settings,
            crate::headless::Instruction {
                prompt,
                team: self.team,
                root: self.root,
                cwd,
                home: &self.env.home,
                key: self.key(&name),
                parent: Some(parent),
                profile,
                read_only: *read_only,
                role,
                interactive: self.interactive,
            },
            &mut crate::headless::print_event,
        )?;
        println!();
        let (ok, output) = match ran.result {
            Ok(Outcome::Done(text)) => (true, text),
            Ok(Outcome::Stopped(reason)) => (false, format!("stopped: {reason}")),
            Err(error) => (false, error.to_string()),
        };
        Ok(StepResult {
            ok,
            output,
            run: ran.run,
            set: BTreeMap::new(),
        })
    }
}

impl Executor for Exec<'_> {
    fn recent_commits(&self, cwd: &Path) -> Vec<String> {
        teams_infra::GitCli
            .recent_titles(cwd, 10)
            .unwrap_or_default()
    }

    fn document_format(&self) -> String {
        knowledge::format(self.root)
    }

    fn agent(
        &mut self,
        stage: &Stage,
        prompt: &str,
        cwd: Option<&Path>,
        parent: &str,
    ) -> StepResult {
        self.try_agent(stage, prompt, cwd, parent)
            .unwrap_or_else(|error| StepResult {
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
                "- {}{at}: {}",
                c.author,
                c.body.trim().replace('\n', "\n  ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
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
    let mut handled = ids(state, HANDLED);
    handled.extend(reviewed(&store, team, repo, number));
    let mut comments =
        teams_application::fetch_review(&store, &env.secrets, &env.hosts, team, repo, number)?;
    comments.retain(|c| !handled.contains(&c.id));
    if comments.is_empty() {
        return Ok(None);
    }
    let feedback = format!("Review comments on {url}:\n{}", review_feedback(&comments));
    let target = pipelines::reopen(state, pipeline, &feedback)?;
    let pending: Vec<&str> = comments.iter().map(|c| c.id.as_str()).collect();
    state.vars.insert(PENDING.into(), pending.join(" "));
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
    let mut comments =
        teams_application::fetch_review(&store, &env.secrets, &env.hosts, team, &repo, &number)?;
    comments.retain(|c| pending.contains(&c.id));
    let body = format!(
        "Addressed in the latest push (Argus pipeline run {}).",
        state.id
    );
    teams_application::reply_review(
        &store,
        &env.secrets,
        &env.hosts,
        team,
        &repo,
        &number,
        &comments,
        &body,
    )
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
    document(exec, &team, pipeline, state);
    pipelines::advance(runs, pipeline, state, exec)?;
    match answer_review(exec.env, &team, pipeline, state) {
        Ok(0) => {}
        Ok(n) => println!("replied to {n} review comment(s) on the pull request"),
        Err(error) => println!("could not reply on the pull request: {error:#}"),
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
            let gate = state
                .waiting_on(pipeline)
                .and_then(|stage| stage.gate.clone())
                .unwrap_or_default();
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
    let mut files = vec![(
        pipelines::pipelines_dir(root).join(format!("{template}.toml")),
        *text,
    )];
    for (role, body) in pipelines::ROLES {
        if text.contains(&format!("role = \"{role}\"")) {
            files.push((root.join("roles").join(format!("{role}.md")), body));
        }
    }
    for (path, body) in files {
        if path.exists() {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, body)?;
        written.push(path.display().to_string());
    }
    Ok(written)
}
