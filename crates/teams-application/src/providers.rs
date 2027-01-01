use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use teams_domain::{Branch, GitConnection, GitProvider, Team, TeamEvent, TeamName};

use crate::work::{AddRepository, AddedRepository, add_repository, open_team};
use crate::{Git, TeamStore};

const KEYRING: &str = "keyring:";
const FALLBACK_BRANCH: &str = "main";

#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub user: Option<String>,
    pub token: String,
    pub renewal: Option<Renewal>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Renewal {
    pub token: String,
    pub expires_at: u64,
}

impl fmt::Debug for Renewal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Renewal")
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

pub struct Grant {
    pub token: String,
    pub renewal: Option<Renewal>,
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credential")
            .field("user", &self.user)
            .field("token", &"<redacted>")
            .field("renewal", &self.renewal)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRepo {
    pub name: String,
    pub clone_url: String,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub repo: RemoteRepo,
    pub added: bool,
}

pub trait RepoHost {
    fn verify(&self) -> Result<()>;
    fn list_repositories(&self) -> Result<Vec<RemoteRepo>>;
    fn issue(&self, repo: &str, id: &str) -> Result<crate::Issue>;
    fn open_pull_request(&self, pr: &crate::PullRequest) -> Result<String>;
    fn find_pull_request(&self, repo: &str, source: &str) -> Result<Option<String>>;
    fn review_comments(&self, repo: &str, number: &str) -> Result<Vec<crate::ReviewComment>>;
    fn reply(&self, repo: &str, number: &str, to: &crate::ReviewComment, body: &str) -> Result<()>;
    fn comment(&self, repo: &str, number: &str, body: &str) -> Result<()>;
    fn pull_status(&self, repo: &str, number: &str) -> Result<crate::PullStatus>;
    fn checks(&self, repo: &str, head: &str) -> Result<Vec<crate::Check>>;
    // Title and description.
    fn pull_request(&self, repo: &str, number: &str) -> Result<(String, String)>;
    fn update_pull_request(&self, repo: &str, number: &str, title: &str, body: &str) -> Result<()>;
}

pub trait Hosts {
    fn host(
        &self,
        provider: GitProvider,
        workspace: &str,
        credential: Credential,
    ) -> Result<Box<dyn RepoHost>>;
    fn renew(&self, provider: GitProvider, renewal: &Renewal) -> Result<Grant>;
}

pub trait Credentials {
    fn get(&self, key: &str) -> Result<Option<Credential>>;
    fn set(&self, key: &str, credential: &Credential) -> Result<()>;
    fn delete(&self, key: &str) -> Result<()>;
}

pub fn credential_key(team: &TeamName, provider: GitProvider) -> String {
    format!("argus/{team}/{provider}")
}

pub struct ConnectGit<'a> {
    pub team: &'a TeamName,
    pub provider: GitProvider,
    pub workspace: &'a str,
    pub user: Option<&'a str>,
    pub token: &'a str,
    pub renewal: Option<Renewal>,
    pub base_branch: Option<&'a str>,
}

pub fn connect_git(
    store: &mut impl TeamStore,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
    cmd: ConnectGit<'_>,
) -> Result<Vec<TeamEvent>> {
    let (_, mut team) = open_team(store, cmd.team)?;
    let workspace = cmd.workspace.trim();
    let token = cmd.token.trim();
    if workspace.is_empty() {
        bail!("the {} workspace is empty", cmd.provider);
    }
    if token.is_empty() {
        bail!("the {} token is empty", cmd.provider);
    }
    let user = cmd.user.map(str::trim).filter(|u| !u.is_empty());
    let user = match cmd.provider {
        GitProvider::Bitbucket => {
            Some(user.context("Bitbucket API tokens need the Atlassian account email as the user")?)
        }
        GitProvider::GitHub => None,
        other => bail!("{other} is not supported yet; use github or bitbucket"),
    };
    let credential = Credential {
        user: user.map(str::to_owned),
        token: token.to_owned(),
        renewal: cmd.renewal,
    };
    hosts
        .host(cmd.provider, workspace, credential.clone())?
        .verify()?;
    let base_branch = match cmd.base_branch {
        Some(branch) => Branch::new(branch)?,
        None => match team.git() {
            Some(git) => git.base_branch.clone(),
            None => Branch::new(FALLBACK_BRANCH)?,
        },
    };
    let key = credential_key(cmd.team, cmd.provider);
    let previous = credentials.get(&key).ok().flatten();
    credentials.set(&key, &credential)?;
    team.connect_git(GitConnection {
        provider: cmd.provider,
        workspace: workspace.to_owned(),
        credential: Some(format!("{KEYRING}{key}")),
        base_branch,
    });
    if let Err(e) = store.save(&team) {
        let _ = match previous {
            Some(previous) => credentials.set(&key, &previous),
            None => credentials.delete(&key),
        };
        return Err(e);
    }
    Ok(team.take_events())
}

pub fn disconnect_git(
    store: &mut impl TeamStore,
    credentials: &impl Credentials,
    team: &TeamName,
) -> Result<Option<GitProvider>> {
    let (_, mut loaded) = open_team(store, team)?;
    let Some(git) = loaded.disconnect_git() else {
        return Ok(None);
    };
    store.save(&loaded)?;
    if let Some(key) = git.credential.as_deref().and_then(keyring_key) {
        credentials
            .delete(key)
            .with_context(|| format!("disconnected, but the {key} credential is still stored"))?;
    }
    Ok(Some(git.provider))
}

fn keyring_key(reference: &str) -> Option<&str> {
    reference.strip_prefix(KEYRING)
}

pub fn host_for(
    team: &Team,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
) -> Result<Box<dyn RepoHost>> {
    let git = team.git().with_context(|| {
        format!(
            "team {} has no git provider: argus git connect <github|bitbucket> <workspace>",
            team.name()
        )
    })?;
    let key = git
        .credential
        .as_deref()
        .and_then(keyring_key)
        .with_context(|| format!("team {} has no stored git credential", team.name()))?;
    let credential = credentials.get(key)?.with_context(|| {
        format!("no credential stored as {key}; connect the git provider again")
    })?;
    let credential = fresh(git.provider, key, credential, credentials, hosts)?;
    hosts.host(git.provider, &git.workspace, credential)
}

const RENEW_BEFORE_SECS: u64 = 600;

fn fresh(
    provider: GitProvider,
    key: &str,
    credential: Credential,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
) -> Result<Credential> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let Some(renewal) = credential
        .renewal
        .as_ref()
        .filter(|renewal| renewal.expires_at <= now + RENEW_BEFORE_SECS)
    else {
        return Ok(credential);
    };
    let error = match hosts.renew(provider, renewal) {
        Ok(grant) => {
            let renewed = Credential {
                user: credential.user,
                token: grant.token,
                renewal: grant.renewal,
            };
            credentials.set(key, &renewed)?;
            return Ok(renewed);
        }
        Err(error) => error,
    };
    // A renewal token works once: another Argus may have just used it and be storing the new one.
    for _ in 0..10 {
        if let Some(stored) = credentials.get(key)?
            && stored.token != credential.token
        {
            return Ok(stored);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if renewal.expires_at > now {
        return Ok(credential);
    }
    Err(error).with_context(|| {
        format!("the {provider} sign-in expired and was not renewed; sign in again")
    })
}

pub fn check_connection(
    store: &impl TeamStore,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
    team: &TeamName,
) -> Result<()> {
    let (_, loaded) = open_team(store, team)?;
    host_for(&loaded, credentials, hosts)?.verify()
}

fn same_url(a: &str, b: &str) -> bool {
    fn plain(url: &str) -> String {
        let url = url.trim().trim_end_matches('/');
        let url = url.strip_suffix(".git").unwrap_or(url);
        let Some((scheme, rest)) = url.split_once("://") else {
            return url.to_ascii_lowercase();
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        format!("{scheme}://{host}/{path}").to_ascii_lowercase()
    }
    plain(a) == plain(b)
}

pub fn remote_repositories(
    store: &impl TeamStore,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
    team: &TeamName,
) -> Result<Vec<Remote>> {
    let (_, loaded) = open_team(store, team)?;
    let mut repos = host_for(&loaded, credentials, hosts)?.list_repositories()?;
    repos.sort_by_key(|r| r.name.to_lowercase());
    Ok(repos
        .into_iter()
        .map(|repo| Remote {
            added: loaded.repositories().iter().any(|r| {
                r.name.as_str().eq_ignore_ascii_case(&repo.name)
                    || same_url(&r.url, &repo.clone_url)
            }),
            repo,
        })
        .collect())
}

pub fn add_remote_repository(
    store: &mut impl TeamStore,
    git: &impl Git,
    remote: &RemoteRepo,
    team: &TeamName,
    branch: Option<&str>,
) -> Result<AddedRepository> {
    add_repository(
        store,
        git,
        AddRepository {
            team,
            url: &remote.clone_url,
            name: Some(&remote.name),
            base_branch: branch.or(remote.default_branch.as_deref()),
        },
    )
}

pub fn find_remote(remotes: Vec<Remote>, name: &str) -> Result<RemoteRepo> {
    remotes
        .into_iter()
        .map(|r| r.repo)
        .find(|r| r.name.eq_ignore_ascii_case(name))
        .with_context(|| format!("the git provider has no repository named {name}"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use teams_domain::WorktreeTemplate;

    use super::*;
    use crate::fake::{FakeCredentials, FakeGit, FakeHosts, Memory};

    fn tekus() -> (Memory, TeamName) {
        let mut store = Memory::default();
        let name = TeamName::new("tekus").unwrap();
        store
            .create(
                &Team::create(name.clone(), WorktreeTemplate::default()),
                None,
            )
            .unwrap();
        (store, name)
    }

    fn bitbucket<'a>(team: &'a TeamName, token: &'a str) -> ConnectGit<'a> {
        ConnectGit {
            team,
            provider: GitProvider::Bitbucket,
            workspace: " tekusco ",
            user: Some("me@tekus.co"),
            token,
            renewal: None,
            base_branch: Some("develop"),
        }
    }

    fn remote(name: &str) -> RemoteRepo {
        RemoteRepo {
            name: name.into(),
            clone_url: format!("https://bitbucket.org/tekusco/{name}.git"),
            default_branch: Some("develop".into()),
        }
    }

    #[test]
    fn connecting_keeps_the_token_in_the_keyring_and_only_a_reference_in_the_team() {
        let (mut store, team) = tekus();
        let credentials = FakeCredentials::default();
        let hosts = FakeHosts::with_token("secret");
        let events =
            connect_git(&mut store, &credentials, &hosts, bitbucket(&team, "secret")).unwrap();
        assert!(matches!(
            events.last(),
            Some(TeamEvent::GitConnected { .. })
        ));
        let saved = store.load(&team).unwrap();
        let git = saved.git().unwrap();
        assert_eq!(git.workspace, "tekusco");
        assert_eq!(
            git.credential.as_deref(),
            Some("keyring:argus/tekus/bitbucket")
        );
        assert!(!format!("{saved:?}").contains("secret"));
        let stored = credentials.get("argus/tekus/bitbucket").unwrap().unwrap();
        assert_eq!(stored.user.as_deref(), Some("me@tekus.co"));
        assert_eq!(stored.token, "secret");
        assert!(!format!("{stored:?}").contains("secret"));
    }

    #[test]
    fn a_rejected_token_stores_nothing() {
        let (mut store, team) = tekus();
        let credentials = FakeCredentials::default();
        let hosts = FakeHosts::with_token("secret");
        let err = connect_git(&mut store, &credentials, &hosts, bitbucket(&team, "wrong"));
        assert!(err.is_err());
        assert!(store.load(&team).unwrap().git().is_none());
        assert!(credentials.map.borrow().is_empty());
    }

    #[test]
    fn bitbucket_needs_a_user_and_other_providers_are_not_supported() {
        let (mut store, team) = tekus();
        let credentials = FakeCredentials::default();
        let hosts = FakeHosts::with_token("secret");
        let mut cmd = bitbucket(&team, "secret");
        cmd.user = Some("  ");
        assert!(connect_git(&mut store, &credentials, &hosts, cmd).is_err());
        let mut cmd = bitbucket(&team, "secret");
        cmd.provider = GitProvider::GitLab;
        assert!(connect_git(&mut store, &credentials, &hosts, cmd).is_err());
    }

    #[test]
    fn a_sign_in_about_to_expire_is_renewed_and_stored() {
        let (mut store, team) = tekus();
        let credentials = FakeCredentials::default();
        let mut hosts = FakeHosts::with_token("old");
        let expiring = |token: &str, expires_at| {
            Some(Renewal {
                token: token.into(),
                expires_at,
            })
        };
        let mut cmd = bitbucket(&team, "old");
        cmd.renewal = expiring("r1", 1);
        connect_git(&mut store, &credentials, &hosts, cmd).unwrap();
        let error = check_connection(&store, &credentials, &hosts, &team).unwrap_err();
        assert!(format!("{error:#}").contains("sign in again"));

        hosts.token = "new".into();
        hosts.renews = Some("r1".into());
        check_connection(&store, &credentials, &hosts, &team).unwrap();
        let key = "argus/tekus/bitbucket";
        let stored = credentials.get(key).unwrap().unwrap();
        assert_eq!(stored.token, "new");
        assert_eq!(stored.user.as_deref(), Some("me@tekus.co"));
        assert_eq!(stored.renewal, expiring("r1-next", u64::MAX));
        assert!(!format!("{stored:?}").contains("r1"));

        hosts.renews = None;
        check_connection(&store, &credentials, &hosts, &team).unwrap();
    }

    #[test]
    fn a_failed_save_restores_the_previous_credential() {
        let (mut store, team) = tekus();
        let credentials = FakeCredentials::default();
        let hosts = FakeHosts::with_token("secret");
        connect_git(&mut store, &credentials, &hosts, bitbucket(&team, "secret")).unwrap();
        let hosts = FakeHosts::with_token("rotated");
        store.fail_save = true;
        assert!(
            connect_git(
                &mut store,
                &credentials,
                &hosts,
                bitbucket(&team, "rotated")
            )
            .is_err()
        );
        let stored = credentials.get("argus/tekus/bitbucket").unwrap().unwrap();
        assert_eq!(stored.token, "secret");
    }

    #[test]
    fn remote_repositories_are_sorted_and_marked_when_already_added() {
        let (mut store, team) = tekus();
        let credentials = FakeCredentials::default();
        let mut hosts = FakeHosts::with_token("secret");
        hosts.repos = vec![remote("ark_kiosk"), remote("Ark_db"), remote("ark_iac")];
        connect_git(&mut store, &credentials, &hosts, bitbucket(&team, "secret")).unwrap();
        let git = FakeGit::default();
        let mut added = remote("renamed");
        added.clone_url = "https://me@bitbucket.org/tekusco/ark_iac.git".into();
        add_remote_repository(&mut store, &git, &added, &team, None).unwrap();
        let remotes = remote_repositories(&store, &credentials, &hosts, &team).unwrap();
        let names: Vec<_> = remotes
            .iter()
            .map(|r| (r.repo.name.as_str(), r.added))
            .collect();
        assert_eq!(
            names,
            [("Ark_db", false), ("ark_iac", true), ("ark_kiosk", false)]
        );
    }

    #[test]
    fn adding_a_remote_clones_its_default_branch_unless_one_is_given() {
        let (mut store, team) = tekus();
        let git = FakeGit::default();
        let added =
            add_remote_repository(&mut store, &git, &remote("ark_db"), &team, None).unwrap();
        assert_eq!(added.repository.base_branch.as_str(), "develop");
        assert_eq!(
            added.path,
            PathBuf::from("/home/.argus/teams/tekus/repositories/ark_db")
        );
        let other =
            add_remote_repository(&mut store, &git, &remote("ark_iac"), &team, Some("master"))
                .unwrap();
        assert_eq!(other.repository.base_branch.as_str(), "master");
    }

    #[test]
    fn listing_without_a_connection_or_credential_explains_what_to_do() {
        let (mut store, team) = tekus();
        let credentials = FakeCredentials::default();
        let hosts = FakeHosts::with_token("secret");
        let err = remote_repositories(&store, &credentials, &hosts, &team).unwrap_err();
        assert!(err.to_string().contains("argus git connect"), "{err}");
        connect_git(&mut store, &credentials, &hosts, bitbucket(&team, "secret")).unwrap();
        credentials.map.borrow_mut().clear();
        let err = remote_repositories(&store, &credentials, &hosts, &team).unwrap_err();
        assert!(
            err.to_string().contains("connect the git provider again"),
            "{err}"
        );
    }

    #[test]
    fn disconnecting_forgets_the_connection_and_the_credential() {
        let (mut store, team) = tekus();
        let credentials = FakeCredentials::default();
        let hosts = FakeHosts::with_token("secret");
        connect_git(&mut store, &credentials, &hosts, bitbucket(&team, "secret")).unwrap();
        assert_eq!(
            disconnect_git(&mut store, &credentials, &team).unwrap(),
            Some(GitProvider::Bitbucket)
        );
        assert!(store.load(&team).unwrap().git().is_none());
        assert!(credentials.map.borrow().is_empty());
        assert_eq!(
            disconnect_git(&mut store, &credentials, &team).unwrap(),
            None
        );
    }

    #[test]
    fn urls_match_regardless_of_user_suffix_and_case() {
        assert!(same_url(
            "https://me@bitbucket.org/tekusco/Ark_DB.git",
            "https://bitbucket.org/tekusco/ark_db/"
        ));
        assert!(!same_url(
            "https://bitbucket.org/tekusco/ark_db",
            "https://bitbucket.org/tekusco/ark_iac"
        ));
    }
}
