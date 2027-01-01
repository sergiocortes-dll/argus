mod delivery;
#[cfg(test)]
mod fake;
mod providers;
mod teams;
mod work;

use std::path::{Path, PathBuf};

use anyhow::Result;
use teams_domain::{Branch, Team, TeamName};

pub use delivery::{
    Check, CheckState, Comment, Deliver, Delivered, Description, Issue, PullRequest, PullState,
    PullStatus, REPLY_MARK, ReviewComment, Watched, deliver, fetch_issue, fetch_review,
    pull_request_number, watch,
};
pub use providers::{
    ConnectGit, Credential, Credentials, Grant, Hosts, Remote, RemoteRepo, Renewal, RepoHost,
    add_remote_repository, check_connection, connect_git, credential_key, disconnect_git,
    find_remote, host_for, remote_repositories,
};
pub use teams::{CreateTeam, Created, TeamSummary, create_team, list_teams, switch_team};
pub use work::{
    AddRepository, AddedRepository, CreateWorktree, CreatedWorktree, OpenTask, add_repository,
    close_task, create_worktree, open_task, remove_worktree, repo_name_from_url, worktree_dir,
};

pub trait TeamStore {
    fn names(&self) -> Result<Vec<TeamName>>;
    fn root(&self, name: &TeamName) -> Result<Option<PathBuf>>;
    fn active(&self) -> Result<Option<TeamName>>;
    fn set_active(&mut self, name: &TeamName) -> Result<()>;
    fn create(&mut self, team: &Team, root: Option<&Path>) -> Result<PathBuf>;
    fn load(&self, name: &TeamName) -> Result<Team>;
    fn save(&mut self, team: &Team) -> Result<()>;
}

pub trait Git {
    fn is_repository(&self, path: &Path) -> bool;
    fn clone_repository(&self, url: &str, dest: &Path, branch: Option<&Branch>) -> Result<()>;
    fn current_branch(&self, repo: &Path) -> Result<Branch>;
    fn fetch(&self, repo: &Path) -> Result<()>;
    fn add_worktree(&self, base: &Path, dest: &Path, branch: &Branch, start: &str) -> Result<()>;
    fn remove_worktree(&self, base: &Path, dest: &Path, force: bool) -> Result<()>;
    fn protect(&self, dir: &Path) -> Result<()>;
    fn has_changes(&self, dir: &Path) -> Result<bool>;
    fn commit_all(&self, dir: &Path, title: &str, body: &str) -> Result<()>;
    fn commits_ahead(&self, dir: &Path, base: &Branch) -> Result<u32>;
    // The messages of the commits ahead of the base, oldest first.
    fn branch_commits(&self, dir: &Path, base: &Branch) -> Result<Vec<String>>;
    fn push(&self, dir: &Path, branch: &Branch) -> Result<()>;
}
