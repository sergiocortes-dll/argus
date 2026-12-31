use std::path::PathBuf;

use anyhow::Result;
use teams_application::{CreateWorktree, OpenTask, create_worktree, open_task};
use teams_domain::{TaskId, TaskKind, Team};
use teams_infra::{FsTeamStore, GitCli};

use crate::App;
use crate::panel::{Ask, Entry, Panel, Pick};
use crate::remotes::Job;

const DEFAULT_KIND: &str = "feature";

#[derive(Debug)]
pub(crate) struct NewWorktree {
    pub path: PathBuf,
    pub warnings: Vec<String>,
}

pub(crate) fn free_repositories(team: &Team, task: &str) -> Vec<String> {
    let taken = |repo| {
        team.worktrees()
            .iter()
            .any(|w| w.task.as_str() == task && &w.repo == repo)
    };
    team.repositories()
        .iter()
        .filter(|r| !taken(&r.name))
        .map(|r| r.name.to_string())
        .collect()
}

fn check_id(team: &Team, id: &str) -> Result<()> {
    let id = TaskId::new(id)?;
    if team.tasks().iter().any(|t| t.id == id) {
        anyhow::bail!("the team already has a task {id}");
    }
    Ok(())
}

impl App {
    fn work_team(&mut self) -> Option<Team> {
        match self.teams.as_ref().map(|teams| teams.active_team()) {
            Some(Ok((_, team))) => Some(team),
            Some(Err(error)) => {
                self.panel_error(format!("{error:#}"));
                None
            }
            None => {
                self.panel_error("teams are unavailable; see the log".into());
                None
            }
        }
    }

    pub(crate) fn ask_new_task(&mut self) {
        self.ask("Task", Ask::TaskId, "Task id, such as TSK-12");
    }

    pub(crate) fn submit_task_id(&mut self, id: String) {
        let Some(team) = self.work_team() else {
            return;
        };
        match check_id(&team, &id) {
            Ok(()) => self.ask("Title", Ask::TaskTitle(id), "A short title for the task"),
            Err(error) => self.panel_error(format!("{error:#}")),
        }
    }

    pub(crate) fn ask_task_kind(&mut self, id: String, title: String) {
        let hint = format!("Type, such as fix (Enter keeps {DEFAULT_KIND})");
        self.ask("Type", Ask::TaskKind(id, title), &hint);
    }

    pub(crate) fn create_task(&mut self, id: &str, title: &str, kind: &str) {
        match self.open_new_task(id, title, kind) {
            Ok(()) => self.pick_repository(id, Some(format!("Opened {id}: where will you work?"))),
            Err(error) => self.panel_error(error),
        }
    }

    pub(crate) fn open_new_task(
        &mut self,
        id: &str,
        title: &str,
        kind: &str,
    ) -> Result<(), String> {
        let kind = if kind.is_empty() { DEFAULT_KIND } else { kind };
        TaskKind::new(kind).map_err(|error| format!("{error:#}"))?;
        self.with_store(|store, team| {
            let task = OpenTask {
                team,
                id,
                title,
                kind,
                sprint: None,
            };
            open_task(store, task).map(drop)
        })
        .map_err(|error| format!("{error:#}"))
    }

    pub(crate) fn pick_repository(&mut self, task: &str, note: Option<String>) {
        let Some(team) = self.work_team() else {
            return;
        };
        let mut panel = Panel::new("Worktree", "The team has no repository for it yet");
        panel.entries = free_repositories(&team, task)
            .into_iter()
            .map(|repo| Entry {
                label: format!(" + worktree of {task} in {repo}"),
                search: repo.clone(),
                pick: Pick::CreateWorktree(task.to_string(), repo),
            })
            .collect();
        if panel.entries.is_empty() {
            panel.entries.push(Entry {
                label: " ← back to Work, to add a repository".into(),
                search: "back work repository".into(),
                pick: Pick::Work,
            });
        }
        panel.note = note;
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn start_worktree(&mut self, task: String, repo: String) {
        if let Some(panel) = &mut self.panel {
            panel.note = Some(format!("Creating the worktree of {task} in {repo}…"));
            panel.error = None;
        }
        self.pacer.mark_dirty();
        self.spawn_job(move |env, team| {
            let created = FsTeamStore::open(&env.home).and_then(|mut store| {
                let command = CreateWorktree {
                    team,
                    task: &task,
                    repo: &repo,
                    branch: None,
                };
                create_worktree(&mut store, &GitCli, command)
            });
            Job::Worktree(
                created
                    .map(|created| NewWorktree {
                        path: created.path,
                        warnings: created.warnings,
                    })
                    .map_err(|error| format!("{error:#}")),
            )
        });
    }

    pub(crate) fn worktree_created(&mut self, created: NewWorktree) {
        if created.warnings.is_empty() {
            return self.pick(Pick::Open(created.path));
        }
        let mut panel = Panel::new("Worktree", "");
        panel.entries.push(Entry {
            label: format!(" open {}", created.path.display()),
            search: "open".into(),
            pick: Pick::Open(created.path),
        });
        panel.error = Some(created.warnings.join("; "));
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }
}
