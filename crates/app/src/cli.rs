use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use teams_application::{
    AddRepository, CreateTeam, CreateWorktree, OpenTask, TeamStore, add_repository, close_task,
    create_team, create_worktree, list_teams, open_task, remove_worktree, switch_team,
    worktree_dir,
};
use teams_domain::{TaskStatus, TeamName};
use teams_infra::{FsTeamStore, GitCli};

pub(crate) const COMMANDS: [&str; 4] = ["team", "repo", "task", "worktree"];
const VALUED: [&str; 8] = [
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
  argus repo list | add <url> [--name <name>] [--branch <base branch>]
  argus task list | new <id> <title...> --type <type> [--sprint <sprint>] | close <id>
  argus worktree list | new <task> <repo> [--branch <branch>] | rm <task> <repo> [--force]
  repo, task and worktree take --team <name>; the active team is the default.";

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

pub(crate) fn run(home: &Path, args: &[String]) -> Result<()> {
    let p = parse(args)?;
    let mut store = FsTeamStore::open(home)?;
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
