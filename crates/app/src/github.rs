use anyhow::{Result, bail};
use teams_application::{ConnectGit, connect_git};
use teams_domain::{GitProvider, TeamName};
use teams_infra::{DeviceCode, FsTeamStore, GitHubLogin};

use crate::teams::Env;

const CLIENT_ID: &str = "Ov23liCy0rYHEDesrk27";
const CLIENT_ID_VAR: &str = "ARGUS_GITHUB_CLIENT_ID";

pub(crate) fn login_app() -> Result<GitHubLogin> {
    let id = std::env::var(CLIENT_ID_VAR).unwrap_or_else(|_| CLIENT_ID.to_string());
    if id.trim().is_empty() {
        bail!("GitHub sign-in is not set up in this build; connect with a token instead");
    }
    Ok(GitHubLogin::new(&id))
}

pub(crate) fn finish(
    env: &Env,
    team: &TeamName,
    login: &GitHubLogin,
    code: &DeviceCode,
    workspace: Option<&str>,
    cancelled: &dyn Fn() -> bool,
) -> Result<String> {
    let token = login.wait(code, cancelled)?;
    let user = login.login(&token)?;
    let workspace = workspace
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .unwrap_or(&user)
        .to_string();
    let mut store = FsTeamStore::open(&env.home)?;
    connect_git(
        &mut store,
        &env.secrets,
        &env.hosts,
        ConnectGit {
            team,
            provider: GitProvider::GitHub,
            workspace: &workspace,
            user: None,
            token: &token,
            base_branch: None,
        },
    )?;
    Ok(format!(
        "Signed in to GitHub as {user}; team {team} uses {workspace}. The token is in the OS credential store"
    ))
}
