use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use teams_application::{
    AddRepository, ConnectGit, CreateTeam, CreateWorktree, Credentials, OpenTask, TeamStore,
    add_remote_repository, add_repository, close_task, connect_git, create_team, create_worktree,
    disconnect_git, find_remote, list_teams, open_task, remote_repositories, remove_worktree,
    switch_team, worktree_dir,
};
use teams_domain::{GitProvider, TaskStatus, TeamName};
use teams_infra::{FsTeamStore, GitCli};

use crate::teams::Env;

pub(crate) const COMMANDS: [&str; 14] = [
    "team", "repo", "task", "worktree", "git", "agent", "runs", "action", "pipeline", "mcp",
    "check", "docs", "tasker", "pr",
];
const TOKEN_VAR: &str = "ARGUS_GIT_TOKEN";
const AGENT_KEY_VAR: &str = "ARGUS_AGENT_KEY";
const VALUED: [&str; 19] = [
    "--pr-title",
    "--pr-body",
    "--hide",
    "--instruction-file",
    "--user",
    "--workspace",
    "--parent",
    "--evidence",
    "--body",
    "--issue",
    "--cwd",
    "--root",
    "--template",
    "--name",
    "--branch",
    "--type",
    "--sprint",
    "--team",
    "--title",
];
pub(crate) const USAGE: &str = "usage:
  argus                 open the terminal
  argus --help | --version
  argus team list | use <name> | new <name> [--root <dir>] [--template <path template>]
  argus repo list | remote | add <url or remote name> [--name <name>] [--branch <base branch>]
  argus task list | new <id> <title...> --type <type> [--sprint <sprint>] | close <id>
  argus worktree list | new <task> <repo> [--branch <branch>] [--reuse] | rm <task> <repo> [--force]
  argus git login [--workspace <owner>] | status | disconnect | connect <github|bitbucket> <workspace> [--user <email>] [--branch <base>]
  argus git issue <repo> <number> | review <repo> <pr> | deliver <worktree> --title <title> [--body <text>]
  argus agent key <profile> | forget <profile> | run <instruction...> [--cwd <dir>]
  argus pr list | add <run> | stop <run> | watch [--once]
  argus agent list | show <employee> | adopt <employee>
  argus runs list | show <id>
  argus action list | run <name> [input=value...]
  argus check init <repo> | run <worktree or task>
  argus docs find <words, file, task or PR number...> | read <document> | build
  argus pipeline list | init <generic|tekus|split> | start <name> [input=value...] [--issue <repo>#<n>] -- [instruction...]
  argus pipeline status [<run>] | approve <run> | reject <run> [feedback...] | retry <run> | review <run>
  git login signs in to GitHub in the browser and connects the team (workspace: your user);
  git connect reads the token from ARGUS_GIT_TOKEN or the first line of stdin;
  agent key reads the API key from ARGUS_AGENT_KEY or the first line of stdin;
  Bitbucket API tokens need --user <Atlassian account email>.
  repo, task, worktree and git take --team <name>; the active team is the default.";

fn one_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() > 80 {
        format!("{}…", line.chars().take(79).collect::<String>())
    } else {
        line.to_string()
    }
}

// From the home of the teams, so a UI script never picks the agents of the person.
pub(crate) fn load_settings(env: &Env) -> Result<crate::config::Settings> {
    crate::config::load(&env.home.join("config.toml")).map_err(anyhow::Error::msg)
}

fn pipeline_args(words: &[&str]) -> Result<(BTreeMap<String, String>, String)> {
    match words.iter().position(|w| *w == "--") {
        Some(split) => Ok((
            actions::parse_inputs(&words[..split])?,
            words[split + 1..].join(" "),
        )),
        None => {
            let input = |w: &&str| {
                w.split_once('=').is_some_and(|(k, _)| {
                    !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
            };
            let split = words.iter().position(|w| !input(w)).unwrap_or(words.len());
            Ok((
                actions::parse_inputs(&words[..split])?,
                words[split..].join(" "),
            ))
        }
    }
}

fn commit_message(title: &str, body: &str) -> (String, String) {
    let (first, rest) = title.trim().split_once('\n').unwrap_or((title, ""));
    let (first, body) = (first.trim(), body.trim());
    let details = if body.is_empty() { rest.trim() } else { body };
    if first.chars().count() <= 72 {
        return (first.to_string(), details.to_string());
    }
    let short: String = first.chars().take(71).collect();
    (
        format!("{short}…"),
        format!("{first}\n\n{details}").trim().to_string(),
    )
}

fn emit_output(key: &str, value: &str) -> Result<()> {
    let Some(path) = std::env::var_os(actions::OUTPUT_VAR) else {
        return Ok(());
    };
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{key}={}", value.replace('\\', "/"))?;
    Ok(())
}

fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

fn is_url(text: &str) -> bool {
    text.contains(['/', '\\', ':', '@']) || std::path::Path::new(text).is_dir()
}

fn read_token(var: &str) -> Result<String> {
    if let Ok(token) = std::env::var(var)
        && !token.trim().is_empty()
    {
        return Ok(token);
    }
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    if line.trim().is_empty() {
        bail!("no secret: set {var} or pipe it on stdin");
    }
    Ok(line)
}

struct Parsed<'a> {
    words: Vec<&'a str>,
    flags: BTreeMap<&'a str, &'a str>,
    force: bool,
    reuse: bool,
    read_only: bool,
    once: bool,
}

fn parse(args: &[String]) -> Result<Parsed<'_>> {
    let mut parsed = Parsed {
        words: Vec::new(),
        flags: BTreeMap::new(),
        force: false,
        reuse: false,
        read_only: false,
        once: false,
    };
    let mut it = args.iter().map(String::as_str);
    while let Some(arg) = it.next() {
        if arg == "--" {
            parsed.words.push(arg);
            parsed.words.extend(it.by_ref());
            break;
        }
        if arg == "--force" {
            parsed.force = true;
        } else if arg == "--reuse" {
            parsed.reuse = true;
        } else if arg == "--once" {
            parsed.once = true;
        } else if arg == "--read-only" {
            parsed.read_only = true;
        } else if VALUED.contains(&arg) {
            let value = it.next().with_context(|| format!("{arg} needs a value"))?;
            parsed.flags.insert(arg, value);
        } else if arg.starts_with("--") {
            bail!("unknown option {arg}\n{USAGE}");
        } else {
            parsed.words.push(arg);
        }
    }
    Ok(parsed)
}

fn team_name(store: &FsTeamStore, flag: Option<&&str>) -> Result<TeamName> {
    match flag {
        Some(name) => Ok(TeamName::new(name)?),
        None => store
            .active()?
            .context("no active team; run argus team use <name> or pass --team"),
    }
}

pub(crate) fn run(env: &Env, args: &[String]) -> Result<()> {
    let p = parse(args)?;
    let mut store = FsTeamStore::open(&env.home)?;
    let git = GitCli;
    let team = || team_name(&store, p.flags.get("--team"));
    match p.words[..] {
        ["team", "list"] => {
            let teams = list_teams(&store)?;
            if teams.is_empty() {
                println!("No teams yet. Create one with: argus team new <name>");
            }
            for team in teams {
                let mark = if team.active { '*' } else { ' ' };
                println!("{mark} {}  {}", team.name, team.root.display());
            }
        }
        ["team", "use", name] => {
            let team = switch_team(&mut store, name)?;
            println!("Active team: {} ({})", team.name, team.root.display());
        }
        ["team", "new", name] => {
            let root = p.flags.get("--root").map(PathBuf::from);
            let created = create_team(
                &mut store,
                CreateTeam {
                    name,
                    root: root.as_deref(),
                    template: p.flags.get("--template").copied(),
                },
            )?;
            println!(
                "Created team {} at {}{}",
                created.team.name,
                created.team.root.display(),
                if created.team.active { " (active)" } else { "" }
            );
        }
        ["repo", "list"] => {
            let team = store.load(&team()?)?;
            for repo in team.repositories() {
                println!("{}  {}  {}", repo.name, repo.base_branch, repo.url);
            }
        }
        ["repo", "remote"] => {
            let name = team()?;
            for remote in remote_repositories(&store, &env.secrets, &env.hosts, &name)? {
                let mark = if remote.added { '*' } else { ' ' };
                println!(
                    "{mark} {}  {}  {}",
                    remote.repo.name,
                    remote.repo.default_branch.as_deref().unwrap_or("-"),
                    remote.repo.clone_url
                );
            }
        }
        ["repo", "add", remote] if !is_url(remote) => {
            let name = team()?;
            let remotes = remote_repositories(&store, &env.secrets, &env.hosts, &name)?;
            let repo = find_remote(remotes, remote)?;
            println!("Cloning {}…", repo.clone_url);
            let added = add_remote_repository(
                &mut store,
                &git,
                &repo,
                &name,
                p.flags.get("--branch").copied(),
            )?;
            println!(
                "{} {} on {} at {}",
                if added.adopted { "Adopted" } else { "Added" },
                added.repository.name,
                added.repository.base_branch,
                added.path.display()
            );
        }
        ["git", "status"] => {
            let name = team()?;
            let team = store.load(&name)?;
            match team.git() {
                Some(git) => {
                    let key = git
                        .credential
                        .as_deref()
                        .and_then(|c| c.strip_prefix("keyring:"));
                    let stored = match key {
                        Some(key) => match env.secrets.get(key)? {
                            Some(c) => {
                                let user = c.user.map(|u| format!(" for {u}")).unwrap_or_default();
                                match teams_application::check_connection(
                                    &store,
                                    &env.secrets,
                                    &env.hosts,
                                    &name,
                                ) {
                                    Ok(()) => {
                                        let renews = env
                                            .secrets
                                            .get(key)?
                                            .is_some_and(|c| c.renewal.is_some());
                                        let note = if renews { ", renews by itself" } else { "" };
                                        format!("token works{user}{note}")
                                    }
                                    Err(error) => {
                                        format!("token stored{user}, but not usable: {error:#}")
                                    }
                                }
                            }
                            None => "token missing; connect again".into(),
                        },
                        None => "no token reference".into(),
                    };
                    println!(
                        "{} {}  base {}  {stored}",
                        git.provider, git.workspace, git.base_branch
                    );
                }
                None => println!("Team {name} has no git provider"),
            }
        }
        ["git", "login"] => {
            let name = team()?;
            let login = crate::github::login_app()?;
            let code = login.start()?;
            println!(
                "Open {} and enter the code {}",
                code.verification_uri, code.user_code
            );
            crate::links::open(&code.verification_uri);
            let connected = crate::github::finish(
                env,
                &name,
                &login,
                &code,
                p.flags.get("--workspace").copied(),
                &|| false,
            )?;
            println!("{connected}");
        }
        ["git", "connect", provider, workspace] => {
            let name = team()?;
            let provider = GitProvider::parse(provider)
                .with_context(|| format!("unknown provider {provider}; use github or bitbucket"))?;
            let token = read_token(TOKEN_VAR)?;
            connect_git(
                &mut store,
                &env.secrets,
                &env.hosts,
                ConnectGit {
                    team: &name,
                    provider,
                    workspace,
                    user: p.flags.get("--user").copied(),
                    token: &token,
                    renewal: None,
                    base_branch: p.flags.get("--branch").copied(),
                },
            )?;
            println!(
                "Connected {name} to {provider} {workspace}; the token is in the OS credential store"
            );
        }
        ["agent", "run", ..] if p.words.len() > 2 => {
            let prompt = p.words[2..].join(" ");
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let cwd = match p.flags.get("--cwd") {
                Some(dir) => PathBuf::from(dir),
                None => std::env::current_dir()?,
            };
            let cwd = plain(
                cwd.canonicalize()
                    .with_context(|| format!("{} is not a folder", cwd.display()))?,
            );
            let settings = load_settings(env)?;
            let key = env
                .secrets
                .get(&crate::agent_ui::agent_key_name(
                    &settings.agent.profile.name,
                ))?
                .map(|credential| credential.token);
            let ran = crate::headless::instruct(
                &settings,
                crate::headless::Instruction {
                    prompt: &prompt,
                    team: &name.to_string(),
                    root: &root,
                    cwd: &cwd,
                    home: &env.home,
                    key,
                    parent: None,
                    profile: None,
                    read_only: false,
                    rules: Vec::new(),
                    resume: None,
                    fork: false,
                    hidden: Vec::new(),
                    interactive: std::io::IsTerminal::is_terminal(&std::io::stdin()),
                },
                &mut crate::headless::print_event,
            )?;
            println!();
            if let Some(run) = &ran.run {
                println!("run {run}");
            }
            match ran.result {
                Ok(agent::Outcome::Done(_)) => {}
                Ok(agent::Outcome::Stopped(reason)) => bail!("stopped: {reason}"),
                Err(error) => bail!("{error}"),
            }
        }
        ["mcp", "serve"] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let rules = teams_infra::load_agent_rules(&root)?;
            let (found, _) = crate::builtins::catalog(&root, &env.home, &name.to_string());
            let read_only_actions = actions::read_only_names(&found);
            let mut policy = agent::Policy {
                read_only: rules.read_only || p.read_only,
                deny: rules.deny,
                allow_commands: rules.allow_commands,
                allow_actions: rules.allow_actions,
                read_only_actions,
                workdir: std::env::current_dir()
                    .ok()
                    .map(|dir| dir.to_string_lossy().into_owned()),
            };
            let hidden = p.flags.get("--hide").map_or("", |hidden| *hidden);
            let hidden = hidden.split('|').filter(|name| !name.is_empty());
            let hidden: Vec<String> = hidden.map(str::to_string).collect();
            crate::headless::hide(&mut policy, &hidden);
            let server = crate::mcp::Server {
                root: &root,
                actions: found,
                policy,
                parent: p.flags.get("--parent").copied(),
            };
            server.serve(std::io::stdin().lock(), std::io::stdout().lock())?;
        }
        ["pipeline", "list"] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let (found, errors) = pipelines::discover(&root);
            if found.is_empty() && errors.is_empty() {
                println!(
                    "No pipelines yet. Start from a template: argus pipeline init generic | tekus | split"
                );
            }
            for pipeline in found {
                let stages: Vec<String> = pipeline
                    .stages
                    .iter()
                    .map(|s| {
                        if s.gate.is_some() {
                            format!("{}[gate]", s.name)
                        } else {
                            s.name.clone()
                        }
                    })
                    .collect();
                println!(
                    "{}  {}  {}",
                    pipeline.name,
                    stages.join(" > "),
                    pipeline.description
                );
            }
            for error in errors {
                eprintln!("invalid: {error}");
            }
        }
        ["pipeline", "init", template] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let written = crate::pipeline::init(&root, template)?;
            if written.is_empty() {
                println!("{template} is already in the team");
            }
            for path in written {
                println!("wrote {path}");
            }
        }
        ["pipeline", "start", pipeline, ..] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let definition = pipelines::find(&root, pipeline)?;
            let (given, mut instruction) = pipeline_args(&p.words[3..])?;
            if let Some(file) = p.flags.get("--instruction-file") {
                instruction = std::fs::read_to_string(file).with_context(|| file.to_string())?;
            }
            let mut extra = BTreeMap::new();
            if let Some(reference) = p.flags.get("--issue") {
                let (repo, id) = reference
                    .split_once('#')
                    .context("--issue takes <repo>#<number>")?;
                let issue = teams_application::fetch_issue(
                    &store,
                    &env.secrets,
                    &env.hosts,
                    &name,
                    repo,
                    id,
                )?;
                let text = format!("{}\n\n{}", issue.title, issue.body.trim());
                instruction = if instruction.trim().is_empty() {
                    text
                } else {
                    format!("{instruction}\n\nIssue #{}: {text}", issue.id)
                };
                extra.insert("issue".to_string(), issue.id);
                extra.insert("issue_title".to_string(), issue.title);
                extra.insert("issue_url".to_string(), issue.url);
            }
            if instruction.trim().is_empty() {
                bail!(
                    "give an instruction after the inputs (k=v ... -- <instruction>) or --issue <repo>#<n>"
                );
            }
            let mut given = given;
            crate::pipeline::resolve_folders(&root, &store.load(&name)?, &definition, &mut given);
            let runs = pipelines::RunStore::new(&root);
            let (mut state, claim) =
                pipelines::start(&runs, &definition, &root, &instruction, &given)?;
            state.vars.extend(extra);
            runs.save(&state)?;
            println!("pipeline run {}", state.id);
            let settings = load_settings(env)?;
            let team_name = name.to_string();
            let mut exec = crate::pipeline::Exec {
                settings: &settings,
                env,
                team: &team_name,
                root: &root,
                interactive: std::io::IsTerminal::is_terminal(&std::io::stdin()),
            };
            crate::pipeline::drive(&runs, &definition, &mut state, &mut exec, claim)?;
            crate::pipeline::report(&definition, &state)?;
        }
        ["pipeline", verb @ ("approve" | "reject" | "retry"), id, ..] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let runs = pipelines::RunStore::new(&root);
            let (mut state, claim) = runs.take(id)?;
            let definition = pipelines::find(&root, &state.pipeline)?;
            match verb {
                "approve" => pipelines::approve(&mut state)?,
                "retry" => {
                    let stage = pipelines::retry(&mut state, &definition)?;
                    println!("retrying from {stage}");
                }
                _ => {
                    let feedback = p.words[3..].join(" ");
                    pipelines::reject(&mut state, &definition, Some(&feedback))?;
                }
            }
            runs.save(&state)?;
            let settings = load_settings(env)?;
            let team_name = name.to_string();
            let mut exec = crate::pipeline::Exec {
                settings: &settings,
                env,
                team: &team_name,
                root: &root,
                interactive: std::io::IsTerminal::is_terminal(&std::io::stdin()),
            };
            crate::pipeline::drive(&runs, &definition, &mut state, &mut exec, claim)?;
            crate::pipeline::report(&definition, &state)?;
        }
        ["pipeline", "split", run, task, then] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let state = pipelines::RunStore::new(&root).load(run)?;
            let spec = state.vars.get("spec.output").map_or("", String::as_str);
            let loaded = store.load(&name)?;
            let known: Vec<String> = loaded
                .repositories()
                .iter()
                .map(|r| r.name.to_string())
                .collect();
            let parts = crate::split::parts(spec, &known)?;
            pipelines::find(&root, then)?;
            let mut folders = BTreeMap::new();
            for repo in parts.keys() {
                let existing = loaded
                    .worktrees()
                    .iter()
                    .find(|w| w.task.to_string() == *task && w.repo.to_string() == *repo);
                let folder = match existing {
                    Some(w) => worktree_dir(&root, &w.path),
                    None => {
                        let cmd = CreateWorktree {
                            team: &name,
                            task,
                            repo,
                            branch: None,
                        };
                        create_worktree(&mut store, &git, cmd)?.path
                    }
                };
                folders.insert(repo.clone(), folder);
            }
            let job = crate::split::Job {
                home: &env.home,
                root: &root,
                team: &name.to_string(),
                task,
                then,
            };
            crate::split::start(&job, &state, &parts, spec, &folders)?;
        }
        ["pr", "list"] => {
            let root = store.root(&team()?)?.context("team has no root")?;
            for watch in crate::watch::list(&root) {
                let phase = format!("{:?}", watch.phase).to_lowercase();
                println!("{}  {phase:<8}  {}  {}", watch.run, watch.url, watch.note);
            }
        }
        ["pr", "add", run] => {
            let root = store.root(&team()?)?.context("team has no root")?;
            let state = pipelines::RunStore::new(&root).load(run)?;
            let watch = crate::watch::add(&root, &state)?;
            println!(
                "watching {} while Argus is open, or with argus pr watch",
                watch.url
            );
        }
        ["pr", "stop", run] => {
            let root = store.root(&team()?)?.context("team has no root")?;
            crate::watch::stop(&root, run)?;
            println!("stopped watching the pull request of {run}");
        }
        ["pr", "watch"] => {
            let name = team()?;
            let settings = load_settings(env)?;
            loop {
                for watch in crate::watch::tick(env, &settings, &name)? {
                    println!("{}: {}", watch.url, watch.note);
                }
                if p.once {
                    break;
                }
                std::thread::sleep(crate::watch::EVERY);
            }
        }
        ["tasker", "ask", run, ..] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let settings = load_settings(env)?;
            let exec = crate::pipeline::Exec {
                settings: &settings,
                env,
                team: &name.to_string(),
                root: &root,
                interactive: false,
            };
            println!("{}", exec.ask_tasker(run, &p.words[3..].join(" "))?);
        }
        ["agent", "list"] => {
            let root = store.root(&team()?)?.context("team has no root")?;
            let (found, errors) = staff::load(&root);
            for employee in found {
                let from = employee.file.map_or("built in", |_| "of the team");
                let sheet = employee.sheet;
                println!(
                    "{:<16}  {:<18}  {from}  {}",
                    sheet.job, employee.name, sheet.description
                );
            }
            for error in errors {
                eprintln!("invalid: {error}");
            }
        }
        ["agent", "show", name] => {
            let root = store.root(&team()?)?.context("team has no root")?;
            let (found, _) = staff::load(&root);
            let employee = found.into_iter().find(|e| e.name == name);
            let employee = employee.with_context(|| format!("no employee {name:?}"))?;
            let sheet = employee.sheet;
            let profile = sheet.profile.as_deref().unwrap_or("the default");
            println!("{} · {} · profile {profile}", employee.name, sheet.job);
            println!("{}\n\n{}", sheet.description, sheet.instructions.trim());
        }
        ["agent", "adopt", name] => {
            let root = store.root(&team()?)?.context("team has no root")?;
            println!("wrote {}", staff::adopt(&root, name)?.display());
        }
        ["pipeline", "review", id] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let runs = pipelines::RunStore::new(&root);
            let (mut state, claim) = runs.take(id)?;
            let definition = pipelines::find(&root, &state.pipeline)?;
            let Some((count, target)) =
                crate::pipeline::reopen_with_review(env, &name, &definition, &mut state)?
            else {
                println!("No open review comments on the pull request");
                return Ok(());
            };
            runs.save(&state)?;
            println!("sent {count} review comment(s) back to {target}");
            let settings = load_settings(env)?;
            let team_name = name.to_string();
            let mut exec = crate::pipeline::Exec {
                settings: &settings,
                env,
                team: &team_name,
                root: &root,
                interactive: std::io::IsTerminal::is_terminal(&std::io::stdin()),
            };
            crate::pipeline::drive(&runs, &definition, &mut state, &mut exec, claim)?;
            crate::pipeline::report(&definition, &state)?;
        }
        ["pipeline", "status"] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            for state in pipelines::RunStore::new(&root).list() {
                let at = state
                    .history
                    .last()
                    .map(|r| r.stage.as_str())
                    .unwrap_or("-");
                println!(
                    "{}  {:<8}  {:<10}  at {:<10}  {}",
                    state.id,
                    format!("{:?}", state.status).to_lowercase(),
                    state.pipeline,
                    at,
                    one_line(&state.instruction)
                );
            }
        }
        ["pipeline", "status", id] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let state = pipelines::RunStore::new(&root).load(id)?;
            for record in &state.history {
                let mark = if record.ok { '✓' } else { '✗' };
                let run = record.run.as_deref().unwrap_or("-");
                println!(
                    "{mark} {:<10} run {run:<18} {}",
                    record.stage, record.summary
                );
            }
            let definition = pipelines::find(&root, &state.pipeline)?;
            crate::pipeline::report(&definition, &state)?;
        }
        ["agent", "key", profile] => {
            let key = read_token(AGENT_KEY_VAR)?;
            env.secrets.set(
                &crate::agent_ui::agent_key_name(profile),
                &teams_application::Credential {
                    user: None,
                    token: key.trim().to_string(),
                    renewal: None,
                },
            )?;
            println!("Stored the API key for agent profile {profile} in the OS credential store");
        }
        ["agent", "forget", profile] => {
            env.secrets
                .delete(&crate::agent_ui::agent_key_name(profile))?;
            println!("Removed the API key for agent profile {profile}");
        }
        ["git", "issue", repo, id] => {
            let name = team()?;
            let issue =
                teams_application::fetch_issue(&store, &env.secrets, &env.hosts, &name, repo, id)?;
            println!(
                "#{} {}\n{}\n\n{}",
                issue.id, issue.title, issue.url, issue.body
            );
        }
        ["git", "review", repo, pr] => {
            let name = team()?;
            let number = teams_application::pull_request_number(pr).unwrap_or(pr);
            let comments = teams_application::fetch_review(
                &store,
                &env.secrets,
                &env.hosts,
                &name,
                repo,
                number,
            )?;
            if comments.is_empty() {
                println!("No open review comments on {repo}#{number}");
            }
            println!("{}", crate::pipeline::review_feedback(&comments));
        }
        ["git", "deliver", dir] => {
            let name = team()?;
            let dir = plain(
                PathBuf::from(dir)
                    .canonicalize()
                    .with_context(|| format!("{dir} is not a folder"))?,
            );
            let (title, body) = commit_message(
                p.flags.get("--title").copied().unwrap_or_default(),
                p.flags.get("--body").copied().unwrap_or_default(),
            );
            let whole = p.flags.get("--pr-title").map(|title| {
                commit_message(title, p.flags.get("--pr-body").copied().unwrap_or_default())
            });
            let delivered = teams_application::deliver(
                &store,
                &git,
                &env.secrets,
                &env.hosts,
                teams_application::Deliver {
                    team: &name,
                    dir: &dir,
                    title: &title,
                    body: &body,
                    whole: whole
                        .as_ref()
                        .map(|(title, body)| (title.as_str(), body.as_str())),
                },
            )?;
            emit_output("pr_url", &delivered.url)?;
            emit_output("pr_repo", delivered.repo.as_str())?;
            let committed = if delivered.committed {
                "committed, "
            } else {
                ""
            };
            let verb = if delivered.opened {
                "opened"
            } else {
                "updated"
            };
            println!(
                "{committed}pushed {} and {verb} {}",
                delivered.branch, delivered.url
            );
            match delivered.description {
                teams_application::Description::NotNeeded => {}
                teams_application::Description::Updated => {
                    println!("its description now covers the whole branch");
                }
                teams_application::Description::Edited => {
                    println!("somebody edited its description, so it stays as it is");
                }
                teams_application::Description::Failed(error) => {
                    println!("could not update its description: {error}");
                }
            }
            match delivered.comment {
                teams_application::Comment::NotNeeded => {}
                teams_application::Comment::Posted => {
                    println!("commented what changed on the pull request");
                }
                teams_application::Comment::Failed(error) => {
                    println!("could not comment on the pull request: {error}");
                }
            }
        }
        ["git", "disconnect"] => {
            let name = team()?;
            match disconnect_git(&mut store, &env.secrets, &name)? {
                Some(provider) => println!("Disconnected {name} from {provider}"),
                None => println!("Team {name} has no git provider"),
            }
        }
        ["repo", "add", url] => {
            let name = team()?;
            println!("Cloning {url}…");
            let added = add_repository(
                &mut store,
                &git,
                AddRepository {
                    team: &name,
                    url,
                    name: p.flags.get("--name").copied(),
                    base_branch: p.flags.get("--branch").copied(),
                },
            )?;
            println!(
                "{} {} on {} at {}",
                if added.adopted { "Adopted" } else { "Added" },
                added.repository.name,
                added.repository.base_branch,
                added.path.display()
            );
        }
        ["task", "list"] => {
            let team = store.load(&team()?)?;
            for task in team.tasks() {
                let status = match task.status {
                    TaskStatus::Open => "open",
                    TaskStatus::Closed => "closed",
                };
                let sprint = task
                    .sprint
                    .as_ref()
                    .map(|s| format!(" sprint {s}"))
                    .unwrap_or_default();
                println!(
                    "{}  {status}  {}{sprint}  {}",
                    task.id, task.kind, task.title
                );
            }
        }
        ["task", "new", id, ref title @ ..] => {
            let name = team()?;
            let kind = p
                .flags
                .get("--type")
                .context("task new needs --type, e.g. --type feature")?;
            open_task(
                &mut store,
                OpenTask {
                    team: &name,
                    id,
                    title: &title.join(" "),
                    kind,
                    sprint: p.flags.get("--sprint").copied(),
                },
            )?;
            println!("Opened task {id} in {name}");
        }
        ["task", "close", id] => {
            let name = team()?;
            close_task(&mut store, &name, id)?;
            println!("Closed task {id}");
        }
        ["action", "list"] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let (found, errors) = crate::builtins::catalog(&root, &env.home, &name.to_string());
            if found.is_empty() && errors.is_empty() {
                println!(
                    "No actions yet: add <name>.toml and its script to {}",
                    actions::actions_dir(&root).display()
                );
            }
            for action in found {
                let inputs: Vec<String> = action
                    .inputs
                    .iter()
                    .map(|i| {
                        if i.required {
                            i.name.clone()
                        } else {
                            format!("[{}]", i.name)
                        }
                    })
                    .collect();
                println!(
                    "{}  {}  {}",
                    action.name,
                    inputs.join(" "),
                    action.description
                );
            }
            for error in errors {
                eprintln!("invalid: {error}");
            }
        }
        ["action", "run", action, ..] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let action = crate::builtins::find(&root, &env.home, &name.to_string(), action)?;
            let given = actions::parse_inputs(&p.words[3..])?;
            let outcome =
                crate::trace::run_action(&root, &action, &given, &llm::Cancel::default(), None)?;
            println!("{}", outcome.output);
            println!("run {}", outcome.run);
            if !outcome.ok {
                bail!("action {} failed", action.name);
            }
        }
        ["docs", verb @ ("find" | "read" | "build"), ..] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let known = store.load(&name)?;
            let words = p.words[2..].join(" ");
            match verb {
                "build" => {
                    let count = crate::library::build(&root, &known)?;
                    println!(
                        "wrote the documents of {count} runs in {}",
                        root.join("docs").display()
                    );
                }
                _ if words.is_empty() => bail!("say what to {verb}"),
                "find" => println!("{}", crate::library::open(&root, &known).find(&words)),
                _ => println!("{}", crate::library::open(&root, &known).read(&words)?),
            }
        }
        ["check", "init", repo] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let path = crate::check::init(&root, &store.load(&name)?, repo)?;
            println!(
                "wrote {}; edit it, then: argus check run <task>",
                path.display()
            );
        }
        ["check", "run", place] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let evidence = p.flags.get("--evidence").copied();
            let done = crate::check::run(&root, &store.load(&name)?, place, evidence)?;
            let summary = done.report.summary();
            emit_output("checks", &summary)?;
            emit_output("checks_dir", &done.evidence.to_string_lossy())?;
            print!("{}", done.report.markdown());
            if let Some(hint) = done.hint {
                println!("{hint}");
            }
            let evidence = done.evidence.to_string_lossy().replace('\\', "/");
            println!("\nResult: {summary}\n\nEvidence: {evidence}");
            if done.report.failed() {
                bail!("some checks failed");
            }
        }
        ["runs", "list"] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            for run in runs::RunStore::new(&root).list() {
                println!(
                    "{}  {:<11}  {} tools ({} failed)  {}",
                    run.id,
                    format!("{:?}", run.outcome).to_lowercase(),
                    run.tools,
                    run.failed_tools,
                    one_line(&run.instruction)
                );
            }
        }
        ["runs", "show", id] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let store = runs::RunStore::new(&root);
            let summary = store.summary(id)?;
            println!(
                "run {}  {:?}  {}  {} in / {} out tokens",
                summary.id,
                summary.outcome,
                summary.engine,
                summary.input_tokens,
                summary.output_tokens
            );
            for entry in store.events(id)? {
                println!("{}", crate::trace::describe(&entry));
            }
        }
        ["worktree", "list"] => {
            let name = team()?;
            let root = store.root(&name)?.context("team has no root")?;
            let team = store.load(&name)?;
            for w in team.worktrees() {
                println!(
                    "{}  {}  {}  {}",
                    w.task,
                    w.repo,
                    w.branch,
                    worktree_dir(&root, &w.path).display()
                );
            }
        }
        ["worktree", "new", task, repo] => {
            let name = team()?;
            if p.reuse {
                let root = store.root(&name)?.context("team has no root")?;
                let loaded = store.load(&name)?;
                if let Some(w) = loaded
                    .worktrees()
                    .iter()
                    .find(|w| w.task.to_string() == *task && w.repo.to_string() == *repo)
                {
                    let path = worktree_dir(&root, &w.path);
                    emit_output("worktree", &path.to_string_lossy())?;
                    println!(
                        "Worktree {} on {} at {} (existing)",
                        w.repo,
                        w.branch,
                        path.display()
                    );
                    return Ok(());
                }
            }
            let created = create_worktree(
                &mut store,
                &git,
                CreateWorktree {
                    team: &name,
                    task,
                    repo,
                    branch: p.flags.get("--branch").copied(),
                },
            )?;
            for warning in &created.warnings {
                eprintln!("warning: {warning}");
            }
            emit_output("worktree", &created.path.to_string_lossy())?;
            println!(
                "Worktree {} on {} at {}",
                created.worktree.repo,
                created.worktree.branch,
                created.path.display()
            );
        }
        ["worktree", "rm", task, repo] => {
            let name = team()?;
            remove_worktree(&mut store, &git, &name, task, repo, p.force)?;
            println!("Removed the {repo} worktree of {task}");
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_dash_ends_the_options() {
        let args: Vec<String> = ["pipeline", "start", "g", "a=1", "--", "use", "--force", "x"]
            .map(String::from)
            .to_vec();
        let parsed = parse(&args).unwrap();
        assert!(!parsed.force);
        let (given, instruction) = pipeline_args(&parsed.words[3..]).unwrap();
        assert_eq!(given["a"], "1");
        assert_eq!(instruction, "use --force x");
    }

    #[test]
    fn answered_reviews_are_remembered() {
        let env = crate::teams::Env::isolated(std::env::temp_dir().join("argus-unused"));
        let team = teams_domain::TeamName::new("acme").unwrap();
        let pipeline = pipelines::Pipeline {
            name: "generic".into(),
            description: String::new(),
            inputs: Vec::new(),
            stages: Vec::new(),
            reply_on_review: false,
            watch: false,
        };
        let mut state = pipelines::State {
            id: "p1".into(),
            pipeline: "generic".into(),
            instruction: "x".into(),
            vars: [
                ("review_pending".to_string(), "inline-2 issue-3".to_string()),
                ("review_handled".to_string(), "inline-1".to_string()),
            ]
            .into(),
            next: 5,
            status: pipelines::Status::Done,
            reason: None,
            history: Vec::new(),
            check_failure: None,
            sent_back: 0,
            decisions: Vec::new(),
            findings: None,
            comments: None,
            unattended: false,
            questions_seen: false,
            review_rounds: 0,
            ask: None,
            sessions: BTreeMap::new(),
        };
        let replied = crate::pipeline::answer_review(&env, &team, &pipeline, &mut state).unwrap();
        assert_eq!(replied, 0);
        assert!(!state.vars.contains_key("review_pending"));
        assert_eq!(state.vars["review_handled"], "inline-1 inline-2 issue-3");
    }

    #[test]
    fn review_comments_become_feedback_lines() {
        let comment = |path: Option<&str>, line, body: &str| teams_application::ReviewComment {
            id: "inline-1".into(),
            author: "ana".into(),
            path: path.map(str::to_string),
            line,
            body: body.into(),
            member: true,
        };
        let text = crate::pipeline::review_feedback(&[
            comment(Some("src/a.rs"), Some(4), "rename\nthis"),
            comment(None, None, "add tests"),
        ]);
        assert_eq!(
            text,
            "[inline-1] ana (src/a.rs:4): rename\n  this\n[inline-1] ana: add tests"
        );
    }

    #[test]
    fn leading_inputs_need_no_double_dash() {
        let (given, instruction) = pipeline_args(&["workdir=C:/w", "fix", "a=b"]).unwrap();
        assert_eq!(given["workdir"], "C:/w");
        assert_eq!(instruction, "fix a=b");
        let (given, instruction) = pipeline_args(&["workdir=C:/w"]).unwrap();
        assert_eq!((given.len(), instruction.as_str()), (1, ""));
    }

    #[test]
    fn long_titles_move_into_the_body() {
        assert_eq!(
            commit_message(" Fix login ", " done "),
            ("Fix login".into(), "done".into())
        );
        let long = format!("TSK-1: {}\nsecond line", "x".repeat(80));
        let (title, body) = commit_message(&long, "summary");
        assert_eq!(title.chars().count(), 72);
        assert!(title.ends_with('…'));
        assert!(body.starts_with("TSK-1: xxx") && body.ends_with("x\n\nsummary"));
        assert!(commit_message(&long, "").1.ends_with("x\n\nsecond line"));
        let instruction = "Add add(a, b)\n\nCreate calc.py";
        for (body, expected) in [("Done", "Done"), (" ", "Create calc.py")] {
            assert_eq!(
                commit_message(instruction, body),
                ("Add add(a, b)".into(), expected.into())
            );
        }
    }

    #[test]
    fn verbatim_prefixes_are_dropped_except_unc() {
        assert_eq!(
            plain(PathBuf::from(r"\\?\C:\work")),
            PathBuf::from(r"C:\work")
        );
        let unc = PathBuf::from(r"\\?\UNC\host\share");
        assert_eq!(plain(unc.clone()), unc);
        assert_eq!(plain(PathBuf::from("/home/me")), PathBuf::from("/home/me"));
    }
}
