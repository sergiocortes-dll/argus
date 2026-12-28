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

pub(crate) const COMMANDS: [&str; 8] = [
    "team", "repo", "task", "worktree", "git", "agent", "runs", "action",
];
const TOKEN_VAR: &str = "ARGUS_GIT_TOKEN";
const AGENT_KEY_VAR: &str = "ARGUS_AGENT_KEY";
const VALUED: [&str; 10] = [
    "--user",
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
const USAGE: &str = "usage:
  argus team list | use <name> | new <name> [--root <dir>] [--template <path template>]
  argus repo list | remote | add <url or remote name> [--name <name>] [--branch <base branch>]
  argus task list | new <id> <title...> --type <type> [--sprint <sprint>] | close <id>
  argus worktree list | new <task> <repo> [--branch <branch>] | rm <task> <repo> [--force]
  argus git status | disconnect | connect <github|bitbucket> <workspace> [--user <email>] [--branch <base>]
  argus agent key <profile> | forget <profile> | run <instruction...> [--cwd <dir>]
  argus runs list | show <id>
  argus action list | run <name> [input=value...]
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
}

fn parse(args: &[String]) -> Result<Parsed<'_>> {
    let mut parsed = Parsed {
        words: Vec::new(),
        flags: BTreeMap::new(),
        force: false,
    };
    let mut it = args.iter().map(String::as_str);
    while let Some(arg) = it.next() {
        if arg == "--force" {
            parsed.force = true;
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
                            Some(c) => format!(
                                "token stored{}",
                                c.user.map(|u| format!(" for {u}")).unwrap_or_default()
                            ),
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
            let settings = crate::config::path()
                .map(|path| crate::config::load(&path))
                .transpose()
                .map_err(anyhow::Error::msg)?
                .unwrap_or_default();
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
        ["agent", "key", profile] => {
            let key = read_token(AGENT_KEY_VAR)?;
            env.secrets.set(
                &crate::agent_ui::agent_key_name(profile),
                &teams_application::Credential {
                    user: None,
                    token: key.trim().to_string(),
                },
            )?;
            println!("Stored the API key for agent profile {profile} in the OS credential store");
        }
        ["agent", "forget", profile] => {
            env.secrets
                .delete(&crate::agent_ui::agent_key_name(profile))?;
            println!("Removed the API key for agent profile {profile}");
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
                crate::trace::run_action(&root, &action, &given, &llm::Cancel::default())?;
            println!("{}", outcome.output);
            println!("run {}", outcome.run);
            if !outcome.ok {
                bail!("action {} failed", action.name);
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
