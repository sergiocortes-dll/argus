use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use teams_domain::{
    Branch, GitConnection, GitProvider, RelPath, RepoName, Repository, Sprint, Task, TaskId,
    TaskKind, TaskStatus, Team, TeamName, TeamState, Worktree, WorktreeTemplate,
};

use crate::file;

pub const TEAM_FILE: &str = "team.toml";
const MANAGED: [&str; 6] = [
    "name",
    "git",
    "layout",
    "repositories",
    "tasks",
    "worktrees",
];
const FALLBACK_BRANCH: &str = "main";

#[derive(Debug, Default, Serialize, Deserialize)]
struct TeamFile {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<GitFile>,
    #[serde(default)]
    layout: LayoutFile,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    repositories: Vec<RepoFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tasks: Vec<TaskFile>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    worktrees: Vec<WorktreeFile>,
}

#[derive(Debug, Serialize, Deserialize)]
struct GitFile {
    provider: String,
    #[serde(default)]
    workspace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    credential: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_branch_default: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct LayoutFile {
    worktree: String,
}

impl Default for LayoutFile {
    fn default() -> Self {
        Self {
            worktree: WorktreeTemplate::DEFAULT.into(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct RepoFile {
    name: String,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    base_branch: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct TaskFile {
    id: String,
    #[serde(default)]
    title: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sprint: Option<String>,
    #[serde(default = "open")]
    status: String,
}

fn open() -> String {
    "open".into()
}

#[derive(Debug, Serialize, Deserialize)]
struct WorktreeFile {
    task: String,
    repo: String,
    branch: String,
    path: String,
}

pub fn team_file(root: &Path) -> PathBuf {
    root.join(TEAM_FILE)
}

pub fn load_team(root: &Path) -> Result<Team> {
    let path = team_file(root);
    let text = file::read(&path)?.with_context(|| format!("{} not found", path.display()))?;
    let parsed: TeamFile = toml::from_str(&text).with_context(|| path.display().to_string())?;
    let state = to_state(parsed).with_context(|| path.display().to_string())?;
    Team::restore(state).with_context(|| path.display().to_string())
}

pub fn save_team(root: &Path, team: &Team) -> Result<()> {
    let path = team_file(root);
    let managed = toml::to_string(&to_file(team.state()))?;
    let existing = file::read(&path)?;
    let text = file::merge(existing.as_deref(), &managed, &MANAGED)
        .with_context(|| path.display().to_string())?;
    file::write_atomic(&path, &text)
}

fn to_state(file: TeamFile) -> Result<TeamState> {
    let git = file.git.map(git_connection).transpose()?;
    let default_branch = git.as_ref().map_or_else(
        || Branch::new(FALLBACK_BRANCH),
        |g| Ok(g.base_branch.clone()),
    )?;
    Ok(TeamState {
        name: TeamName::new(&file.name)?,
        git,
        template: WorktreeTemplate::new(&file.layout.worktree)?,
        repositories: file
            .repositories
            .into_iter()
            .map(|r| {
                Ok(Repository {
                    name: RepoName::new(&r.name)?,
                    url: r.url,
                    base_branch: match r.base_branch {
                        Some(b) => Branch::new(&b)?,
                        None => default_branch.clone(),
                    },
                })
            })
            .collect::<Result<_>>()?,
        tasks: file
            .tasks
            .into_iter()
            .map(|t| {
                let mut task = Task::new(
                    TaskId::new(&t.id)?,
                    &t.title,
                    TaskKind::new(&t.kind)?,
                    t.sprint.as_deref().map(Sprint::new).transpose()?,
                );
                task.status = match t.status.as_str() {
                    "open" => TaskStatus::Open,
                    "closed" => TaskStatus::Closed,
                    other => bail!("task {}: unknown status {other:?}", t.id),
                };
                Ok(task)
            })
            .collect::<Result<_>>()?,
        worktrees: file
            .worktrees
            .into_iter()
            .map(|w| {
                Ok(Worktree {
                    task: TaskId::new(&w.task)?,
                    repo: RepoName::new(&w.repo)?,
                    branch: Branch::new(&w.branch)?,
                    path: RelPath::new(&w.path)?,
                })
            })
            .collect::<Result<_>>()?,
    })
}

fn git_connection(git: GitFile) -> Result<GitConnection> {
    let provider = match git.provider.to_ascii_lowercase().as_str() {
        "github" => GitProvider::GitHub,
        "bitbucket" => GitProvider::Bitbucket,
        "gitlab" => GitProvider::GitLab,
        "azure" | "azure-devops" | "azuredevops" => GitProvider::AzureDevOps,
        other => bail!("unknown git provider {other:?}; use github, bitbucket, gitlab or azure"),
    };
    Ok(GitConnection {
        provider,
        workspace: git.workspace,
        credential: git.credential,
        base_branch: Branch::new(
            git.base_branch_default
                .as_deref()
                .unwrap_or(FALLBACK_BRANCH),
        )?,
    })
}

fn provider_name(provider: GitProvider) -> &'static str {
    match provider {
        GitProvider::GitHub => "github",
        GitProvider::Bitbucket => "bitbucket",
        GitProvider::GitLab => "gitlab",
        GitProvider::AzureDevOps => "azure",
    }
}

fn to_file(state: &TeamState) -> TeamFile {
    TeamFile {
        name: state.name.to_string(),
        git: state.git.as_ref().map(|g| GitFile {
            provider: provider_name(g.provider).into(),
            workspace: g.workspace.clone(),
            credential: g.credential.clone(),
            base_branch_default: Some(g.base_branch.to_string()),
        }),
        layout: LayoutFile {
            worktree: state.template.to_string(),
        },
        repositories: state
            .repositories
            .iter()
            .map(|r| RepoFile {
                name: r.name.to_string(),
                url: r.url.clone(),
                base_branch: Some(r.base_branch.to_string()),
            })
            .collect(),
        tasks: state
            .tasks
            .iter()
            .map(|t| TaskFile {
                id: t.id.to_string(),
                title: t.title.clone(),
                kind: t.kind.to_string(),
                sprint: t.sprint.as_ref().map(ToString::to_string),
                status: match t.status {
                    TaskStatus::Open => "open",
                    TaskStatus::Closed => "closed",
                }
                .into(),
            })
            .collect(),
        worktrees: state
            .worktrees
            .iter()
            .map(|w| WorktreeFile {
                task: w.task.to_string(),
                repo: w.repo.to_string(),
                branch: w.branch.to_string(),
                path: w.path.to_string(),
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("argus-team-{name}-{}", std::process::id()))
    }

    #[test]
    fn the_plan_example_loads_with_defaults() {
        let root = temp("example");
        file::write_atomic(
            &team_file(&root),
            r#"name = "tekus"

[git]
provider = "bitbucket"
workspace = "acme"
credential = "keyring:argus/tekus/bitbucket"
base_branch_default = "develop"

[layout]
worktree = "worktrees/sprint-{sprint}/{repo}/{type}-{task}-{slug}"

[agent]
profile = "anthropic-opus"

[[repositories]]
name = "ark_kiosk"
url = "https://example.com/ark_kiosk.git"

[[tasks]]
id = "TSK-4675"
title = "Shared header"
type = "feature"
sprint = "12"
"#,
        )
        .unwrap();
        let team = load_team(&root).unwrap();
        assert_eq!(team.name().as_str(), "tekus");
        assert_eq!(team.git().unwrap().provider, GitProvider::Bitbucket);
        assert_eq!(team.repositories()[0].base_branch.as_str(), "develop");
        assert_eq!(team.tasks()[0].status, TaskStatus::Open);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn saving_round_trips_and_keeps_hand_written_parts() {
        let root = temp("round");
        file::write_atomic(
            &team_file(&root),
            "# Team notes\nname = \"tekus\"\n\n[agent]\nprofile = \"x\" # keep\n",
        )
        .unwrap();
        let mut team = load_team(&root).unwrap();
        team.add_repository(Repository {
            name: RepoName::new("ark_db").unwrap(),
            url: "u".into(),
            base_branch: Branch::new("develop").unwrap(),
        })
        .unwrap();
        team.open_task(Task::new(
            TaskId::new("T-1").unwrap(),
            "Fix it",
            TaskKind::new("fix").unwrap(),
            None,
        ))
        .unwrap();
        team.create_worktree(
            &TaskId::new("T-1").unwrap(),
            &RepoName::new("ark_db").unwrap(),
            Branch::new("fix/T-1").unwrap(),
        )
        .unwrap();
        save_team(&root, &team).unwrap();
        let text = std::fs::read_to_string(team_file(&root)).unwrap();
        assert!(text.starts_with("# Team notes\n"));
        assert!(text.contains("profile = \"x\" # keep"));
        let loaded = load_team(&root).unwrap();
        assert_eq!(loaded.state(), team.state());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn invalid_files_name_the_file_and_the_problem() {
        let root = temp("bad");
        file::write_atomic(
            &team_file(&root),
            "name = \"tekus\"\n[git]\nprovider = \"svn\"\n",
        )
        .unwrap();
        let err = format!("{:#}", load_team(&root).unwrap_err());
        assert!(err.contains("team.toml"), "{err}");
        assert!(err.contains("svn"), "{err}");
        assert!(load_team(&temp("missing")).is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
