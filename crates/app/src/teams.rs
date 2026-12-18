use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use teams_application::{
    CreateTeam, TeamStore, TeamSummary, create_team, list_teams, switch_team, worktree_dir,
};
use teams_domain::{TaskStatus, Team};
use teams_infra::FsTeamStore;

use crate::App;
use crate::panel::{Entry, Panel, Pick};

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

    fn active_team(&self) -> Result<(PathBuf, Team)> {
        let active = self
            .active
            .as_ref()
            .context("no active team; pick one with the teams panel")?;
        Ok((active.root.clone(), self.store.load(&active.name)?))
    }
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
            [] => Pick::Explain(format!(
                "{} has no worktree: argus worktree new {} <repo>",
                task.id, task.id
            )),
            _ => Pick::Explain(format!("pick one of the worktrees of {}", task.id)),
        };
        let label = format!(" {}  {}  {}", task.id, task.kind, task.title);
        entries.push(Entry {
            search: label.clone(),
            label,
            pick,
        });
        for w in worktrees {
            entries.push(Entry {
                label: format!("     ↳ {}  {}", w.repo, w.branch),
                search: format!("{} {} {}", task.id, w.repo, w.branch),
                pick: Pick::Open(worktree_dir(root, &w.path)),
            });
        }
    }
    entries
}

impl App {
    pub(crate) fn team_cwd(&self) -> Option<PathBuf> {
        let root = &self.teams.as_ref()?.active.as_ref()?.root;
        root.is_dir().then(|| root.clone())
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
        let mut panel = Panel::new(
            "Work",
            "No open tasks: argus task new <id> <title> --type <type>",
        );
        match self.teams.as_ref().map(Teams::active_team) {
            Some(Ok((root, team))) => panel.entries = work_entries(&root, &team),
            Some(Err(e)) => panel.error = Some(format!("{e:#}")),
            None => panel.error = Some("teams are unavailable; see the log".into()),
        }
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn pick(&mut self, pick: Pick) {
        let result = match pick {
            Pick::Explain(text) => return self.panel_error(text),
            Pick::Open(dir) => {
                if !dir.is_dir() {
                    return self.panel_error(format!("{} does not exist", dir.display()));
                }
                self.panel = None;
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
        assert_eq!(entries.len(), 3);
        let dir = root.join("worktrees").join("app").join("fix-T-1-do-it");
        assert_eq!(entries[0].pick, Pick::Open(dir.clone()));
        assert_eq!(entries[1].pick, Pick::Open(dir));
        assert!(entries[1].label.contains("fix/T-1"));
        assert!(matches!(entries[2].pick, Pick::Explain(_)));
    }
}
