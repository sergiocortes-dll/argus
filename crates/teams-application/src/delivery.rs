use std::path::Path;

use anyhow::{Context, Result, bail};
use teams_domain::{Branch, RepoName, TeamName};

use crate::providers::host_for;
use crate::work::{open_team, repo_name_from_url, worktree_dir};
use crate::{Credentials, Git, Hosts, TeamStore};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub id: String,
    pub title: String,
    pub body: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewComment {
    pub id: String,
    pub author: String,
    pub path: Option<String>,
    pub line: Option<u64>,
    pub body: String,
    // Written by someone who may change the repository.
    pub member: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullState {
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullStatus {
    pub state: PullState,
    pub head: String,
    // Changes when somebody writes, pushes or edits.
    pub stamp: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Running,
    Passed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    // The end of its output, when it failed and the host gives it.
    pub output: String,
}

// The pull request of a team repository, to look at it again and again.
pub struct Watched {
    host: Box<dyn crate::RepoHost>,
    slug: String,
    number: String,
}

pub fn watch(
    store: &impl TeamStore,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
    team: &TeamName,
    repo: &str,
    number: &str,
) -> Result<Watched> {
    let (_, loaded) = open_team(store, team)?;
    let repository = loaded
        .repositories()
        .iter()
        .find(|r| r.name.as_str() == repo)
        .with_context(|| format!("team {team} has no repository {repo}"))?;
    Ok(Watched {
        host: host_for(&loaded, credentials, hosts)?,
        slug: repo_name_from_url(&repository.url)
            .unwrap_or(repo)
            .to_string(),
        number: number.to_string(),
    })
}

impl Watched {
    pub fn status(&self) -> Result<PullStatus> {
        self.host.pull_status(&self.slug, &self.number)
    }

    pub fn comments(&self) -> Result<Vec<ReviewComment>> {
        let mut comments = self.host.review_comments(&self.slug, &self.number)?;
        comments.retain(|c| !c.body.contains(REPLY_MARK));
        Ok(comments)
    }

    pub fn checks(&self, head: &str) -> Result<Vec<Check>> {
        self.host.checks(&self.slug, head)
    }

    pub fn reply(&self, to: &ReviewComment, body: &str) -> Result<()> {
        // Nobody is called by name on behalf of an agent.
        let body = body.trim().replace('@', "@\u{200b}");
        let body = format!("{body}\n\n{REPLY_MARK}");
        self.host.reply(&self.slug, &self.number, to, &body)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequest {
    pub repo: String,
    pub title: String,
    pub body: String,
    pub source: String,
    pub target: String,
}

pub fn fetch_issue(
    store: &impl TeamStore,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
    team: &TeamName,
    repo: &str,
    id: &str,
) -> Result<Issue> {
    let (_, loaded) = open_team(store, team)?;
    let repository = loaded
        .repositories()
        .iter()
        .find(|r| r.name.as_str() == repo)
        .with_context(|| format!("team {team} has no repository {repo}"))?;
    let slug = repo_name_from_url(&repository.url).unwrap_or(repo);
    let id = id.trim().trim_start_matches('#');
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        bail!("{id:?} is not an issue number");
    }
    host_for(&loaded, credentials, hosts)?.issue(slug, id)
}

pub struct Deliver<'a> {
    pub team: &'a TeamName,
    pub dir: &'a Path,
    pub title: &'a str,
    pub body: &'a str,
    // Title and description of everything the branch does, for a pull request that is already open.
    pub whole: Option<(&'a str, &'a str)>,
}

#[derive(Debug)]
pub struct Delivered {
    pub repo: RepoName,
    pub branch: Branch,
    pub committed: bool,
    pub opened: bool,
    pub url: String,
    pub comment: Comment,
    pub description: Description,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Description {
    NotNeeded,
    Updated,
    // A person changed it, so it is left as it is.
    Edited,
    Failed(String),
}

#[derive(Debug)]
pub enum Comment {
    NotNeeded,
    Posted,
    Failed(String),
}

pub fn pull_request_number(url: &str) -> Option<&str> {
    url.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

pub fn fetch_review(
    store: &impl TeamStore,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
    team: &TeamName,
    repo: &str,
    number: &str,
) -> Result<Vec<ReviewComment>> {
    let number = number.trim().trim_start_matches('#');
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit()) {
        bail!("{number:?} is not a pull request number");
    }
    watch(store, credentials, hosts, team, repo, number)?.comments()
}

pub const REPLY_MARK: &str = "<!-- argus -->";

const WRITTEN: &str = "<!-- argus:";

fn plain(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fingerprint(title: &str, body: &str) -> String {
    let text = format!("{}\n{}", plain(title), plain(body));
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

fn signed(title: &str, body: &str) -> String {
    let body = body.trim();
    format!("{body}\n\n{WRITTEN}{} -->", fingerprint(title, body))
}

// Whether the pull request still says what Argus wrote. Before the mark existed, that was the text of a commit.
fn is_ours(title: &str, body: &str, commits: &[String]) -> bool {
    match body.rsplit_once(WRITTEN) {
        Some((text, mark)) => {
            mark.trim().trim_end_matches("-->").trim() == fingerprint(title, text)
        }
        None => {
            let text = plain(&format!("{title} {body}"));
            commits.iter().any(|commit| plain(commit) == text)
        }
    }
}

fn describe(
    host: &dyn crate::RepoHost,
    slug: &str,
    url: &str,
    (title, body): (&str, &str),
    commits: &[String],
) -> Result<Description> {
    let number = pull_request_number(url).context("the pull request has no number")?;
    let (old_title, old_body) = host.pull_request(slug, number)?;
    if !is_ours(&old_title, &old_body, commits) {
        return Ok(Description::Edited);
    }
    host.update_pull_request(slug, number, title, &signed(title, body))?;
    Ok(Description::Updated)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

pub fn deliver(
    store: &impl TeamStore,
    git: &impl Git,
    credentials: &impl Credentials,
    hosts: &impl Hosts,
    cmd: Deliver<'_>,
) -> Result<Delivered> {
    let title = cmd.title.trim();
    if title.is_empty() {
        bail!("a delivery needs a title for the commit and the pull request");
    }
    let (root, team) = open_team(store, cmd.team)?;
    let worktree = team
        .worktrees()
        .iter()
        .find(|w| same_dir(&worktree_dir(&root, &w.path), cmd.dir))
        .with_context(|| {
            format!(
                "{} is not a worktree of team {}; deliver works only from a task worktree",
                cmd.dir.display(),
                cmd.team
            )
        })?;
    let repository = team
        .repositories()
        .iter()
        .find(|r| r.name == worktree.repo)
        .with_context(|| format!("team {} has no repository {}", cmd.team, worktree.repo))?;
    if worktree.branch == repository.base_branch {
        bail!(
            "the worktree is on the base branch {}; deliver pushes only task branches",
            worktree.branch
        );
    }
    let host = host_for(&team, credentials, hosts)?;
    let committed = git.has_changes(cmd.dir)?;
    if committed {
        git.commit_all(cmd.dir, title, cmd.body.trim())?;
    }
    if git.commits_ahead(cmd.dir, &repository.base_branch)? == 0 {
        bail!(
            "nothing to deliver: no changes and no commits ahead of {}",
            repository.base_branch
        );
    }
    let slug = repo_name_from_url(&repository.url)
        .unwrap_or(repository.name.as_str())
        .to_string();
    let existing = host.find_pull_request(&slug, worktree.branch.as_str())?;
    let news = existing.is_some()
        && (committed || git.commits_ahead(cmd.dir, &worktree.branch).unwrap_or(1) > 0);
    git.push(cmd.dir, &worktree.branch)?;
    let mut comment = Comment::NotNeeded;
    let mut description = Description::NotNeeded;
    let (url, opened) = match existing {
        Some(url) => {
            if news {
                let text = format!("**{title}**\n\n{}", cmd.body.trim());
                let text = format!("{}\n\n{REPLY_MARK}", text.trim());
                comment = match pull_request_number(&url)
                    .context("the pull request has no number")
                    .and_then(|number| host.comment(&slug, number, &text))
                {
                    Ok(()) => Comment::Posted,
                    Err(error) => Comment::Failed(format!("{error:#}")),
                };
            }
            if let Some(whole) = cmd.whole.filter(|(title, _)| !title.trim().is_empty()) {
                description = git
                    .branch_commits(cmd.dir, &repository.base_branch)
                    .and_then(|commits| describe(&*host, &slug, &url, whole, &commits))
                    .unwrap_or_else(|error| Description::Failed(format!("{error:#}")));
            }
            (url, false)
        }
        None => (
            host.open_pull_request(&PullRequest {
                repo: slug,
                title: title.to_string(),
                body: signed(title, cmd.body),
                source: worktree.branch.to_string(),
                target: repository.base_branch.to_string(),
            })?,
            true,
        ),
    };
    Ok(Delivered {
        repo: worktree.repo.clone(),
        branch: worktree.branch.clone(),
        committed,
        opened,
        url,
        comment,
        description,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use teams_domain::{GitProvider, Team, WorktreeTemplate};

    use super::*;
    use crate::fake::{FakeCredentials, FakeGit, FakeHosts, Memory};
    use crate::{
        AddRepository, ConnectGit, CreateWorktree, OpenTask, add_repository, connect_git,
        create_worktree, open_task,
    };

    fn team_with_worktree() -> (
        Memory,
        FakeGit,
        FakeCredentials,
        FakeHosts,
        TeamName,
        PathBuf,
    ) {
        let mut store = Memory::default();
        let name = TeamName::new("tekus").unwrap();
        let template = WorktreeTemplate::new("worktrees/{repo}/{task}").unwrap();
        store.teams.insert(
            name.clone(),
            (PathBuf::from("/t"), Team::create(name.clone(), template)),
        );
        let git = FakeGit::default();
        let credentials = FakeCredentials::default();
        let hosts = FakeHosts::with_token("secret");
        connect_git(
            &mut store,
            &credentials,
            &hosts,
            ConnectGit {
                team: &name,
                provider: GitProvider::GitHub,
                workspace: "acme",
                user: None,
                token: "secret",
                renewal: None,
                base_branch: Some("develop"),
            },
        )
        .unwrap();
        add_repository(
            &mut store,
            &git,
            AddRepository {
                team: &name,
                url: "https://github.com/acme/api-server.git",
                name: Some("api"),
                base_branch: None,
            },
        )
        .unwrap();
        open_task(
            &mut store,
            OpenTask {
                team: &name,
                id: "TSK-1",
                title: "Login",
                kind: "feature",
                sprint: None,
            },
        )
        .unwrap();
        let created = create_worktree(
            &mut store,
            &git,
            CreateWorktree {
                team: &name,
                task: "TSK-1",
                repo: "api",
                branch: Some("feature/TSK-1"),
            },
        )
        .unwrap();
        (store, git, credentials, hosts, name, created.path)
    }

    #[test]
    fn delivery_commits_pushes_and_opens_a_pull_request() {
        let (store, git, credentials, hosts, team, dir) = team_with_worktree();
        git.repos.borrow_mut().insert(dir.clone(), "dirty".into());
        let cmd = Deliver {
            team: &team,
            dir: &dir,
            title: "TSK-1: login",
            body: "done",
            whole: None,
        };
        let delivered = deliver(&store, &git, &credentials, &hosts, cmd).unwrap();
        assert!(delivered.committed && delivered.opened);
        assert!(matches!(delivered.comment, Comment::NotNeeded));
        assert_eq!(
            delivered.url,
            "https://host/api-server/pull/feature/TSK-1->main"
        );
        let log = git.log.borrow();
        assert!(
            log.iter()
                .any(|l| l.ends_with("TSK-1: login") && l.starts_with("commit "))
        );
        assert_eq!(
            log.last().unwrap(),
            &format!("push {} feature/TSK-1", dir.display())
        );
    }

    #[test]
    fn delivery_refuses_what_it_should_not_push() {
        let (store, git, credentials, hosts, team, dir) = team_with_worktree();
        let nothing = deliver(
            &store,
            &git,
            &credentials,
            &hosts,
            Deliver {
                team: &team,
                dir: &dir,
                title: "t",
                body: "",
                whole: None,
            },
        );
        assert!(format!("{:#}", nothing.unwrap_err()).contains("nothing to deliver"));
        let elsewhere = Deliver {
            team: &team,
            dir: Path::new("/t/repositories/api"),
            title: "t",
            body: "",
            whole: None,
        };
        assert!(
            format!(
                "{:#}",
                deliver(&store, &git, &credentials, &hosts, elsewhere).unwrap_err()
            )
            .contains("not a worktree")
        );
        let untitled = Deliver {
            team: &team,
            dir: &dir,
            title: " ",
            body: "",
            whole: None,
        };
        assert!(deliver(&store, &git, &credentials, &hosts, untitled).is_err());
        assert!(!git.log.borrow().iter().any(|l| l.starts_with("push")));
    }

    #[test]
    fn a_second_delivery_reuses_the_open_pull_request() {
        let (store, git, credentials, mut hosts, team, dir) = team_with_worktree();
        hosts.open_pr = Some("https://host/api-server/pull/4".into());
        git.repos.borrow_mut().insert(dir.clone(), "dirty".into());
        let cmd = Deliver {
            team: &team,
            dir: &dir,
            title: "fix review",
            body: "Rounds totals.",
            whole: None,
        };
        let delivered = deliver(&store, &git, &credentials, &hosts, cmd).unwrap();
        assert!(!delivered.opened);
        assert_eq!(delivered.url, "https://host/api-server/pull/4");
        assert!(git.log.borrow().last().unwrap().starts_with("push "));
        assert!(matches!(delivered.comment, Comment::Posted));
        assert_eq!(
            hosts.replies.lock().unwrap().as_slice(),
            [(
                "pull request 4".to_string(),
                format!("**fix review**\n\nRounds totals.\n\n{REPLY_MARK}")
            )]
        );
    }

    #[test]
    fn the_open_pull_request_describes_the_whole_branch() {
        let (store, git, credentials, mut hosts, team, dir) = team_with_worktree();
        hosts.open_pr = Some("https://host/api-server/pull/4".into());
        let again = |title: &str| {
            git.repos.borrow_mut().insert(dir.clone(), "dirty".into());
            let cmd = Deliver {
                team: &team,
                dir: &dir,
                title: "fix",
                body: "Small.",
                whole: Some((title, "All of it.")),
            };
            let delivered = deliver(&store, &git, &credentials, &hosts, cmd).unwrap();
            delivered.description
        };
        let text = || hosts.text.lock().unwrap().clone();
        *hosts.text.lock().unwrap() = ("TSK-1: login".into(), "Adds login.\r\n".into());
        assert_eq!(again("Login and tips"), Description::Updated);
        assert_eq!(text().0, "Login and tips");
        assert!(text().1.starts_with("All of it.\n\n<!-- argus:"));
        assert_eq!(again("Login, tips and totals"), Description::Updated);
        assert_eq!(again(""), Description::NotNeeded);
        hosts
            .text
            .lock()
            .unwrap()
            .1
            .insert_str(0, "Ask Ana first. ");
        assert_eq!(again("Other"), Description::Edited);
        assert_eq!(text().0, "Login, tips and totals");
        *hosts.text.lock().unwrap() = ("Mine".into(), "By hand.".into());
        assert_eq!(again("Other"), Description::Edited);
    }

    #[test]
    fn replies_carry_the_mark() {
        let (store, _, credentials, hosts, team, _) = team_with_worktree();
        let pull = watch(&store, &credentials, &hosts, &team, "api", "4").unwrap();
        let comments = pull.comments().unwrap();
        pull.reply(&comments[0], "Ask @ana.").unwrap();
        let replies = hosts.replies.lock().unwrap();
        assert_eq!(replies[0].0, "inline-1");
        assert_eq!(replies[0].1, format!("Ask @\u{200b}ana.\n\n{REPLY_MARK}"));
    }

    #[test]
    fn review_comments_and_numbers() {
        let (store, _, credentials, mut hosts, team, _) = team_with_worktree();
        hosts.comments.push(ReviewComment {
            id: "issue-2".into(),
            author: "sergio".into(),
            path: None,
            line: None,
            body: format!("Addressed.\n\n{REPLY_MARK}"),
            member: true,
        });
        let comments = fetch_review(&store, &credentials, &hosts, &team, "api", "4").unwrap();
        assert_eq!(
            comments.len(),
            1,
            "Argus's own replies are not review comments"
        );
        assert_eq!(comments[0].body, "rename this");
        assert!(fetch_review(&store, &credentials, &hosts, &team, "api", "x").is_err());
        assert_eq!(
            pull_request_number("https://github.com/a/b/pull/12"),
            Some("12")
        );
        assert_eq!(
            pull_request_number("https://bitbucket.org/a/b/pull-requests/9/"),
            Some("9")
        );
        assert_eq!(pull_request_number("https://x/y"), None);
    }

    #[test]
    fn issues_come_from_the_team_repository() {
        let (store, _, credentials, hosts, team, _) = team_with_worktree();
        let issue = fetch_issue(&store, &credentials, &hosts, &team, "api", "#7").unwrap();
        assert_eq!(issue.title, "issue 7 of api-server");
        assert!(fetch_issue(&store, &credentials, &hosts, &team, "api", "7; rm").is_err());
        assert!(fetch_issue(&store, &credentials, &hosts, &team, "nope", "7").is_err());
    }
}
