use std::path::Path;

use anyhow::{Context, Result};
use knowledge::{Commit, Facts, Library, Work};
use pipelines::{Pipeline, State, Status};
use teams_domain::{Team, Worktree};
use teams_infra::GitCli;

fn worktree<'a>(root: &Path, team: &'a Team, dir: &Path) -> Option<&'a Worktree> {
    let dir = dir.canonicalize().ok()?;
    team.worktrees().iter().find(|w| {
        let own = teams_application::worktree_dir(root, &w.path);
        own.canonicalize().is_ok_and(|own| own == dir)
    })
}

pub(crate) fn branch_commits(
    home: &Path,
    team: &str,
    root: &Path,
    dir: &Path,
) -> Result<Vec<String>> {
    use teams_application::{Git, TeamStore};
    let team = teams_infra::FsTeamStore::open(home)?.load(&teams_domain::TeamName::new(team)?)?;
    let tree = worktree(root, &team, dir).context("not a worktree of the team")?;
    let repository = team.repositories().iter().find(|r| r.name == tree.repo);
    let base = &repository.context("no such repository")?.base_branch;
    GitCli.branch_commits(dir, base)
}

const DELIVERY_SECS: u64 = 120;

// The commits of the run carry the title it was delivered with, or were made while it delivered.
fn commits(dir: &Path, state: &State) -> Vec<Commit> {
    let since = state.history.first().map_or(0, |record| record.at / 1000);
    let title: Option<String> =
        knowledge::delivered_title(state).map(|t| t.chars().take(60).collect());
    let delivered = state
        .history
        .iter()
        .filter(|record| record.summary.starts_with("committed, pushed"));
    let delivered: Vec<u64> = delivered.map(|record| record.at / 1000).collect();
    let own = |(at, _, name): &(u64, String, String)| {
        title.as_ref().is_some_and(|title| name.contains(title))
            || delivered
                .iter()
                .any(|end| (end.saturating_sub(DELIVERY_SECS)..=*end).contains(at))
    };
    let log = GitCli.commits_since(dir, since).unwrap_or_default();
    let own = log.into_iter().filter(own);
    own.map(|(_, id, title)| Commit { id, title }).collect()
}

fn facts(root: &Path, team: &Team, pipeline: Option<&Pipeline>, state: &State) -> Facts {
    let var = |name: &str| state.vars.get(name).filter(|v| !v.is_empty()).cloned();
    let dir = pipeline.and_then(|pipeline| state.folder(pipeline));
    let tree = dir.as_deref().and_then(|dir| worktree(root, team, dir));
    let known = |id: &String| team.tasks().iter().any(|task| task.id.to_string() == *id);
    let mut facts = Facts {
        task: tree
            .map(|tree| tree.task.to_string())
            .or_else(|| var("task").filter(known)),
        repo: tree.map(|t| t.repo.to_string()).or_else(|| var("pr_repo")),
        branch: tree.map(|tree| tree.branch.to_string()),
        ..Facts::default()
    };
    let (Some(dir), Some(_)) = (dir, tree) else {
        return facts;
    };
    facts.commits = commits(&dir, state);
    let mut files: Vec<String> = facts
        .commits
        .iter()
        .flat_map(|commit| GitCli.commit_files(&dir, &commit.id).unwrap_or_default())
        .collect();
    if matches!(state.status, Status::Running | Status::Waiting) {
        files.extend(GitCli.changed_files(&dir).unwrap_or_default());
    }
    files.sort();
    files.dedup();
    facts.files = files;
    facts
}

pub(crate) fn record(
    root: &Path,
    team: &Team,
    pipeline: Option<&Pipeline>,
    state: &State,
) -> Result<Work> {
    knowledge::record(root, state, facts(root, team, pipeline, state))
}

// Writes again the documents of every run that is still recorded.
pub(crate) fn build(root: &Path, team: &Team) -> Result<usize> {
    let (found, _) = pipelines::discover(root);
    let states = pipelines::RunStore::new(root).list();
    for state in &states {
        let pipeline = found.iter().find(|p| p.name == state.pipeline);
        record(root, team, pipeline, state).with_context(|| state.id.clone())?;
    }
    Ok(states.len())
}

pub(crate) fn open(root: &Path, team: &Team) -> Library {
    let names = team.repositories().iter().map(|r| r.name.to_string());
    Library::open(root, &names.collect::<Vec<_>>())
}
