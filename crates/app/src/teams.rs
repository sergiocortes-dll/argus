use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use teams_application::{
    CreateTeam, Credential, Credentials, TeamStore, TeamSummary, create_team, list_teams,
    switch_team, worktree_dir,
};
use teams_domain::{TaskStatus, Team, TeamName};
use teams_infra::{FsTeamStore, HttpHosts, Keyring};

use crate::App;
use crate::factory::Screen;
use crate::follow::Target;
use crate::panel::{Entry, Panel, Pick};
use crate::work_ui::free_repositories;

#[derive(Clone)]
pub(crate) enum Secrets {
    Os,
    Memory(Arc<Mutex<BTreeMap<String, Credential>>>),
}

impl Credentials for Secrets {
    fn get(&self, key: &str) -> Result<Option<Credential>> {
        match self {
            Self::Os => Keyring.get(key),
            Self::Memory(map) => Ok(map.lock().unwrap().get(key).cloned()),
        }
    }

    fn set(&self, key: &str, credential: &Credential) -> Result<()> {
        match self {
            Self::Os => Keyring.set(key, credential),
            Self::Memory(map) => {
                map.lock()
                    .unwrap()
                    .insert(key.to_owned(), credential.clone());
                Ok(())
            }
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        match self {
            Self::Os => Keyring.delete(key),
            Self::Memory(map) => {
                map.lock().unwrap().remove(key);
                Ok(())
            }
        }
    }
}

#[derive(Clone)]
pub(crate) struct Env {
    pub home: PathBuf,
    pub secrets: Secrets,
    pub hosts: HttpHosts,
}

const UNREACHABLE: &str = "http://127.0.0.1:9";

impl Env {
    pub(crate) fn os(home: PathBuf) -> Self {
        Self {
            home,
            secrets: Secrets::Os,
            hosts: HttpHosts::default().with_github_app(&crate::github::client_id()),
        }
    }

    pub(crate) fn isolated(home: PathBuf) -> Self {
        Self {
            home,
            secrets: Secrets::Memory(Arc::default()),
            hosts: HttpHosts::with_urls(UNREACHABLE, UNREACHABLE),
        }
    }
}

pub(crate) struct Teams {
    home: PathBuf,
    store: FsTeamStore,
    pub active: Option<TeamSummary>,
}

impl Teams {
    pub(crate) fn open(home: &Path) -> Result<Self> {
        let store = FsTeamStore::open(home)?;
        let active = list_teams(&store)?.into_iter().find(|t| t.active);
        Ok(Self {
            home: home.to_owned(),
            store,
            active,
        })
    }

    pub(crate) fn reload(&mut self) -> Result<()> {
        *self = Self::open(&self.home)?;
        Ok(())
    }

    fn create(&mut self, name: &str) -> Result<()> {
        create_team(
            &mut self.store,
            CreateTeam {
                name,
                root: None,
                template: None,
            },
        )?;
        self.switch(name)
    }

    fn switch(&mut self, name: &str) -> Result<()> {
        self.active = Some(switch_team(&mut self.store, name)?);
        Ok(())
    }

    pub(crate) fn active_name(&self) -> Result<TeamName> {
        Ok(self
            .active
            .as_ref()
            .context("no active team; pick one with the teams panel")?
            .name
            .clone())
    }

    pub(crate) fn active_team(&self) -> Result<(PathBuf, Team)> {
        let active = self
            .active
            .as_ref()
            .context("no active team; pick one with the teams panel")?;
        Ok((active.root.clone(), self.store.load(&active.name)?))
    }
}

fn git_entries(team: &Team) -> Vec<Entry> {
    let mut entries = Vec::new();
    if let Some(git) = team.git() {
        entries.push(Entry {
            label: format!(
                " + add a repository from {} {}",
                git.provider, git.workspace
            ),
            search: "add repository clone".into(),
            pick: Pick::Remotes,
        });
    }
    entries.push(Entry {
        label: match team.git() {
            Some(git) => format!(" ⚙ reconnect {}", git.provider),
            None => " ⚙ connect a git provider".into(),
        },
        search: "connect git provider github bitbucket".into(),
        pick: Pick::Connect,
    });
    entries
}

fn work_entries(root: &Path, team: &Team) -> Vec<Entry> {
    let mut entries = Vec::new();
    for task in team.tasks().iter().filter(|t| t.status == TaskStatus::Open) {
        let worktrees: Vec<_> = team
            .worktrees()
            .iter()
            .filter(|w| w.task == task.id)
            .collect();
        let pick = match worktrees[..] {
            [only] => Pick::Open(worktree_dir(root, &only.path)),
            [] => Pick::WorktreeFor(task.id.to_string()),
            _ => Pick::Explain(format!("pick one of the worktrees of {}", task.id)),
        };
        let label = format!(" {}  {}  {}", task.id, task.kind, task.title);
        entries.push(Entry {
            search: label.clone(),
            label,
            pick,
        });
        let more = !worktrees.is_empty() && !free_repositories(team, task.id.as_str()).is_empty();
        for w in worktrees {
            entries.push(Entry {
                label: format!("     ↳ {}  {}", w.repo, w.branch),
                search: format!("{} {} {}", task.id, w.repo, w.branch),
                pick: Pick::Open(worktree_dir(root, &w.path)),
            });
        }
        if more {
            entries.push(Entry {
                label: "     + another worktree".into(),
                search: format!("{} new worktree", task.id),
                pick: Pick::WorktreeFor(task.id.to_string()),
            });
        }
    }
    entries.push(Entry {
        label: " + new task".into(),
        search: "new task create".into(),
        pick: Pick::NewTask,
    });
    entries
}

impl App {
    pub(crate) fn team_cwd(&self) -> Option<PathBuf> {
        let root = &self.teams.as_ref()?.active.as_ref()?.root;
        root.is_dir().then(|| root.clone())
    }

    pub(crate) fn with_store<T>(
        &mut self,
        change: impl FnOnce(&mut FsTeamStore, &TeamName) -> Result<T>,
    ) -> Result<T> {
        let teams = self
            .teams
            .as_mut()
            .context("teams are unavailable; see the log")?;
        let name = teams.active_name()?;
        change(&mut teams.store, &name)
    }

    pub(crate) fn open_teams_panel(&mut self) {
        let mut panel = Panel::new("Teams", "No teams yet: type a name and press Enter");
        panel.creates_teams = true;
        match &self.teams {
            Some(teams) => match list_teams(&teams.store) {
                Ok(list) => {
                    panel.selected = list.iter().position(|t| t.active).unwrap_or(0);
                    panel.entries = list
                        .into_iter()
                        .map(|t| {
                            let mark = if t.active { '●' } else { ' ' };
                            Entry {
                                label: format!(" {mark} {}  {}", t.name, t.root.display()),
                                search: t.name.to_string(),
                                pick: Pick::Team(t.name.to_string()),
                            }
                        })
                        .collect();
                }
                Err(e) => panel.error = Some(format!("{e:#}")),
            },
            None => panel.error = Some("teams are unavailable; see the log".into()),
        }
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn open_work_panel(&mut self) {
        let mut panel = Panel::new("Work", "Nothing matches");
        match self.teams.as_ref().map(Teams::active_team) {
            Some(Ok((root, team))) => {
                panel.entries = work_entries(&root, &team);
                panel.entries.extend(git_entries(&team));
            }
            Some(Err(e)) => panel.error = Some(format!("{e:#}")),
            None => panel.error = Some("teams are unavailable; see the log".into()),
        }
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn pick(&mut self, pick: Pick) {
        let result = match pick {
            Pick::Connect => return self.open_connect_panel(),
            Pick::GitHubLogin => return self.start_github_login(),
            Pick::Provider(provider) => return self.pick_provider(provider),
            Pick::Submit(ask, text) => return self.submit(ask, text),
            Pick::Remotes => return self.open_remotes_panel(),
            Pick::Clone(repo) => return self.clone_remote(repo),
            Pick::Run(id) => return self.open_run(&id),
            Pick::Action(name) => return self.pick_action(&name),
            Pick::Pipeline(id) => return self.open_pipeline(&id),
            Pick::PipelineStart(name) => return self.pick_pipeline_start(&name),
            Pick::PipelineWatch(id) => return self.follow(Target::Pipeline(id)),
            Pick::PipelineApprove(id) => return self.approve_pipeline(&id, None),
            Pick::PipelineReject(id) => return self.ask_pipeline_feedback(&id),
            Pick::PullWatch(id, on) => return self.watch_pull(&id, on),
            Pick::PipelineReview(id) => return self.review_pipeline(&id),
            Pick::PipelineRetry(id) => return self.retry_pipeline(&id),
            Pick::Page(screen) => {
                self.panel = None;
                return self.show_screen(screen);
            }
            Pick::Work => return self.open_work_panel(),
            Pick::NewTask => return self.ask_new_task(),
            Pick::WorktreeFor(task) => return self.pick_repository(&task, None),
            Pick::CreateWorktree(task, repo) => return self.start_worktree(task, repo),
            Pick::Explain(text) => return self.panel_error(text),
            Pick::Open(dir) => {
                if !dir.is_dir() {
                    return self.panel_error(format!("{} does not exist", dir.display()));
                }
                self.panel = None;
                self.show_screen(Screen::Terminal);
                if self.new_tab_in(Some(dir)) {
                    self.relayout();
                }
                self.update_title();
                return;
            }
            Pick::Team(name) => self.teams.as_mut().map(|t| t.switch(&name)),
            Pick::CreateTeam(name) => self.teams.as_mut().map(|t| t.create(&name)),
        };
        if let Some(Err(e)) = result {
            return self.panel_error(format!("{e:#}"));
        }
        self.panel = None;
        self.factory.forget_team();
        self.refresh_factory();
        let cwd = self.team_cwd();
        if self.new_tab_in(cwd) {
            self.relayout();
        }
        self.update_title();
    }
}

#[cfg(test)]
mod tests {
    use teams_domain::{
        Branch, RepoName, Repository, Task, TaskId, TaskKind, TeamName, WorktreeTemplate,
    };

    use super::*;

    #[test]
    fn work_lists_open_tasks_with_their_worktrees() {
        let mut team = Team::create(TeamName::new("t").unwrap(), WorktreeTemplate::default());
        team.add_repository(Repository {
            name: RepoName::new("app").unwrap(),
            url: "u".into(),
            base_branch: Branch::new("main").unwrap(),
        })
        .unwrap();
        for id in ["T-1", "T-2", "T-3"] {
            team.open_task(Task::new(
                TaskId::new(id).unwrap(),
                "Do it",
                TaskKind::new("fix").unwrap(),
                None,
            ))
            .unwrap();
        }
        team.create_worktree(
            &TaskId::new("T-1").unwrap(),
            &RepoName::new("app").unwrap(),
            Branch::new("fix/T-1").unwrap(),
        )
        .unwrap();
        team.close_task(&TaskId::new("T-3").unwrap()).unwrap();
        let root = Path::new("/r");
        let entries = work_entries(root, &team);
        assert_eq!(entries.len(), 4);
        let dir = root.join("worktrees").join("app").join("fix-T-1-do-it");
        assert_eq!(entries[0].pick, Pick::Open(dir.clone()));
        assert_eq!(entries[1].pick, Pick::Open(dir));
        assert!(entries[1].label.contains("fix/T-1"));
        assert_eq!(entries[2].pick, Pick::WorktreeFor("T-2".into()));
        assert_eq!(entries[3].pick, Pick::NewTask);
        team.add_repository(Repository {
            name: RepoName::new("web").unwrap(),
            url: "w".into(),
            base_branch: Branch::new("main").unwrap(),
        })
        .unwrap();
        assert_eq!(free_repositories(&team, "T-1"), ["web"]);
        assert_eq!(free_repositories(&team, "T-2"), ["app", "web"]);
        assert_eq!(
            work_entries(root, &team)[2].pick,
            Pick::WorktreeFor("T-1".into())
        );
    }
}
