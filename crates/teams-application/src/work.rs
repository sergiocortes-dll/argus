use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use teams_domain::{
    Branch, REPOSITORIES, RelPath, RepoName, Repository, Sprint, Task, TaskId, TaskKind, Team,
    TeamEvent, TeamName, Worktree, slugify,
};

use crate::{Git, TeamStore};

pub(crate) fn open_team(store: &impl TeamStore, team: &TeamName) -> Result<(PathBuf, Team)> {
    let root = store
        .root(team)?
        .with_context(|| format!("no team {team}"))?;
    Ok((root, store.load(team)?))
}

pub fn worktree_dir(root: &Path, path: &RelPath) -> PathBuf {
    path.components()
        .fold(root.to_owned(), |dir, c| dir.join(c))
}

fn base_dir(root: &Path, repo: &RepoName) -> PathBuf {
    root.join(REPOSITORIES).join(repo.as_str())
}

pub fn repo_name_from_url(url: &str) -> Option<&str> {
    let url = url.trim().trim_end_matches('/');
    let last = url.rsplit(['/', ':', '\\']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty()).then_some(name)
}

pub struct AddRepository<'a> {
    pub team: &'a TeamName,
    pub url: &'a str,
    pub name: Option<&'a str>,
    pub base_branch: Option<&'a str>,
}

pub struct AddedRepository {
    pub repository: Repository,
    pub path: PathBuf,
    pub adopted: bool,
    pub events: Vec<TeamEvent>,
}

pub fn add_repository(
    store: &mut impl TeamStore,
    git: &impl Git,
    cmd: AddRepository<'_>,
) -> Result<AddedRepository> {
    let (root, mut team) = open_team(store, cmd.team)?;
    let name = match cmd.name {
        Some(name) => name,
        None => repo_name_from_url(cmd.url)
            .with_context(|| format!("cannot tell a repository name from {:?}", cmd.url))?,
    };
    let name = RepoName::new(name)?;
    if team.repositories().iter().any(|r| r.name == name) {
        bail!("repository {name} already exists in team {}", cmd.team);
    }
    let branch = cmd.base_branch.map(Branch::new).transpose()?;
    let path = base_dir(&root, &name);
    let adopted = path.exists();
    if adopted {
        if !git.is_repository(&path) {
            bail!("{} exists and is not a git repository", path.display());
        }
    } else {
        git.clone_repository(cmd.url, &path, branch.as_ref())?;
        git.protect(&path)?;
    }
    let base_branch = match branch {
        Some(branch) => branch,
        None => git.current_branch(&path)?,
    };
    let repository = Repository {
        name,
        url: cmd.url.trim().to_owned(),
        base_branch,
    };
    team.add_repository(repository.clone())?;
    store.save(&team)?;
    Ok(AddedRepository {
        repository,
        path,
        adopted,
        events: team.take_events(),
    })
}

pub struct OpenTask<'a> {
    pub team: &'a TeamName,
    pub id: &'a str,
    pub title: &'a str,
    pub kind: &'a str,
    pub sprint: Option<&'a str>,
}

pub fn open_task(store: &mut impl TeamStore, cmd: OpenTask<'_>) -> Result<Vec<TeamEvent>> {
    let (_, mut team) = open_team(store, cmd.team)?;
    team.open_task(Task::new(
        TaskId::new(cmd.id)?,
        cmd.title,
        TaskKind::new(cmd.kind)?,
        cmd.sprint.map(Sprint::new).transpose()?,
    ))?;
    store.save(&team)?;
    Ok(team.take_events())
}

pub fn close_task(store: &mut impl TeamStore, team: &TeamName, id: &str) -> Result<Vec<TeamEvent>> {
    let (_, mut loaded) = open_team(store, team)?;
    loaded.close_task(&TaskId::new(id)?)?;
    store.save(&loaded)?;
    Ok(loaded.take_events())
}

pub struct CreateWorktree<'a> {
    pub team: &'a TeamName,
    pub task: &'a str,
    pub repo: &'a str,
    pub branch: Option<&'a str>,
}

#[derive(Debug)]
pub struct CreatedWorktree {
    pub worktree: Worktree,
    pub path: PathBuf,
    pub warnings: Vec<String>,
    pub events: Vec<TeamEvent>,
}

pub fn create_worktree(
    store: &mut impl TeamStore,
    git: &impl Git,
    cmd: CreateWorktree<'_>,
) -> Result<CreatedWorktree> {
    let (root, mut team) = open_team(store, cmd.team)?;
    let (task, repo) = (TaskId::new(cmd.task)?, RepoName::new(cmd.repo)?);
    let branch = match cmd.branch {
        Some(branch) => Branch::new(branch)?,
        None => {
            let found = team
                .tasks()
                .iter()
                .find(|t| t.id == task)
                .with_context(|| format!("no task {task}"))?;
            Branch::new(&format!(
                "{}/{}-{}",
                found.kind,
                found.id,
                slugify(&found.title)
            ))?
        }
    };
    let worktree = team.plan_worktree(&task, &repo, branch)?;
    let base = base_dir(&root, &repo);
    if !git.is_repository(&base) {
        bail!(
            "{} is not a clone; add the repository again",
            base.display()
        );
    }
    let path = worktree_dir(&root, &worktree.path);
    if path.exists() {
        bail!("{} already exists", path.display());
    }
    let mut warnings = Vec::new();
    if let Err(e) = git.fetch(&base) {
        warnings.push(format!(
            "fetch failed, starting from the last fetched state: {e:#}"
        ));
    }
    let base_branch = team
        .repositories()
        .iter()
        .find(|r| r.name == repo)
        .map(|r| r.base_branch.clone())
        .with_context(|| format!("no repository {repo}"))?;
    git.add_worktree(
        &base,
        &path,
        &worktree.branch,
        &format!("origin/{base_branch}"),
    )?;
    team.create_worktree(&task, &repo, worktree.branch.clone())?;
    if let Err(e) = store.save(&team) {
        let _ = git.remove_worktree(&base, &path, true);
        return Err(e);
    }
    Ok(CreatedWorktree {
        worktree,
        path,
        warnings,
        events: team.take_events(),
    })
}

pub fn remove_worktree(
    store: &mut impl TeamStore,
    git: &impl Git,
    team: &TeamName,
    task: &str,
    repo: &str,
    force: bool,
) -> Result<Vec<TeamEvent>> {
    let (root, mut loaded) = open_team(store, team)?;
    let (task, repo) = (TaskId::new(task)?, RepoName::new(repo)?);
    let worktree = loaded
        .worktrees()
        .iter()
        .find(|w| w.task == task && w.repo == repo)
        .cloned()
        .with_context(|| format!("task {task} has no worktree of {repo}"))?;
    let path = worktree_dir(&root, &worktree.path);
    if path.exists() {
        git.remove_worktree(&base_dir(&root, &repo), &path, force)?;
    }
    loaded.remove_worktree(&task, &repo)?;
    store.save(&loaded)?;
    Ok(loaded.take_events())
}

#[cfg(test)]
mod tests {
    use teams_domain::WorktreeTemplate;

    use super::*;
    use crate::fake::{FakeGit, Memory};

    fn setup() -> (Memory, FakeGit, TeamName) {
        let mut store = Memory::default();
        let name = TeamName::new("tekus").unwrap();
        let template =
            WorktreeTemplate::new("worktrees/sprint-{sprint}/{repo}/{type}-{task}-{slug}").unwrap();
        let team = Team::create(name.clone(), template);
        store
            .teams
            .insert(name.clone(), (PathBuf::from("/t"), team));
        (store, FakeGit::default(), name)
    }

    fn add(
        store: &mut Memory,
        git: &FakeGit,
        team: &TeamName,
        url: &str,
    ) -> Result<AddedRepository> {
        add_repository(
            store,
            git,
            AddRepository {
                team,
                url,
                name: None,
                base_branch: None,
            },
        )
    }

    fn task(store: &mut Memory, team: &TeamName, sprint: Option<&str>) {
        open_task(
            store,
            OpenTask {
                team,
                id: "TSK-1",
                title: "Shared header",
                kind: "feature",
                sprint,
            },
        )
        .unwrap();
    }

    fn worktree(store: &mut Memory, git: &FakeGit, team: &TeamName) -> Result<CreatedWorktree> {
        create_worktree(
            store,
            git,
            CreateWorktree {
                team,
                task: "TSK-1",
                repo: "ark_kiosk",
                branch: None,
            },
        )
    }

    #[test]
    fn names_come_from_the_url() {
        assert_eq!(
            repo_name_from_url("https://bitbucket.org/acme/ark_kiosk.git"),
            Some("ark_kiosk")
        );
        assert_eq!(repo_name_from_url("git@github.com:me/argus"), Some("argus"));
        assert_eq!(repo_name_from_url("C:\\src\\local/"), Some("local"));
        assert_eq!(repo_name_from_url(""), None);
    }

    #[test]
    fn adding_clones_protects_and_records_the_base_branch() {
        let (mut store, git, team) = setup();
        let added = add(&mut store, &git, &team, "https://x/ark_kiosk.git").unwrap();
        let base = Path::new("/t").join("repositories").join("ark_kiosk");
        assert_eq!(added.path, base);
        assert!(!added.adopted);
        assert_eq!(added.repository.base_branch.as_str(), "main");
        assert_eq!(
            *git.log.borrow(),
            [
                format!("clone https://x/ark_kiosk.git {}", base.display()),
                format!("protect {}", base.display())
            ]
        );
        assert_eq!(store.load(&team).unwrap().repositories().len(), 1);
        assert!(add(&mut store, &git, &team, "https://y/ark_kiosk").is_err());
        assert_eq!(git.log.borrow().len(), 2);
    }

    #[test]
    fn worktrees_branch_from_the_fetched_base() {
        let (mut store, git, team) = setup();
        add(&mut store, &git, &team, "https://x/ark_kiosk.git").unwrap();
        task(&mut store, &team, Some("12"));
        let created = worktree(&mut store, &git, &team).unwrap();
        assert_eq!(
            created.worktree.branch.as_str(),
            "feature/TSK-1-shared-header"
        );
        let expected = Path::new("/t")
            .join("worktrees")
            .join("sprint-12")
            .join("ark_kiosk")
            .join("feature-TSK-1-shared-header");
        assert_eq!(created.path, expected);
        let log = git.log.borrow();
        assert!(log[2].starts_with("fetch "));
        assert_eq!(
            log[3],
            format!(
                "add {} feature/TSK-1-shared-header origin/main",
                expected.display()
            )
        );
        assert_eq!(store.load(&team).unwrap().worktrees().len(), 1);
    }

    #[test]
    fn offline_fetch_warns_but_continues() {
        let (mut store, mut git, team) = setup();
        add(&mut store, &git, &team, "https://x/ark_kiosk.git").unwrap();
        task(&mut store, &team, Some("12"));
        git.offline = true;
        let created = worktree(&mut store, &git, &team).unwrap();
        assert_eq!(created.warnings.len(), 1);
    }

    #[test]
    fn invariants_stop_git_before_it_runs() {
        let (mut store, git, team) = setup();
        add(&mut store, &git, &team, "https://x/ark_kiosk.git").unwrap();
        task(&mut store, &team, None);
        assert!(worktree(&mut store, &git, &team).is_err());
        assert_eq!(git.log.borrow().len(), 2);
    }

    #[test]
    fn a_failed_save_rolls_the_worktree_back() {
        let (mut store, git, team) = setup();
        add(&mut store, &git, &team, "https://x/ark_kiosk.git").unwrap();
        task(&mut store, &team, Some("12"));
        store.fail_save = true;
        assert!(worktree(&mut store, &git, &team).is_err());
        assert!(git.log.borrow().last().unwrap().starts_with("remove "));
    }

    #[test]
    fn removing_a_worktree_lets_the_task_close() {
        let (mut store, git, team) = setup();
        add(&mut store, &git, &team, "https://x/ark_kiosk.git").unwrap();
        task(&mut store, &team, Some("12"));
        worktree(&mut store, &git, &team).unwrap();
        assert!(close_task(&mut store, &team, "TSK-1").is_err());
        remove_worktree(&mut store, &git, &team, "TSK-1", "ark_kiosk", false).unwrap();
        close_task(&mut store, &team, "TSK-1").unwrap();
    }
}
