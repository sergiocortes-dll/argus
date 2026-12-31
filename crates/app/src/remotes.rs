use anyhow::Result;
use teams_application::{
    ConnectGit, Remote, RemoteRepo, add_remote_repository, connect_git, remote_repositories,
};
use teams_domain::{GitProvider, TeamName};
use teams_infra::{FsTeamStore, GitCli};

use crate::panel::{Ask, Entry, Panel, Pick};
use crate::teams::Env;
use crate::{App, AppEvent};

#[derive(Debug)]
pub(crate) enum Job {
    Connected(Result<(), String>),
    DeviceCode(Result<teams_infra::DeviceCode, String>),
    Listed(Result<Vec<Remote>, String>),
    Cloned(Result<(String, String), String>),
    Worktree(Result<crate::work_ui::NewWorktree, String>),
    Action(String, Result<crate::trace::ActionRun, String>),
    Pipeline(Box<Result<(pipelines::Pipeline, pipelines::State), String>>),
    PipelineReopened(
        Box<Result<(pipelines::Pipeline, pipelines::State, pipelines::Claim), String>>,
    ),
}

fn flatten<T>(result: Result<T>) -> Result<T, String> {
    result.map_err(|e| format!("{e:#}"))
}

fn remote_entry(remote: Remote) -> Entry {
    let branch = remote.repo.default_branch.clone().unwrap_or_default();
    let name = remote.repo.name.clone();
    if remote.added {
        Entry {
            label: format!(" ✓ {name}  {branch}"),
            search: name.clone(),
            pick: Pick::Explain(format!("{name} is already in the team")),
        }
    } else {
        Entry {
            label: format!("   {name}  {branch}"),
            search: name,
            pick: Pick::Clone(remote.repo),
        }
    }
}

impl App {
    pub(crate) fn spawn_job(&mut self, work: impl FnOnce(&Env, &TeamName) -> Job + Send + 'static) {
        let team = match self.teams.as_ref().map(|t| t.active_name()) {
            Some(Ok(team)) => team,
            Some(Err(e)) => return self.panel_error(format!("{e:#}")),
            None => return self.panel_error("teams are unavailable; see the log".into()),
        };
        let Some(env) = self.team_env.clone() else {
            return self.panel_error("teams are unavailable; see the log".into());
        };
        self.next_job += 1;
        let id = self.next_job;
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("argus-git".into())
            .spawn(move || {
                let job = work(&env, &team);
                let _ = proxy.send_event(AppEvent::Job(id, job));
            });
        match spawned {
            Ok(_) => {
                if let Some(panel) = &mut self.panel {
                    panel.job = Some(id);
                    panel.error = None;
                }
            }
            Err(e) => self.panel_error(format!("cannot start a background job: {e}")),
        }
        self.pacer.mark_dirty();
    }

    pub(crate) fn open_connect_panel(&mut self) {
        let mut panel = Panel::new("Git provider", "");
        panel.entries = std::iter::once(Entry {
            label: " Sign in with GitHub (browser)".into(),
            search: "github sign in login browser".into(),
            pick: Pick::GitHubLogin,
        })
        .chain(
            [GitProvider::GitHub, GitProvider::Bitbucket]
                .into_iter()
                .map(|provider| Entry {
                    label: format!(" {provider} with a token"),
                    search: provider.as_str().into(),
                    pick: Pick::Provider(provider),
                }),
        )
        .collect();
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn start_github_login(&mut self) {
        self.panel = Some(Panel::new("GitHub", "Asking GitHub for a sign-in code…"));
        self.spawn_job(|_, _| {
            Job::DeviceCode(flatten(
                crate::github::login_app().and_then(|login| login.start()),
            ))
        });
    }

    fn wait_github_login(&mut self, code: teams_infra::DeviceCode) {
        let mut panel = Panel::new("GitHub", "");
        panel.note = Some(format!(
            "Enter {} at {} (opened in your browser; the code is copied). Waiting…",
            code.user_code, code.verification_uri
        ));
        self.panel = Some(panel);
        self.clipboard.set(code.user_code.clone());
        match &mut self.script {
            Some(script) => script.opened.push(code.verification_uri.clone()),
            None => crate::links::open(&code.verification_uri),
        }
        self.spawn_job(move |env, team| {
            let result = crate::github::login_app()
                .and_then(|login| crate::github::finish(env, team, &login, &code, None, &|| false));
            Job::Connected(flatten(result.map(drop)))
        });
    }

    pub(crate) fn pick_provider(&mut self, provider: GitProvider) {
        let hint = match provider {
            GitProvider::Bitbucket => "Bitbucket workspace id, as in bitbucket.org/<workspace>",
            _ => "GitHub user or organization that owns the repositories",
        };
        self.ask("Workspace", Ask::Workspace(provider), hint);
    }

    pub(crate) fn ask(&mut self, title: &'static str, ask: Ask, hint: &str) {
        let secret = matches!(ask, Ask::Token(..));
        self.panel = Some(Panel::prompt(title, ask, hint.into(), secret));
        self.pacer.mark_dirty();
    }

    pub(crate) fn submit(&mut self, ask: Ask, text: String) {
        match ask {
            Ask::ActionInput(name, values) => {
                return self.submit_action_input(name, values, text.trim().to_owned());
            }
            Ask::PipelineInput(name, values) => {
                return self.submit_pipeline_input(name, values, text.trim().to_owned());
            }
            Ask::PipelineFeedback(id) => {
                let feedback = text.trim().to_owned();
                return self.approve_pipeline(&id, Some(feedback));
            }
            Ask::TaskKind(id, title) => return self.create_task(&id, &title, text.trim()),
            _ => {}
        }
        let text = text.trim().to_owned();
        if text.is_empty() {
            return self.panel_error("type a value and press Enter".into());
        }
        match ask {
            Ask::Workspace(GitProvider::Bitbucket) => self.ask(
                "Email",
                Ask::User(GitProvider::Bitbucket, text),
                "Atlassian account email that owns the API token",
            ),
            Ask::Workspace(provider) => self.ask(
                "Token",
                Ask::Token(provider, text, None),
                "GitHub token with read access to the repositories (Ctrl+V pastes)",
            ),
            Ask::User(provider, workspace) => self.ask(
                "Token",
                Ask::Token(provider, workspace, Some(text)),
                "Bitbucket API token with the read:repository scope (Ctrl+V pastes)",
            ),
            Ask::ActionInput(..)
            | Ask::PipelineInput(..)
            | Ask::PipelineFeedback(_)
            | Ask::TaskKind(..) => {}
            Ask::TaskId => self.submit_task_id(text),
            Ask::TaskTitle(id) => self.ask_task_kind(id, text),
            Ask::Token(provider, workspace, user) => {
                let mut panel = Panel::new("Git provider", format!("Connecting to {provider}…"));
                panel.note = Some(format!("{provider} {workspace}"));
                self.panel = Some(panel);
                self.spawn_job(move |env, team| {
                    let result = FsTeamStore::open(&env.home).and_then(|mut store| {
                        connect_git(
                            &mut store,
                            &env.secrets,
                            &env.hosts,
                            ConnectGit {
                                team,
                                provider,
                                workspace: &workspace,
                                user: user.as_deref(),
                                token: &text,
                                renewal: None,
                                base_branch: None,
                            },
                        )
                    });
                    Job::Connected(flatten(result.map(drop)))
                });
            }
        }
    }

    pub(crate) fn open_remotes_panel(&mut self) {
        self.panel = Some(Panel::new("Repositories", "Loading repositories…"));
        self.spawn_job(|env, team| {
            let result = FsTeamStore::open(&env.home)
                .and_then(|store| remote_repositories(&store, &env.secrets, &env.hosts, team));
            Job::Listed(flatten(result))
        });
    }

    pub(crate) fn clone_remote(&mut self, repo: RemoteRepo) {
        if let Some(panel) = &mut self.panel {
            panel.note = Some(format!("Cloning {}…", repo.name));
        }
        self.spawn_job(move |env, team| {
            let result = FsTeamStore::open(&env.home).and_then(|mut store| {
                add_remote_repository(&mut store, &GitCli, &repo, team, None)
            });
            Job::Cloned(flatten(result.map(|added| {
                (
                    added.repository.name.to_string(),
                    format!(
                        "Added {} on {}",
                        added.repository.name, added.repository.base_branch
                    ),
                )
            })))
        });
    }

    pub(crate) fn job_done(&mut self, id: u64, job: Job) {
        if matches!(
            job,
            Job::Connected(Ok(())) | Job::Cloned(Ok(_)) | Job::Worktree(Ok(_))
        ) && let Some(teams) = &mut self.teams
            && let Err(e) = teams.reload()
        {
            log::error!("teams: {e:#}");
        }
        self.refresh_factory();
        let job = match job {
            Job::Pipeline(result) if self.on_page() => {
                if let Err(error) = *result {
                    self.factory.notice = Some(error);
                }
                return self.pacer.mark_dirty();
            }
            Job::PipelineReopened(result) if self.on_page() => {
                return self.pipeline_reopened(*result);
            }
            Job::Worktree(result) if self.on_page() && self.panel.is_none() => {
                return self.task_ready(result);
            }
            job => job,
        };
        let Some(panel) = self.panel.as_mut().filter(|p| p.job == Some(id)) else {
            return;
        };
        panel.job = None;
        self.pacer.mark_dirty();
        match job {
            Job::Connected(Ok(())) => self.open_remotes_panel(),
            Job::DeviceCode(Ok(code)) => self.wait_github_login(code),
            Job::Listed(Ok(remotes)) => {
                panel.empty = "The workspace has no repositories".into();
                panel.entries = remotes.into_iter().map(remote_entry).collect();
                panel.selected = panel
                    .entries
                    .iter()
                    .position(|e| matches!(e.pick, Pick::Clone(_)))
                    .unwrap_or(0);
            }
            Job::Cloned(Ok((name, message))) => {
                panel.note = Some(message);
                for entry in &mut panel.entries {
                    if matches!(&entry.pick, Pick::Clone(repo) if repo.name == name) {
                        entry.label = entry.label.replacen("   ", " ✓ ", 1);
                        entry.pick = Pick::Explain(format!("{name} is already in the team"));
                    }
                }
            }
            Job::Worktree(Ok(created)) => self.worktree_created(created),
            Job::Worktree(Err(error)) => {
                panel.note = None;
                panel.error = Some(error);
            }
            Job::Action(name, result) => self.action_done(&name, result),
            Job::Pipeline(result) => self.pipeline_done(*result),
            Job::PipelineReopened(result) => self.pipeline_reopened(*result),
            Job::Connected(Err(e))
            | Job::DeviceCode(Err(e))
            | Job::Listed(Err(e))
            | Job::Cloned(Err(e)) => {
                panel.note = None;
                panel.empty = "Nothing to show".into();
                panel.error = Some(e);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn added_remotes_explain_instead_of_cloning() {
        let repo = RemoteRepo {
            name: "ark_db".into(),
            clone_url: "https://bitbucket.org/tekusco/ark_db.git".into(),
            default_branch: Some("develop".into()),
        };
        let fresh = remote_entry(Remote {
            repo: repo.clone(),
            added: false,
        });
        assert_eq!(fresh.pick, Pick::Clone(repo.clone()));
        assert!(fresh.label.contains("ark_db  develop"));
        let added = remote_entry(Remote { repo, added: true });
        assert!(matches!(added.pick, Pick::Explain(_)));
        assert!(added.label.starts_with(" ✓ "));
    }
}
