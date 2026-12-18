use std::fmt;

use crate::{Branch, RelPath, RepoName, TaskId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainError {
    InvalidName {
        kind: &'static str,
        value: String,
        reason: &'static str,
    },
    InvalidPath {
        value: String,
        reason: &'static str,
    },
    InvalidTemplate {
        value: String,
        reason: String,
    },
    MissingSprint(TaskId),
    ReservedPath(RelPath),
    DuplicateRepository(RepoName),
    UnknownRepository(RepoName),
    DuplicateTask(TaskId),
    UnknownTask(TaskId),
    TaskClosed(TaskId),
    TaskHasWorktrees(TaskId),
    DuplicateWorktree {
        task: TaskId,
        repo: RepoName,
    },
    UnknownWorktree {
        task: TaskId,
        repo: RepoName,
    },
    PathTaken(RelPath),
    BranchTaken(Branch),
}

impl fmt::Display for DomainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName {
                kind,
                value,
                reason,
            } => write!(f, "invalid {kind} {value:?}: {reason}"),
            Self::InvalidPath { value, reason } => write!(f, "invalid path {value:?}: {reason}"),
            Self::InvalidTemplate { value, reason } => {
                write!(f, "invalid worktree template {value:?}: {reason}")
            }
            Self::MissingSprint(task) => write!(
                f,
                "task {task} has no sprint and the worktree template needs one"
            ),
            Self::ReservedPath(path) => write!(f, "{path} is inside a reserved team folder"),
            Self::DuplicateRepository(repo) => write!(f, "repository {repo} already exists"),
            Self::UnknownRepository(repo) => write!(f, "no repository {repo}"),
            Self::DuplicateTask(task) => write!(f, "task {task} already exists"),
            Self::UnknownTask(task) => write!(f, "no task {task}"),
            Self::TaskClosed(task) => write!(f, "task {task} is closed"),
            Self::TaskHasWorktrees(task) => write!(f, "task {task} still has worktrees"),
            Self::DuplicateWorktree { task, repo } => {
                write!(f, "task {task} already has a worktree of {repo}")
            }
            Self::UnknownWorktree { task, repo } => {
                write!(f, "task {task} has no worktree of {repo}")
            }
            Self::PathTaken(path) => write!(f, "{path} is already a worktree"),
            Self::BranchTaken(branch) => write!(f, "branch {branch} is already checked out"),
        }
    }
}

impl std::error::Error for DomainError {}
