use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use teams_domain::{Branch, GitProvider, Team, TeamName};

use crate::{Credential, Credentials, Git, Hosts, RemoteRepo, RepoHost, TeamStore};

#[derive(Default)]
pub(crate) struct Memory {
    pub teams: BTreeMap<TeamName, (PathBuf, Team)>,
    pub active: Option<TeamName>,
    pub fail_save: bool,
}

impl TeamStore for Memory {
    fn names(&self) -> Result<Vec<TeamName>> {
        Ok(self.teams.keys().cloned().collect())
    }

    fn root(&self, name: &TeamName) -> Result<Option<PathBuf>> {
        Ok(self.teams.get(name).map(|(root, _)| root.clone()))
    }

    fn active(&self) -> Result<Option<TeamName>> {
        Ok(self.active.clone())
    }

    fn set_active(&mut self, name: &TeamName) -> Result<()> {
        self.active = Some(name.clone());
        Ok(())
    }

    fn create(&mut self, team: &Team, root: Option<&Path>) -> Result<PathBuf> {
        let root = root.map_or_else(
            || PathBuf::from(format!("/home/.argus/teams/{}", team.name())),
            Path::to_owned,
        );
        self.teams
            .insert(team.name().clone(), (root.clone(), team.clone()));
        Ok(root)
    }

    fn load(&self, name: &TeamName) -> Result<Team> {
        match self.teams.get(name) {
            Some((_, team)) => Ok(team.clone()),
            None => bail!("no team {name}"),
        }
    }

    fn save(&mut self, team: &Team) -> Result<()> {
        if self.fail_save {
            bail!("disk full");
        }
        match self.teams.get_mut(team.name()) {
            Some((_, stored)) => *stored = team.clone(),
            None => bail!("no team {}", team.name()),
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct FakeGit {
    pub repos: RefCell<BTreeMap<PathBuf, String>>,
    pub log: RefCell<Vec<String>>,
    pub offline: bool,
}

impl FakeGit {
    fn note(&self, entry: String) {
        self.log.borrow_mut().push(entry);
    }
}

impl Git for FakeGit {
    fn is_repository(&self, path: &Path) -> bool {
        self.repos.borrow().contains_key(path)
    }

    fn clone_repository(&self, url: &str, dest: &Path, branch: Option<&Branch>) -> Result<()> {
        let branch = branch.map_or("main", Branch::as_str);
        self.repos
            .borrow_mut()
            .insert(dest.to_owned(), branch.to_owned());
        self.note(format!("clone {url} {}", dest.display()));
        Ok(())
    }

    fn current_branch(&self, repo: &Path) -> Result<Branch> {
        match self.repos.borrow().get(repo) {
            Some(branch) => Ok(Branch::new(branch)?),
            None => bail!("not a repository"),
        }
    }

    fn fetch(&self, repo: &Path) -> Result<()> {
        if self.offline {
            bail!("could not resolve host");
        }
        self.note(format!("fetch {}", repo.display()));
        Ok(())
    }

    fn add_worktree(&self, _base: &Path, dest: &Path, branch: &Branch, start: &str) -> Result<()> {
        self.note(format!("add {} {branch} {start}", dest.display()));
        Ok(())
    }

    fn remove_worktree(&self, _base: &Path, dest: &Path, force: bool) -> Result<()> {
        self.note(format!("remove {} {force}", dest.display()));
        Ok(())
    }

    fn protect(&self, dir: &Path) -> Result<()> {
        self.note(format!("protect {}", dir.display()));
        Ok(())
    }

    fn has_changes(&self, dir: &Path) -> Result<bool> {
        Ok(self
            .repos
            .borrow()
            .get(dir)
            .is_some_and(|state| state.contains("dirty")))
    }

    fn commit_all(&self, dir: &Path, title: &str, _body: &str) -> Result<()> {
        self.note(format!("commit {} {title}", dir.display()));
        self.repos
            .borrow_mut()
            .insert(dir.to_owned(), "ahead".into());
        Ok(())
    }

    fn commits_ahead(&self, dir: &Path, _base: &Branch) -> Result<u32> {
        Ok(u32::from(
            self.repos
                .borrow()
                .get(dir)
                .is_some_and(|s| s.contains("ahead")),
        ))
    }

    fn branch_commits(&self, _dir: &Path, _base: &Branch) -> Result<Vec<String>> {
        Ok(vec!["TSK-1: login\n\nAdds  login.\n".into()])
    }

    fn push(&self, dir: &Path, branch: &Branch) -> Result<()> {
        self.note(format!("push {} {branch}", dir.display()));
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct FakeCredentials {
    pub map: RefCell<BTreeMap<String, Credential>>,
}

impl Credentials for FakeCredentials {
    fn get(&self, key: &str) -> Result<Option<Credential>> {
        Ok(self.map.borrow().get(key).cloned())
    }

    fn set(&self, key: &str, credential: &Credential) -> Result<()> {
        self.map
            .borrow_mut()
            .insert(key.to_owned(), credential.clone());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.map.borrow_mut().remove(key);
        Ok(())
    }
}

pub(crate) struct FakeHosts {
    pub token: String,
    pub repos: Vec<RemoteRepo>,
    pub open_pr: Option<String>,
    pub renews: Option<String>,
    pub comments: Vec<crate::ReviewComment>,
    pub replies: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    pub text: std::sync::Arc<std::sync::Mutex<(String, String)>>,
}

impl FakeHosts {
    pub fn with_token(token: &str) -> Self {
        Self {
            token: token.to_owned(),
            repos: Vec::new(),
            open_pr: None,
            renews: None,
            comments: vec![crate::ReviewComment {
                id: "inline-1".into(),
                author: "ana".into(),
                path: Some("src/lib.rs".into()),
                line: Some(3),
                body: "rename this".into(),
                member: true,
            }],
            replies: Default::default(),
            text: Default::default(),
        }
    }
}

struct FakeHost {
    valid: bool,
    repos: Vec<RemoteRepo>,
    open_pr: Option<String>,
    comments: Vec<crate::ReviewComment>,
    replies: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
    text: std::sync::Arc<std::sync::Mutex<(String, String)>>,
}

impl RepoHost for FakeHost {
    fn verify(&self) -> Result<()> {
        if !self.valid {
            bail!("401 unauthorized");
        }
        Ok(())
    }

    fn list_repositories(&self) -> Result<Vec<RemoteRepo>> {
        self.verify()?;
        Ok(self.repos.clone())
    }

    fn issue(&self, repo: &str, id: &str) -> Result<crate::Issue> {
        self.verify()?;
        Ok(crate::Issue {
            id: id.to_owned(),
            title: format!("issue {id} of {repo}"),
            body: "steps".into(),
            url: format!("https://host/{repo}/issues/{id}"),
        })
    }

    fn open_pull_request(&self, pr: &crate::PullRequest) -> Result<String> {
        self.verify()?;
        Ok(format!(
            "https://host/{}/pull/{}->{}",
            pr.repo, pr.source, pr.target
        ))
    }

    fn find_pull_request(&self, _repo: &str, _source: &str) -> Result<Option<String>> {
        self.verify()?;
        Ok(self.open_pr.clone())
    }

    fn review_comments(&self, _repo: &str, _number: &str) -> Result<Vec<crate::ReviewComment>> {
        self.verify()?;
        Ok(self.comments.clone())
    }

    fn reply(
        &self,
        _repo: &str,
        _number: &str,
        to: &crate::ReviewComment,
        body: &str,
    ) -> Result<()> {
        self.verify()?;
        self.replies
            .lock()
            .unwrap()
            .push((to.id.clone(), body.to_string()));
        Ok(())
    }

    fn pull_status(&self, _: &str, _: &str) -> Result<crate::PullStatus> {
        Ok(crate::PullStatus {
            state: crate::PullState::Open,
            head: "abc".into(),
            stamp: String::new(),
        })
    }

    fn checks(&self, _: &str, _: &str) -> Result<Vec<crate::Check>> {
        Ok(Vec::new())
    }

    fn pull_request(&self, _repo: &str, _number: &str) -> Result<(String, String)> {
        Ok(self.text.lock().unwrap().clone())
    }

    fn update_pull_request(&self, _: &str, _: &str, title: &str, body: &str) -> Result<()> {
        *self.text.lock().unwrap() = (title.into(), body.into());
        Ok(())
    }

    fn comment(&self, _repo: &str, number: &str, body: &str) -> Result<()> {
        self.verify()?;
        self.replies
            .lock()
            .unwrap()
            .push((format!("pull request {number}"), body.to_string()));
        Ok(())
    }
}

impl Hosts for FakeHosts {
    fn renew(&self, _: GitProvider, renewal: &crate::Renewal) -> Result<crate::Grant> {
        if self.renews.as_ref() != Some(&renewal.token) {
            bail!("bad refresh token");
        }
        Ok(crate::Grant {
            token: self.token.clone(),
            renewal: Some(crate::Renewal {
                token: format!("{}-next", renewal.token),
                expires_at: u64::MAX,
            }),
        })
    }

    fn host(
        &self,
        _provider: GitProvider,
        _workspace: &str,
        credential: Credential,
    ) -> Result<Box<dyn RepoHost>> {
        Ok(Box::new(FakeHost {
            valid: credential.token == self.token,
            repos: self.repos.clone(),
            open_pr: self.open_pr.clone(),
            comments: self.comments.clone(),
            replies: self.replies.clone(),
            text: self.text.clone(),
        }))
    }
}
