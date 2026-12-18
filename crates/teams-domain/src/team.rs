use crate::{
    Branch, DomainError, RelPath, RepoName, Sprint, TaskId, TaskKind, TeamName, WorktreeTemplate,
    WorktreeVars, slugify,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitProvider {
    GitHub,
    Bitbucket,
    GitLab,
    AzureDevOps,
}

impl GitProvider {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::Bitbucket => "bitbucket",
            Self::GitLab => "gitlab",
            Self::AzureDevOps => "azure",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "github" => Some(Self::GitHub),
            "bitbucket" => Some(Self::Bitbucket),
            "gitlab" => Some(Self::GitLab),
            "azure" | "azure-devops" | "azuredevops" => Some(Self::AzureDevOps),
            _ => None,
        }
    }
}

impl std::fmt::Display for GitProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitConnection {
    pub provider: GitProvider,
    pub workspace: String,
    pub credential: Option<String>,
    pub base_branch: Branch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub name: RepoName,
    pub url: String,
    pub base_branch: Branch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskStatus {
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: TaskId,
    pub title: String,
    pub kind: TaskKind,
    pub sprint: Option<Sprint>,
    pub status: TaskStatus,
}

impl Task {
    pub fn new(id: TaskId, title: &str, kind: TaskKind, sprint: Option<Sprint>) -> Self {
        Self {
            id,
            title: title.trim().to_owned(),
            kind,
            sprint,
            status: TaskStatus::Open,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub task: TaskId,
    pub repo: RepoName,
    pub branch: Branch,
    pub path: RelPath,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeamEvent {
    TeamCreated {
        team: TeamName,
    },
    GitConnected {
        team: TeamName,
        provider: GitProvider,
    },
    GitDisconnected {
        team: TeamName,
    },
    RepositoryAdded {
        team: TeamName,
        repo: RepoName,
    },
    TaskOpened {
        team: TeamName,
        task: TaskId,
    },
    TaskClosed {
        team: TeamName,
        task: TaskId,
    },
    WorktreeCreated {
        team: TeamName,
        worktree: Worktree,
    },
    WorktreeRemoved {
        team: TeamName,
        worktree: Worktree,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamState {
    pub name: TeamName,
    pub git: Option<GitConnection>,
    pub template: WorktreeTemplate,
    pub repositories: Vec<Repository>,
    pub tasks: Vec<Task>,
    pub worktrees: Vec<Worktree>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Team {
    state: TeamState,
    events: Vec<TeamEvent>,
}

impl Team {
    pub fn create(name: TeamName, template: WorktreeTemplate) -> Self {
        let events = vec![TeamEvent::TeamCreated { team: name.clone() }];
        Self {
            state: TeamState {
                name,
                git: None,
                template,
                repositories: Vec::new(),
                tasks: Vec::new(),
                worktrees: Vec::new(),
            },
            events,
        }
    }

    pub fn restore(state: TeamState) -> Result<Self, DomainError> {
        let mut team = Self::create(state.name.clone(), state.template.clone());
        team.state.git = state.git;
        for repo in state.repositories {
            team.add_repository(repo)?;
        }
        for task in state.tasks {
            let status = task.status;
            team.open_task(task)?;
            if let Some(last) = team.state.tasks.last_mut() {
                last.status = status;
            }
        }
        for worktree in state.worktrees {
            match team.task(&worktree.task) {
                None => return Err(DomainError::UnknownTask(worktree.task)),
                Some(task) if task.status == TaskStatus::Closed => {
                    return Err(DomainError::TaskClosed(worktree.task));
                }
                Some(_) => {}
            }
            if team.repository(&worktree.repo).is_none() {
                return Err(DomainError::UnknownRepository(worktree.repo));
            }
            team.check_worktree(&worktree)?;
            team.state.worktrees.push(worktree);
        }
        team.events.clear();
        Ok(team)
    }

    pub fn name(&self) -> &TeamName {
        &self.state.name
    }

    pub fn git(&self) -> Option<&GitConnection> {
        self.state.git.as_ref()
    }

    pub fn template(&self) -> &WorktreeTemplate {
        &self.state.template
    }

    pub fn repositories(&self) -> &[Repository] {
        &self.state.repositories
    }

    pub fn tasks(&self) -> &[Task] {
        &self.state.tasks
    }

    pub fn worktrees(&self) -> &[Worktree] {
        &self.state.worktrees
    }

    pub fn state(&self) -> &TeamState {
        &self.state
    }

    pub fn take_events(&mut self) -> Vec<TeamEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn connect_git(&mut self, git: GitConnection) {
        let provider = git.provider;
        self.state.git = Some(git);
        self.record(|team| TeamEvent::GitConnected { team, provider });
    }

    pub fn disconnect_git(&mut self) -> Option<GitConnection> {
        let git = self.state.git.take()?;
        self.record(|team| TeamEvent::GitDisconnected { team });
        Some(git)
    }

    pub fn add_repository(&mut self, repo: Repository) -> Result<(), DomainError> {
        if self.repository(&repo.name).is_some() {
            return Err(DomainError::DuplicateRepository(repo.name));
        }
        let name = repo.name.clone();
        self.state.repositories.push(repo);
        self.record(|team| TeamEvent::RepositoryAdded { team, repo: name });
        Ok(())
    }

    pub fn open_task(&mut self, task: Task) -> Result<(), DomainError> {
        if self.task(&task.id).is_some() {
            return Err(DomainError::DuplicateTask(task.id));
        }
        let id = task.id.clone();
        self.state.tasks.push(task);
        self.record(|team| TeamEvent::TaskOpened { team, task: id });
        Ok(())
    }

    pub fn close_task(&mut self, id: &TaskId) -> Result<(), DomainError> {
        if self.state.worktrees.iter().any(|w| &w.task == id) {
            return Err(DomainError::TaskHasWorktrees(id.clone()));
        }
        let task = self
            .state
            .tasks
            .iter_mut()
            .find(|t| &t.id == id)
            .ok_or_else(|| DomainError::UnknownTask(id.clone()))?;
        if task.status == TaskStatus::Closed {
            return Ok(());
        }
        task.status = TaskStatus::Closed;
        let id = id.clone();
        self.record(|team| TeamEvent::TaskClosed { team, task: id });
        Ok(())
    }

    pub fn plan_worktree(
        &self,
        task: &TaskId,
        repo: &RepoName,
        branch: Branch,
    ) -> Result<Worktree, DomainError> {
        let found = self
            .task(task)
            .ok_or_else(|| DomainError::UnknownTask(task.clone()))?;
        if found.status == TaskStatus::Closed {
            return Err(DomainError::TaskClosed(task.clone()));
        }
        if self.repository(repo).is_none() {
            return Err(DomainError::UnknownRepository(repo.clone()));
        }
        let path = self.state.template.render(&WorktreeVars {
            repo,
            task,
            kind: &found.kind,
            slug: &slugify(&found.title),
            sprint: found.sprint.as_ref(),
        })?;
        let worktree = Worktree {
            task: task.clone(),
            repo: repo.clone(),
            branch,
            path,
        };
        self.check_worktree(&worktree)?;
        Ok(worktree)
    }

    pub fn create_worktree(
        &mut self,
        task: &TaskId,
        repo: &RepoName,
        branch: Branch,
    ) -> Result<&Worktree, DomainError> {
        let worktree = self.plan_worktree(task, repo, branch)?;
        self.state.worktrees.push(worktree.clone());
        self.record(|team| TeamEvent::WorktreeCreated { team, worktree });
        Ok(self.state.worktrees.last().expect("just pushed"))
    }

    pub fn remove_worktree(&mut self, task: &TaskId, repo: &RepoName) -> Result<(), DomainError> {
        let index = self
            .state
            .worktrees
            .iter()
            .position(|w| &w.task == task && &w.repo == repo)
            .ok_or_else(|| DomainError::UnknownWorktree {
                task: task.clone(),
                repo: repo.clone(),
            })?;
        let worktree = self.state.worktrees.remove(index);
        self.record(|team| TeamEvent::WorktreeRemoved { team, worktree });
        Ok(())
    }

    pub fn may_write(&self, path: &RelPath) -> bool {
        !path.is_read_only()
    }

    fn check_worktree(&self, worktree: &Worktree) -> Result<(), DomainError> {
        if worktree.path.is_reserved() {
            return Err(DomainError::ReservedPath(worktree.path.clone()));
        }
        for other in &self.state.worktrees {
            if other.task == worktree.task && other.repo == worktree.repo {
                return Err(DomainError::DuplicateWorktree {
                    task: worktree.task.clone(),
                    repo: worktree.repo.clone(),
                });
            }
            if other.path.overlaps(&worktree.path) {
                return Err(DomainError::PathTaken(worktree.path.clone()));
            }
            if other.repo == worktree.repo && other.branch == worktree.branch {
                return Err(DomainError::BranchTaken(worktree.branch.clone()));
            }
        }
        Ok(())
    }

    fn repository(&self, name: &RepoName) -> Option<&Repository> {
        self.state.repositories.iter().find(|r| &r.name == name)
    }

    fn task(&self, id: &TaskId) -> Option<&Task> {
        self.state.tasks.iter().find(|t| &t.id == id)
    }

    fn record(&mut self, event: impl FnOnce(TeamName) -> TeamEvent) {
        self.events.push(event(self.state.name.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team() -> Team {
        let template =
            WorktreeTemplate::new("worktrees/sprint-{sprint}/{repo}/{type}-{task}-{slug}").unwrap();
        let mut team = Team::create(TeamName::new("tekus").unwrap(), template);
        for name in ["ark_kiosk", "ark_db"] {
            team.add_repository(repo(name)).unwrap();
        }
        team.open_task(task("TSK-4675", Some("12"))).unwrap();
        team.take_events();
        team
    }

    #[test]
    fn disconnecting_git_forgets_the_connection_once() {
        let mut team = team();
        team.connect_git(GitConnection {
            provider: GitProvider::GitHub,
            workspace: "acme".into(),
            credential: None,
            base_branch: branch("main"),
        });
        assert!(team.disconnect_git().is_some());
        assert!(team.git().is_none());
        assert!(team.disconnect_git().is_none());
        let events = team.take_events();
        assert!(matches!(
            events.last(),
            Some(TeamEvent::GitDisconnected { .. })
        ));
        assert_eq!(events.len(), 2);
    }

    fn repo(name: &str) -> Repository {
        Repository {
            name: RepoName::new(name).unwrap(),
            url: format!("https://example.com/{name}.git"),
            base_branch: branch("develop"),
        }
    }

    fn task(id: &str, sprint: Option<&str>) -> Task {
        Task::new(
            TaskId::new(id).unwrap(),
            "Shared header",
            TaskKind::new("feature").unwrap(),
            sprint.map(|s| Sprint::new(s).unwrap()),
        )
    }

    fn branch(name: &str) -> Branch {
        Branch::new(name).unwrap()
    }

    fn id(value: &str) -> TaskId {
        TaskId::new(value).unwrap()
    }

    fn name(value: &str) -> RepoName {
        RepoName::new(value).unwrap()
    }

    #[test]
    fn creating_a_team_records_the_event() {
        let mut team = Team::create(
            TeamName::new("personal").unwrap(),
            WorktreeTemplate::default(),
        );
        assert_eq!(
            team.take_events(),
            [TeamEvent::TeamCreated {
                team: TeamName::new("personal").unwrap()
            }]
        );
        assert!(team.take_events().is_empty());
    }

    #[test]
    fn repositories_and_tasks_are_unique() {
        let mut team = team();
        assert_eq!(
            team.add_repository(repo("ark_kiosk")),
            Err(DomainError::DuplicateRepository(name("ark_kiosk")))
        );
        assert_eq!(
            team.open_task(task("TSK-4675", None)),
            Err(DomainError::DuplicateTask(id("TSK-4675")))
        );
        assert!(team.take_events().is_empty());
    }

    #[test]
    fn worktrees_follow_the_template() {
        let mut team = team();
        let worktree = team
            .create_worktree(
                &id("TSK-4675"),
                &name("ark_kiosk"),
                branch("feature/TSK-4675"),
            )
            .unwrap()
            .clone();
        assert_eq!(
            worktree.path.to_string(),
            "worktrees/sprint-12/ark_kiosk/feature-TSK-4675-shared-header"
        );
        assert_eq!(
            team.take_events(),
            [TeamEvent::WorktreeCreated {
                team: TeamName::new("tekus").unwrap(),
                worktree
            }]
        );
    }

    #[test]
    fn one_worktree_per_task_and_repository() {
        let mut team = team();
        let (task, kiosk) = (id("TSK-4675"), name("ark_kiosk"));
        team.create_worktree(&task, &kiosk, branch("a")).unwrap();
        assert_eq!(
            team.create_worktree(&task, &kiosk, branch("b")),
            Err(DomainError::DuplicateWorktree {
                task: task.clone(),
                repo: kiosk
            })
        );
        assert!(
            team.create_worktree(&task, &name("ark_db"), branch("a"))
                .is_ok()
        );
    }

    #[test]
    fn a_branch_is_checked_out_once_per_repository() {
        let mut team = team();
        team.open_task(task("TSK-1", Some("12"))).unwrap();
        let kiosk = name("ark_kiosk");
        team.create_worktree(&id("TSK-4675"), &kiosk, branch("shared"))
            .unwrap();
        assert_eq!(
            team.create_worktree(&id("TSK-1"), &kiosk, branch("shared")),
            Err(DomainError::BranchTaken(branch("shared")))
        );
    }

    #[test]
    fn worktrees_need_a_known_open_task_and_repository() {
        let mut team = team();
        assert_eq!(
            team.create_worktree(&id("TSK-9"), &name("ark_kiosk"), branch("x")),
            Err(DomainError::UnknownTask(id("TSK-9")))
        );
        assert_eq!(
            team.create_worktree(&id("TSK-4675"), &name("nope"), branch("x")),
            Err(DomainError::UnknownRepository(name("nope")))
        );
        team.open_task(task("TSK-2", None)).unwrap();
        assert_eq!(
            team.create_worktree(&id("TSK-2"), &name("ark_kiosk"), branch("x")),
            Err(DomainError::MissingSprint(id("TSK-2")))
        );
        team.close_task(&id("TSK-4675")).unwrap();
        assert_eq!(
            team.create_worktree(&id("TSK-4675"), &name("ark_kiosk"), branch("x")),
            Err(DomainError::TaskClosed(id("TSK-4675")))
        );
    }

    #[test]
    fn a_task_closes_only_without_worktrees() {
        let mut team = team();
        let (task, kiosk) = (id("TSK-4675"), name("ark_kiosk"));
        team.create_worktree(&task, &kiosk, branch("x")).unwrap();
        assert_eq!(
            team.close_task(&task),
            Err(DomainError::TaskHasWorktrees(task.clone()))
        );
        team.remove_worktree(&task, &kiosk).unwrap();
        team.close_task(&task).unwrap();
        assert_eq!(team.tasks()[0].status, TaskStatus::Closed);
        let events = team.take_events();
        assert!(matches!(events[1], TeamEvent::WorktreeRemoved { .. }));
        assert!(matches!(events[2], TeamEvent::TaskClosed { .. }));
        assert_eq!(
            team.remove_worktree(&task, &kiosk),
            Err(DomainError::UnknownWorktree { task, repo: kiosk })
        );
    }

    #[test]
    fn base_clones_are_read_only() {
        let team = team();
        assert!(!team.may_write(&RelPath::new("repositories/ark_kiosk/src/main.rs").unwrap()));
        assert!(team.may_write(&RelPath::new("worktrees/sprint-12/ark_kiosk/x").unwrap()));
    }

    #[test]
    fn restore_rebuilds_without_events_and_checks_invariants() {
        let mut team = team();
        team.create_worktree(&id("TSK-4675"), &name("ark_kiosk"), branch("x"))
            .unwrap();
        let mut state = team.state().clone();
        let restored = Team::restore(state.clone()).unwrap();
        assert_eq!(restored.state(), &state);
        assert!(restored.clone().take_events().is_empty());

        state.worktrees.push(state.worktrees[0].clone());
        assert!(Team::restore(state.clone()).is_err());
        state.worktrees.pop();
        state.repositories.push(state.repositories[0].clone());
        assert!(Team::restore(state).is_err());
    }
}
