use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use teams_application::{
    Check, CheckState, Credential, Grant, Hosts, Issue, PullRequest, PullState, PullStatus,
    RemoteRepo, Renewal, RepoHost, ReviewComment,
};
use teams_domain::GitProvider;

use crate::GitHubLogin;
use crate::http::{Auth, Http, Response, check_workspace, same_origin, strip_userinfo};

const BITBUCKET_API: &str = "https://api.bitbucket.org/2.0";
const GITHUB_API: &str = "https://api.github.com";
const MAX_PAGES: usize = 50;

#[derive(Clone)]
pub struct HttpHosts {
    bitbucket: String,
    github: String,
    github_web: String,
    github_app: String,
}

impl Default for HttpHosts {
    fn default() -> Self {
        Self {
            github_web: "https://github.com".to_owned(),
            ..Self::with_urls(BITBUCKET_API, GITHUB_API)
        }
    }
}

impl HttpHosts {
    pub fn with_urls(bitbucket: &str, github: &str) -> Self {
        Self {
            bitbucket: bitbucket.trim_end_matches('/').to_owned(),
            github: github.trim_end_matches('/').to_owned(),
            github_web: github.trim_end_matches('/').to_owned(),
            github_app: String::new(),
        }
    }

    pub fn with_github_app(self, client_id: &str) -> Self {
        Self {
            github_app: client_id.to_owned(),
            ..self
        }
    }
}

impl Hosts for HttpHosts {
    fn renew(&self, provider: GitProvider, renewal: &Renewal) -> Result<Grant> {
        if provider != GitProvider::GitHub {
            bail!("{provider} sign-ins cannot be renewed");
        }
        GitHubLogin::with_urls(&self.github_app, &self.github_web, &self.github).renew(renewal)
    }

    fn host(
        &self,
        provider: GitProvider,
        workspace: &str,
        credential: Credential,
    ) -> Result<Box<dyn RepoHost>> {
        check_workspace(workspace)?;
        let workspace = workspace.to_owned();
        match provider {
            GitProvider::Bitbucket => Ok(Box::new(Bitbucket {
                http: Http::new(),
                api: self.bitbucket.clone(),
                workspace,
                user: credential
                    .user
                    .context("Bitbucket needs the Atlassian account email")?,
                token: credential.token,
            })),
            GitProvider::GitHub => Ok(Box::new(GitHub {
                http: Http::new(),
                api: self.github.clone(),
                workspace,
                token: credential.token,
            })),
            other => bail!("{other} is not supported yet; use github or bitbucket"),
        }
    }
}

struct Bitbucket {
    http: Http,
    api: String,
    workspace: String,
    user: String,
    token: String,
}

#[derive(Deserialize)]
struct BitbucketPage {
    values: Vec<BitbucketRepo>,
    next: Option<String>,
}

#[derive(Deserialize)]
struct BitbucketRepo {
    slug: String,
    mainbranch: Option<BitbucketBranch>,
    #[serde(default)]
    links: BitbucketLinks,
}

#[derive(Deserialize)]
struct BitbucketBranch {
    name: String,
}

#[derive(Deserialize, Default)]
struct BitbucketLinks {
    #[serde(default)]
    clone: Vec<BitbucketClone>,
}

#[derive(Deserialize)]
struct BitbucketClone {
    name: String,
    href: String,
}

impl Bitbucket {
    fn get(&self, url: &str) -> Result<Response> {
        let response = self
            .http
            .get(url, &Auth::Basic(&self.user, &self.token), &[])?;
        match response.status {
            200..=299 => Ok(response),
            401 => bail!("Bitbucket rejected the email or API token (401)"),
            403 => bail!(
                "the API token cannot read repositories of workspace {} (403); it needs the read:repository:bitbucket scope",
                self.workspace
            ),
            404 => bail!("Bitbucket has no workspace {} (404)", self.workspace),
            status => bail!("Bitbucket answered {status}"),
        }
    }

    fn first_page(&self, pagelen: u32) -> String {
        format!(
            "{}/repositories/{}?pagelen={pagelen}&sort=slug&fields=next,values.slug,values.mainbranch.name,values.links.clone",
            self.api, self.workspace
        )
    }
}

impl Bitbucket {
    fn pull_request_url(&self, repo: &str, n: &str) -> Result<String> {
        Ok(format!(
            "{}/repositories/{}/{}/pullrequests/{}",
            self.api,
            self.workspace,
            slug(repo)?,
            number(n)?
        ))
    }

    fn read_pull_request(&self, repo: &str, n: &str) -> Result<Value> {
        let body = self.get(&self.pull_request_url(repo, n)?)?.body;
        serde_json::from_str(&body).context("unexpected Bitbucket answer")
    }

    fn post_comment(&self, repo: &str, n: &str, request: &Value) -> Result<()> {
        let url = format!(
            "{}/repositories/{}/{}/pullrequests/{}/comments",
            self.api,
            self.workspace,
            slug(repo)?,
            number(n)?
        );
        let auth = Auth::Basic(&self.user, &self.token);
        match self
            .http
            .send_json("POST", &url, &auth, &[], request)?
            .status
        {
            200..=299 => Ok(()),
            401 => bail!("Bitbucket rejected the email or API token (401)"),
            403 => bail!(
                "the API token cannot comment on pull requests (403); it needs the write:pullrequest:bitbucket scope"
            ),
            status => bail!("Bitbucket refused the comment ({status})"),
        }
    }
}

impl RepoHost for Bitbucket {
    fn verify(&self) -> Result<()> {
        self.get(&self.first_page(1)).map(drop)
    }

    fn find_pull_request(&self, repo: &str, source: &str) -> Result<Option<String>> {
        let filter = format!("source.branch.name=\"{source}\" AND state=\"OPEN\"");
        let url = format!(
            "{}/repositories/{}/{}/pullrequests?q={}",
            self.api,
            self.workspace,
            slug(repo)?,
            crate::http::form_encode(&filter)
        );
        let page: Value =
            serde_json::from_str(&self.get(&url)?.body).context("unexpected Bitbucket answer")?;
        Ok(page["values"][0]["links"]["html"]["href"]
            .as_str()
            .map(str::to_owned))
    }

    fn review_comments(&self, repo: &str, n: &str) -> Result<Vec<ReviewComment>> {
        let mut next = Some(format!(
            "{}/comments?pagelen=100",
            self.pull_request_url(repo, n)?
        ));
        let mut found = Vec::new();
        while let Some(url) = next.take() {
            if !same_origin(&self.api, &url) {
                bail!("Bitbucket sent a next page on another host");
            }
            let page: Value = serde_json::from_str(&self.get(&url)?.body)
                .context("unexpected Bitbucket answer")?;
            let open = |c: &&Value| c["deleted"] != true && c["resolution"].is_null();
            found.extend(list(&page["values"]).filter(open).filter_map(|c| {
                comment(
                    c["id"].to_string(),
                    &c["user"]["display_name"],
                    &c["inline"]["path"],
                    &c["inline"]["to"],
                    &c["content"]["raw"],
                )
            }));
            next = page["next"].as_str().map(str::to_string);
        }
        if !found.is_empty() {
            // Only people of the workspace can write in a private repository.
            let url = format!(
                "{}/repositories/{}/{}",
                self.api,
                self.workspace,
                slug(repo)?
            );
            let repository: Value = serde_json::from_str(&self.get(&url)?.body)
                .context("unexpected Bitbucket answer")?;
            for comment in &mut found {
                comment.member = repository["is_private"] == true;
            }
        }
        Ok(found)
    }

    fn pull_status(&self, repo: &str, n: &str) -> Result<PullStatus> {
        let pull = self.read_pull_request(repo, n)?;
        Ok(PullStatus {
            state: match pull["state"].as_str() {
                Some("OPEN") => PullState::Open,
                Some("MERGED") => PullState::Merged,
                _ => PullState::Closed,
            },
            head: text(&pull["source"]["commit"]["hash"]),
            stamp: format!("{} {}", text(&pull["updated_on"]), pull["comment_count"]),
        })
    }

    fn checks(&self, repo: &str, head: &str) -> Result<Vec<Check>> {
        let url = format!(
            "{}/repositories/{}/{}/commit/{}/statuses?pagelen=100",
            self.api,
            self.workspace,
            slug(repo)?,
            commit_id(head)?
        );
        let page: Value =
            serde_json::from_str(&self.get(&url)?.body).context("unexpected Bitbucket answer")?;
        let found = list(&page["values"]).map(|status| Check {
            name: text(&status["name"]),
            state: match status["state"].as_str() {
                Some("SUCCESSFUL") => CheckState::Passed,
                Some("INPROGRESS") => CheckState::Running,
                _ => CheckState::Failed,
            },
            output: text(&status["description"]),
        });
        Ok(found.collect())
    }

    fn reply(&self, repo: &str, n: &str, to: &ReviewComment, body: &str) -> Result<()> {
        let parent: u64 = to
            .id
            .parse()
            .with_context(|| format!("{:?} is not a Bitbucket comment id", to.id))?;
        self.post_comment(
            repo,
            n,
            &json!({"content": {"raw": body}, "parent": {"id": parent}}),
        )
    }

    fn comment(&self, repo: &str, n: &str, body: &str) -> Result<()> {
        self.post_comment(repo, n, &json!({"content": {"raw": body}}))
    }

    fn pull_request(&self, repo: &str, n: &str) -> Result<(String, String)> {
        let answer = self.read_pull_request(repo, n)?;
        Ok((text(&answer["title"]), text(&answer["description"])))
    }

    fn update_pull_request(&self, repo: &str, n: &str, title: &str, body: &str) -> Result<()> {
        // Bitbucket replaces the reviewers too, so they go back as they were.
        let reviewers: Vec<Value> = self.read_pull_request(repo, n)?["reviewers"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|reviewer| json!({"uuid": reviewer["uuid"]}))
            .collect();
        let url = self.pull_request_url(repo, n)?;
        let auth = Auth::Basic(&self.user, &self.token);
        let request = json!({"title": title, "description": body, "reviewers": reviewers});
        match self
            .http
            .send_json("PUT", &url, &auth, &[], &request)?
            .status
        {
            200..=299 => Ok(()),
            status => bail!("Bitbucket refused the new description ({status})"),
        }
    }

    fn issue(&self, repo: &str, id: &str) -> Result<Issue> {
        let url = format!(
            "{}/repositories/{}/{}/issues/{id}",
            self.api,
            self.workspace,
            slug(repo)?
        );
        let response = self.get(&url)?;
        let issue: Value =
            serde_json::from_str(&response.body).context("unexpected Bitbucket answer")?;
        Ok(Issue {
            id: id.to_owned(),
            title: text(&issue["title"]),
            body: text(&issue["content"]["raw"]),
            url: text(&issue["links"]["html"]["href"]),
        })
    }

    fn open_pull_request(&self, pr: &PullRequest) -> Result<String> {
        let url = format!(
            "{}/repositories/{}/{}/pullrequests",
            self.api,
            self.workspace,
            slug(&pr.repo)?
        );
        let body = json!({
            "title": pr.title,
            "description": pr.body,
            "source": {"branch": {"name": pr.source}},
            "destination": {"branch": {"name": pr.target}},
        });
        let response = self.http.send_json(
            "POST",
            &url,
            &Auth::Basic(&self.user, &self.token),
            &[],
            &body,
        )?;
        let answer: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
        match response.status {
            200..=299 => Ok(text(&answer["links"]["html"]["href"])),
            401 => bail!("Bitbucket rejected the email or API token (401)"),
            403 => bail!(
                "the API token cannot open pull requests (403); it needs the write:pullrequest:bitbucket scope"
            ),
            status => bail!(
                "Bitbucket refused the pull request ({status}): {}",
                text(&answer["error"]["message"])
            ),
        }
    }

    fn list_repositories(&self) -> Result<Vec<RemoteRepo>> {
        let mut repos = Vec::new();
        let mut url = Some(self.first_page(100));
        for _ in 0..MAX_PAGES {
            let Some(next) = url.take() else { break };
            if !same_origin(&self.api, &next) {
                bail!("Bitbucket sent a next page outside its API: {next}");
            }
            let page: BitbucketPage = serde_json::from_str(&self.get(&next)?.body)
                .context("unexpected Bitbucket answer")?;
            repos.extend(page.values.into_iter().map(|r| {
                let clone_url = r
                    .links
                    .clone
                    .iter()
                    .find(|c| c.name == "https")
                    .map(|c| strip_userinfo(&c.href))
                    .unwrap_or_else(|| {
                        format!("https://bitbucket.org/{}/{}.git", self.workspace, r.slug)
                    });
                RemoteRepo {
                    name: r.slug,
                    clone_url,
                    default_branch: r.mainbranch.map(|b| b.name),
                }
            }));
            url = page.next;
        }
        Ok(repos)
    }
}

struct GitHub {
    http: Http,
    api: String,
    workspace: String,
    token: String,
}

#[derive(Deserialize)]
struct GitHubRepo {
    name: String,
    clone_url: String,
    default_branch: Option<String>,
    owner: GitHubOwner,
}

#[derive(Deserialize)]
struct GitHubOwner {
    login: String,
}

const GITHUB_HEADERS: [(&str, &str); 2] = [
    ("Accept", "application/vnd.github+json"),
    ("X-GitHub-Api-Version", "2022-11-28"),
];

impl GitHub {
    fn get(&self, url: &str) -> Result<Response> {
        let response = self
            .http
            .get(url, &Auth::Bearer(&self.token), &GITHUB_HEADERS)?;
        match response.status {
            200..=299 => Ok(response),
            401 => bail!("GitHub rejected the token (401)"),
            403 => bail!(
                "GitHub refused the request (403); check the token's permissions or rate limit"
            ),
            status => bail!("GitHub answered {status}"),
        }
    }
}

fn slug(repo: &str) -> Result<&str> {
    let valid = !repo.is_empty()
        && repo.chars().any(|c| c != '.')
        && repo
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !valid {
        bail!("{repo:?} is not a valid repository name");
    }
    Ok(repo)
}

fn number(n: &str) -> Result<&str> {
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
        bail!("{n:?} is not a pull request number");
    }
    Ok(n)
}

fn comment(
    id: String,
    author: &Value,
    path: &Value,
    line: &Value,
    body: &Value,
) -> Option<ReviewComment> {
    let body = text(body);
    (!body.trim().is_empty()).then(|| ReviewComment {
        id,
        author: text(author),
        path: path.as_str().map(str::to_owned),
        line: line.as_u64(),
        body,
        member: false,
    })
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn commit_id(head: &str) -> Result<&str> {
    if head.is_empty() || !head.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("{head:?} is not a commit");
    }
    Ok(head)
}

fn tail(text: &str, length: usize) -> String {
    let skip = text.chars().count().saturating_sub(length);
    text.chars().skip(skip).collect()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn next_link(header: Option<&str>) -> Option<String> {
    header?.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params
            .split(';')
            .any(|p| p.trim() == "rel=\"next\"")
            .then(|| {
                url.trim()
                    .trim_start_matches('<')
                    .trim_end_matches('>')
                    .to_owned()
            })
    })
}

impl GitHub {
    fn pull_request_url(&self, repo: &str, n: &str) -> Result<String> {
        Ok(format!(
            "{}/repos/{}/{}/pulls/{}",
            self.api,
            self.workspace,
            slug(repo)?,
            number(n)?
        ))
    }

    fn json(&self, url: &str) -> Result<Value> {
        serde_json::from_str(&self.get(url)?.body).context("unexpected GitHub answer")
    }

    fn pages(&self, url: &str) -> Result<Vec<Value>> {
        let mut found = Vec::new();
        let mut next = Some(url.to_string());
        while let Some(url) = next.take() {
            if !same_origin(&self.api, &url) {
                bail!("GitHub sent a next page on another host");
            }
            let page = self.get(&url)?;
            let items: Vec<Value> =
                serde_json::from_str(&page.body).context("unexpected GitHub answer")?;
            found.extend(items);
            next = next_link(page.link.as_deref());
        }
        Ok(found)
    }

    // The log of the job when the token may read it, or what the check says of itself.
    fn failure(&self, base: &str, run: &Value) -> String {
        let log = self.get(&format!("{base}/actions/jobs/{}/logs", run["id"]));
        let text = match log {
            Ok(log) => log.body,
            Err(_) => {
                let output = &run["output"];
                let parts = [&output["title"], &output["summary"], &output["text"]];
                parts.map(text).join("\n")
            }
        };
        tail(text.trim(), 6000)
    }
}

impl GitHub {
    fn post_comment(&self, repo: &str, path: &str, body: &str) -> Result<()> {
        let url = format!(
            "{}/repos/{}/{}/{path}",
            self.api,
            self.workspace,
            slug(repo)?
        );
        let response = self.http.send_json(
            "POST",
            &url,
            &Auth::Bearer(&self.token),
            &GITHUB_HEADERS,
            &json!({ "body": body }),
        )?;
        match response.status {
            200..=299 => Ok(()),
            401 => bail!("GitHub rejected the token (401)"),
            403 | 404 => bail!(
                "GitHub refused the comment ({}); the token needs write access to pull requests",
                response.status
            ),
            status => bail!("GitHub refused the comment ({status})"),
        }
    }
}

impl RepoHost for GitHub {
    fn verify(&self) -> Result<()> {
        self.get(&format!("{}/user", self.api)).map(drop)
    }

    fn find_pull_request(&self, repo: &str, source: &str) -> Result<Option<String>> {
        let url = format!(
            "{}/repos/{}/{}/pulls?state=open&head={}",
            self.api,
            self.workspace,
            slug(repo)?,
            crate::http::form_encode(&format!("{}:{source}", self.workspace))
        );
        Ok(self.json(&url)?[0]["html_url"].as_str().map(str::to_owned))
    }

    fn review_comments(&self, repo: &str, n: &str) -> Result<Vec<ReviewComment>> {
        let base = format!("{}/repos/{}/{}", self.api, self.workspace, slug(repo)?);
        let n = number(n)?;
        let mut found = Vec::new();
        for (kind, path) in [
            ("review", format!("pulls/{n}/reviews")),
            ("inline", format!("pulls/{n}/comments")),
            ("issue", format!("issues/{n}/comments")),
        ] {
            let items = self.pages(&format!("{base}/{path}?per_page=100"))?;
            let people = items.iter().filter(|item| item["user"]["type"] != "Bot");
            found.extend(people.filter_map(|item| {
                let id = format!("{kind}-{}", item["id"]);
                let author = &item["user"]["login"];
                let mut made = comment(id, author, &item["path"], &item["line"], &item["body"])?;
                let role = item["author_association"].as_str().unwrap_or_default();
                made.member = matches!(role, "OWNER" | "MEMBER" | "COLLABORATOR");
                Some(made)
            }));
        }
        Ok(found)
    }

    fn pull_status(&self, repo: &str, n: &str) -> Result<PullStatus> {
        let pull = self.json(&self.pull_request_url(repo, n)?)?;
        Ok(PullStatus {
            state: match (pull["merged"] == true, pull["state"] == "open") {
                (true, _) => PullState::Merged,
                (false, true) => PullState::Open,
                (false, false) => PullState::Closed,
            },
            head: text(&pull["head"]["sha"]),
            stamp: text(&pull["updated_at"]),
        })
    }

    fn checks(&self, repo: &str, head: &str) -> Result<Vec<Check>> {
        let base = format!("{}/repos/{}/{}", self.api, self.workspace, slug(repo)?);
        let head = commit_id(head)?;
        let runs = self.json(&format!("{base}/commits/{head}/check-runs?per_page=100"))?;
        let mut found: Vec<Check> = list(&runs["check_runs"])
            .map(|run| {
                let state = match run["conclusion"].as_str() {
                    None => CheckState::Running,
                    Some("success" | "neutral" | "skipped") => CheckState::Passed,
                    Some(_) => CheckState::Failed,
                };
                let output = match state {
                    CheckState::Failed => self.failure(&base, run),
                    _ => String::new(),
                };
                Check {
                    name: text(&run["name"]),
                    state,
                    output,
                }
            })
            .collect();
        let old = self.json(&format!("{base}/commits/{head}/status?per_page=100"))?;
        found.extend(list(&old["statuses"]).map(|status| Check {
            name: text(&status["context"]),
            state: match status["state"].as_str() {
                Some("success") => CheckState::Passed,
                Some("pending") => CheckState::Running,
                _ => CheckState::Failed,
            },
            output: text(&status["description"]),
        }));
        Ok(found)
    }

    fn reply(&self, repo: &str, n: &str, to: &ReviewComment, body: &str) -> Result<()> {
        match to.id.strip_prefix("inline-") {
            Some(id) if id.chars().all(|c| c.is_ascii_digit()) => self.post_comment(
                repo,
                &format!("pulls/{}/comments/{id}/replies", number(n)?),
                body,
            ),
            _ => {
                let quote = to.body.trim().lines().next().unwrap_or_default();
                self.comment(repo, n, &format!("> **{}**: {quote}\n\n{body}", to.author))
            }
        }
    }

    fn comment(&self, repo: &str, n: &str, body: &str) -> Result<()> {
        self.post_comment(repo, &format!("issues/{}/comments", number(n)?), body)
    }

    fn pull_request(&self, repo: &str, n: &str) -> Result<(String, String)> {
        let answer = self.json(&self.pull_request_url(repo, n)?)?;
        Ok((text(&answer["title"]), text(&answer["body"])))
    }

    fn update_pull_request(&self, repo: &str, n: &str, title: &str, body: &str) -> Result<()> {
        let url = self.pull_request_url(repo, n)?;
        let auth = Auth::Bearer(&self.token);
        let request = json!({"title": title, "body": body});
        match self
            .http
            .send_json("PATCH", &url, &auth, &GITHUB_HEADERS, &request)?
            .status
        {
            200..=299 => Ok(()),
            status => bail!("GitHub refused the new description ({status})"),
        }
    }

    fn issue(&self, repo: &str, id: &str) -> Result<Issue> {
        let url = format!(
            "{}/repos/{}/{}/issues/{id}",
            self.api,
            self.workspace,
            slug(repo)?
        );
        let response = self.get(&url)?;
        let issue: Value =
            serde_json::from_str(&response.body).context("unexpected GitHub answer")?;
        Ok(Issue {
            id: id.to_owned(),
            title: text(&issue["title"]),
            body: text(&issue["body"]),
            url: text(&issue["html_url"]),
        })
    }

    fn open_pull_request(&self, pr: &PullRequest) -> Result<String> {
        let url = format!(
            "{}/repos/{}/{}/pulls",
            self.api,
            self.workspace,
            slug(&pr.repo)?
        );
        let body =
            json!({"title": pr.title, "body": pr.body, "head": pr.source, "base": pr.target});
        let response = self.http.send_json(
            "POST",
            &url,
            &Auth::Bearer(&self.token),
            &GITHUB_HEADERS,
            &body,
        )?;
        let answer: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
        match response.status {
            200..=299 => Ok(text(&answer["html_url"])),
            401 => bail!("GitHub rejected the token (401)"),
            403 | 404 => bail!(
                "GitHub refused to open the pull request ({}); the token needs write access to pull requests",
                response.status
            ),
            status => {
                let detail = answer["errors"][0]["message"]
                    .as_str()
                    .unwrap_or_else(|| answer["message"].as_str().unwrap_or(""));
                bail!("GitHub refused the pull request ({status}): {detail}")
            }
        }
    }

    fn list_repositories(&self) -> Result<Vec<RemoteRepo>> {
        let mut repos = Vec::new();
        let mut url = Some(format!(
            "{}/user/repos?per_page=100&sort=full_name&affiliation=owner,collaborator,organization_member",
            self.api
        ));
        for _ in 0..MAX_PAGES {
            let Some(next) = url.take() else { break };
            if !same_origin(&self.api, &next) {
                bail!("GitHub sent a next page outside its API: {next}");
            }
            let response = self.get(&next)?;
            let page: Vec<GitHubRepo> =
                serde_json::from_str(&response.body).context("unexpected GitHub answer")?;
            repos.extend(
                page.into_iter()
                    .filter(|r| r.owner.login.eq_ignore_ascii_case(&self.workspace))
                    .map(|r| RemoteRepo {
                        name: r.name,
                        clone_url: r.clone_url,
                        default_branch: r.default_branch,
                    }),
            );
            url = next_link(response.link.as_deref());
        }
        Ok(repos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::server::{Reply, ok, serve, status};

    fn credential(user: Option<&str>) -> Credential {
        Credential {
            user: user.map(str::to_owned),
            token: "tok".into(),
            renewal: None,
        }
    }

    fn bitbucket(base: &str) -> Box<dyn RepoHost> {
        HttpHosts::with_urls(base, "http://unused")
            .host(
                GitProvider::Bitbucket,
                "tekusco",
                credential(Some("me@tekus.co")),
            )
            .unwrap()
    }

    fn github(base: &str) -> Box<dyn RepoHost> {
        HttpHosts::with_urls("http://unused", base)
            .host(GitProvider::GitHub, "acme", credential(None))
            .unwrap()
    }

    #[test]
    fn bitbucket_follows_pages_with_basic_auth_and_plain_clone_urls() {
        let (base, requests) = serve(|base| {
            vec![
                ok(&format!(
                    r#"{{"values":[{{"slug":"ark_db","mainbranch":{{"name":"develop"}},"links":{{"clone":[{{"name":"ssh","href":"git@bitbucket.org:tekusco/ark_db.git"}},{{"name":"https","href":"https://me@bitbucket.org/tekusco/ark_db.git"}}]}}}}],"next":"{base}/repositories/tekusco?page=2"}}"#
                )),
                ok(r#"{"values":[{"slug":"empty","mainbranch":null}]}"#),
            ]
        });
        let repos = bitbucket(&base).list_repositories().unwrap();
        assert_eq!(
            repos,
            [
                RemoteRepo {
                    name: "ark_db".into(),
                    clone_url: "https://bitbucket.org/tekusco/ark_db.git".into(),
                    default_branch: Some("develop".into()),
                },
                RemoteRepo {
                    name: "empty".into(),
                    clone_url: "https://bitbucket.org/tekusco/empty.git".into(),
                    default_branch: None,
                },
            ]
        );
        let first = requests.recv().unwrap();
        assert!(
            first
                .line
                .starts_with("GET /repositories/tekusco?pagelen=100"),
            "{}",
            first.line
        );
        assert_eq!(first.authorization, "Basic bWVAdGVrdXMuY286dG9r");
        assert!(requests.recv().unwrap().line.contains("page=2"));
    }

    #[test]
    fn bitbucket_errors_name_the_cause() {
        let (base, _requests) = serve(|_| vec![status(401), status(403), status(404)]);
        let host = bitbucket(&base);
        for expected in [
            "API token (401)",
            "read:repository:bitbucket",
            "no workspace tekusco",
        ] {
            let err = host.verify().unwrap_err().to_string();
            assert!(err.contains(expected), "{err}");
        }
    }

    #[test]
    fn a_next_page_on_another_host_is_refused_before_sending_the_token() {
        let (base, _requests) = serve(|_| {
            vec![ok(
                r#"{"values":[],"next":"http://evil.example/repositories/tekusco?page=2"}"#,
            )]
        });
        let err = bitbucket(&base).list_repositories().unwrap_err();
        assert!(err.to_string().contains("outside its API"), "{err}");
    }

    #[test]
    fn github_keeps_the_workspace_owner_and_follows_link_headers() {
        let (base, requests) = serve(|base| {
            vec![
                Reply {
                    status: 200,
                    headers: vec![(
                        "Link".into(),
                        format!(r#"<{base}/user/repos?page=2>; rel="next", <{base}/user/repos?page=2>; rel="last""#),
                    )],
                    body: r#"[{"name":"site","clone_url":"https://github.com/acme/site.git","default_branch":"main","owner":{"login":"Acme"}},{"name":"dotfiles","clone_url":"https://github.com/me/dotfiles.git","default_branch":"main","owner":{"login":"me"}}]"#.into(),
                },
                ok(r#"[{"name":"api","clone_url":"https://github.com/acme/api.git","default_branch":"trunk","owner":{"login":"acme"}}]"#),
            ]
        });
        let repos = github(&base).list_repositories().unwrap();
        let names: Vec<_> = repos
            .iter()
            .map(|r| (r.name.as_str(), r.default_branch.as_deref()))
            .collect();
        assert_eq!(names, [("site", Some("main")), ("api", Some("trunk"))]);
        assert_eq!(requests.recv().unwrap().authorization, "Bearer tok");
    }

    #[test]
    fn github_verify_checks_the_token() {
        let (base, requests) = serve(|_| vec![ok(r#"{"login":"me"}"#), status(401)]);
        let host = github(&base);
        host.verify().unwrap();
        assert!(requests.recv().unwrap().line.starts_with("GET /user "));
        assert!(
            host.verify()
                .unwrap_err()
                .to_string()
                .contains("rejected the token")
        );
    }

    #[test]
    fn github_opens_pull_requests_and_reads_issues() {
        let (base, requests) = serve(|_| {
            vec![
                Reply { status: 201, headers: Vec::new(), body: r#"{"html_url":"https://github.com/acme/api/pull/3"}"#.into() },
                Reply { status: 422, headers: Vec::new(), body: r#"{"message":"Validation Failed","errors":[{"message":"A pull request already exists"}]}"#.into() },
                ok(r#"{"title":"Login fails","body":"Steps","html_url":"https://github.com/acme/api/issues/7"}"#),
            ]
        });
        let host = github(&base);
        let pr = PullRequest {
            repo: "api".into(),
            title: "TSK-1".into(),
            body: "b".into(),
            source: "feature/x".into(),
            target: "main".into(),
        };
        assert_eq!(
            host.open_pull_request(&pr).unwrap(),
            "https://github.com/acme/api/pull/3"
        );
        let sent = requests.recv().unwrap();
        assert_eq!(sent.line, "POST /repos/acme/api/pulls HTTP/1.1");
        let body: Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(
            body,
            json!({"title": "TSK-1", "body": "b", "head": "feature/x", "base": "main"})
        );
        assert!(
            format!("{:#}", host.open_pull_request(&pr).unwrap_err()).contains("already exists")
        );
        let issue = host.issue("api", "7").unwrap();
        assert_eq!(
            (issue.title.as_str(), issue.body.as_str()),
            ("Login fails", "Steps")
        );
        assert!(host.issue("../x", "7").is_err());
    }

    #[test]
    fn github_finds_open_pull_requests_and_gathers_review_comments() {
        let (base, requests) = serve(|_| {
            vec![
                ok(r#"[{"html_url":"https://github.com/acme/api/pull/3"}]"#),
                ok(
                    r#"[{"user":{"login":"ana"},"body":"Please add tests"},{"user":{"login":"bo"},"body":""},{"user":{"login":"copilot[bot]","type":"Bot"},"body":"no quota"}]"#,
                ),
                ok(
                    r#"[{"id":55,"user":{"login":"ana"},"path":"src/a.rs","line":4,"body":"rename"}]"#,
                ),
                ok(
                    r#"[{"user":{"login":"cy"},"author_association":"MEMBER","body":"looks close"}]"#,
                ),
            ]
        });
        let host = github(&base);
        assert_eq!(
            host.find_pull_request("api", "feature/x")
                .unwrap()
                .as_deref(),
            Some("https://github.com/acme/api/pull/3")
        );
        assert_eq!(
            requests.recv().unwrap().line,
            "GET /repos/acme/api/pulls?state=open&head=acme%3Afeature%2Fx HTTP/1.1"
        );
        let comments = host.review_comments("api", "3").unwrap();
        let bodies: Vec<&str> = comments.iter().map(|c| c.body.as_str()).collect();
        assert_eq!(bodies, ["Please add tests", "rename", "looks close"]);
        assert_eq!(
            (comments[1].path.as_deref(), comments[1].line),
            (Some("src/a.rs"), Some(4))
        );
        assert!(host.review_comments("api", "3/../x").is_err());
        assert_eq!(comments[1].id, "inline-55");
        let members: Vec<bool> = comments.iter().map(|c| c.member).collect();
        assert_eq!(members, [false, false, true]);
    }

    #[test]
    fn github_replies_in_the_thread_or_quotes_on_the_pull_request() {
        let created = || Reply {
            status: 201,
            headers: Vec::new(),
            body: "{}".into(),
        };
        let (base, requests) = serve(|_| vec![created(), created(), status(403)]);
        let host = github(&base);
        let mut to = ReviewComment {
            id: "inline-55".into(),
            author: "ana".into(),
            path: Some("src/a.rs".into()),
            line: Some(4),
            body: "rename".into(),
            member: true,
        };
        host.reply("api", "3", &to, "Done.").unwrap();
        let sent = requests.recv().unwrap();
        assert_eq!(
            sent.line,
            "POST /repos/acme/api/pulls/3/comments/55/replies HTTP/1.1"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).unwrap()["body"],
            "Done."
        );
        to.id = "review-7".into();
        to.body = "Please add tests\nand docs".into();
        host.reply("api", "3", &to, "Done.").unwrap();
        let sent = requests.recv().unwrap();
        assert_eq!(sent.line, "POST /repos/acme/api/issues/3/comments HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).unwrap()["body"],
            "> **ana**: Please add tests\n\nDone."
        );
        let err = format!("{:#}", host.reply("api", "3", &to, "Done.").unwrap_err());
        assert!(err.contains("write access"), "{err}");
    }

    #[test]
    fn comments_go_to_the_pull_request_itself() {
        let created = |_: &str| {
            vec![Reply {
                status: 201,
                headers: Vec::new(),
                body: "{}".into(),
            }]
        };
        let (base, requests) = serve(created);
        github(&base).comment("api", "3", "Rounds totals.").unwrap();
        let sent = requests.recv().unwrap();
        assert_eq!(sent.line, "POST /repos/acme/api/issues/3/comments HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).unwrap(),
            json!({"body": "Rounds totals."})
        );
        assert!(github(&base).comment("api", "3/../4", "x").is_err());
        let (base, requests) = serve(created);
        bitbucket(&base).comment("ark_db", "9", "Done.").unwrap();
        let sent = requests.recv().unwrap();
        assert_eq!(
            sent.line,
            "POST /repositories/tekusco/ark_db/pullrequests/9/comments HTTP/1.1"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).unwrap(),
            json!({"content": {"raw": "Done."}})
        );
    }

    #[test]
    fn the_state_and_the_checks_of_a_pull_request_are_read() {
        let (base, requests) = serve(|_| {
            vec![
                ok(r#"{"state":"open","merged":false,"updated_at":"t1","head":{"sha":"ab12"}}"#),
                ok(
                    r#"{"check_runs":[{"id":1,"name":"test","status":"completed","conclusion":"failure","output":{}},{"id":2,"name":"lint","status":"in_progress","conclusion":null}]}"#,
                ),
                ok("line 1\nassertion failed"),
                ok(r#"{"statuses":[{"context":"old-ci","state":"success","description":"fine"}]}"#),
                ok(r#"{"state":"closed","merged":true,"head":{"sha":"ab12"}}"#),
            ]
        });
        let host = github(&base);
        let status = host.pull_status("api", "3").unwrap();
        assert_eq!(
            (status.state, status.head.as_str()),
            (PullState::Open, "ab12")
        );
        let checks = host.checks("api", &status.head).unwrap();
        let states: Vec<CheckState> = checks.iter().map(|check| check.state).collect();
        assert_eq!(
            states,
            [CheckState::Failed, CheckState::Running, CheckState::Passed]
        );
        assert_eq!(checks[0].output, "line 1\nassertion failed");
        let lines: Vec<String> = requests.try_iter().map(|request| request.line).collect();
        assert_eq!(lines[2], "GET /repos/acme/api/actions/jobs/1/logs HTTP/1.1");
        assert!(host.checks("api", "../x").is_err());
        assert_eq!(
            host.pull_status("api", "3").unwrap().state,
            PullState::Merged
        );

        let (base, _requests) = serve(|_| {
            vec![
                ok(
                    r#"{"state":"DECLINED","updated_on":"t","comment_count":2,"source":{"commit":{"hash":"ab12"}}}"#,
                ),
                ok(
                    r#"{"values":[{"name":"build","state":"FAILED","description":"3 tests failed"}]}"#,
                ),
            ]
        });
        let host = bitbucket(&base);
        let status = host.pull_status("ark_db", "9").unwrap();
        assert_eq!(
            (status.state, status.stamp.as_str()),
            (PullState::Closed, "t 2")
        );
        let checks = host.checks("ark_db", "ab12").unwrap();
        assert_eq!(
            (checks[0].state, checks[0].output.as_str()),
            (CheckState::Failed, "3 tests failed")
        );
    }

    #[test]
    fn the_text_of_a_pull_request_is_read_and_replaced() {
        let (base, requests) = serve(|_| vec![ok(r#"{"title":"Login","body":null}"#), ok("{}")]);
        let host = github(&base);
        assert_eq!(
            host.pull_request("api", "3").unwrap(),
            ("Login".into(), String::new())
        );
        requests.recv().unwrap();
        host.update_pull_request("api", "3", "All", "b").unwrap();
        let sent = requests.recv().unwrap();
        assert_eq!(sent.line, "PATCH /repos/acme/api/pulls/3 HTTP/1.1");
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).unwrap(),
            json!({"title": "All", "body": "b"})
        );
        assert!(host.pull_request("api", "3/../4").is_err());
        let (base, requests) = serve(|_| {
            vec![
                ok(
                    r#"{"title":"Login","description":"d","reviewers":[{"uuid":"{a}","nickname":"ana"}]}"#,
                ),
                ok("{}"),
            ]
        });
        bitbucket(&base)
            .update_pull_request("ark_db", "9", "All", "b")
            .unwrap();
        requests.recv().unwrap();
        let sent = requests.recv().unwrap();
        assert_eq!(
            sent.line,
            "PUT /repositories/tekusco/ark_db/pullrequests/9 HTTP/1.1"
        );
        assert_eq!(
            serde_json::from_str::<Value>(&sent.body).unwrap(),
            json!({"title": "All", "description": "b", "reviewers": [{"uuid": "{a}"}]})
        );
    }

    #[test]
    fn bitbucket_replies_under_the_comment() {
        let (base, requests) = serve(|_| {
            vec![Reply {
                status: 201,
                headers: Vec::new(),
                body: "{}".into(),
            }]
        });
        let host = bitbucket(&base);
        let to = ReviewComment {
            id: "812".into(),
            author: "Ana".into(),
            path: None,
            line: None,
            body: "fix null".into(),
            member: true,
        };
        host.reply("ark_db", "9", &to, "Done.").unwrap();
        let sent = requests.recv().unwrap();
        assert_eq!(
            sent.line,
            "POST /repositories/tekusco/ark_db/pullrequests/9/comments HTTP/1.1"
        );
        let body: Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(
            (
                body["parent"]["id"].as_u64(),
                body["content"]["raw"].as_str()
            ),
            (Some(812), Some("Done."))
        );
        assert!(
            host.reply(
                "ark_db",
                "9",
                &ReviewComment {
                    id: "x".into(),
                    ..to
                },
                "Done."
            )
            .is_err()
        );
    }

    #[test]
    fn bitbucket_finds_pull_requests_and_skips_resolved_comments() {
        let (base, requests) = serve(|_| {
            vec![
                ok(r#"{"values":[]}"#),
                ok(
                    r#"{"values":[{"user":{"display_name":"Ana"},"content":{"raw":"fix null"},"inline":{"path":"a.cs","to":9}},{"user":{"display_name":"Bo"},"content":{"raw":"done"},"resolution":{"type":"resolved"}},{"user":{"display_name":"Cy"},"content":{"raw":"x"},"deleted":true}]}"#,
                ),
                ok(r#"{"is_private":true}"#),
            ]
        });
        let host = bitbucket(&base);
        assert_eq!(
            host.find_pull_request("ark_db", "feature/TSK-2").unwrap(),
            None
        );
        assert!(
            requests
                .recv()
                .unwrap()
                .line
                .contains("q=source.branch.name%3D%22feature%2FTSK-2%22")
        );
        let comments = host.review_comments("ark_db", "9").unwrap();
        assert_eq!(comments.len(), 1);
        assert_eq!(
            (comments[0].author.as_str(), comments[0].line),
            ("Ana", Some(9))
        );
        assert!(comments[0].member);
    }

    #[test]
    fn bitbucket_opens_pull_requests_with_branch_objects() {
        let (base, requests) = serve(|_| {
            vec![
                Reply { status: 201, headers: Vec::new(), body: r#"{"links":{"html":{"href":"https://bitbucket.org/tekusco/ark_db/pull-requests/9"}}}"#.into() },
                status(403),
            ]
        });
        let host = bitbucket(&base);
        let pr = PullRequest {
            repo: "ark_db".into(),
            title: "TSK-2".into(),
            body: String::new(),
            source: "feature/TSK-2".into(),
            target: "develop".into(),
        };
        assert_eq!(
            host.open_pull_request(&pr).unwrap(),
            "https://bitbucket.org/tekusco/ark_db/pull-requests/9"
        );
        let sent = requests.recv().unwrap();
        assert_eq!(
            sent.line,
            "POST /repositories/tekusco/ark_db/pullrequests HTTP/1.1"
        );
        assert!(sent.authorization.starts_with("Basic "));
        let body: Value = serde_json::from_str(&sent.body).unwrap();
        assert_eq!(body["destination"]["branch"]["name"], "develop");
        assert!(
            format!("{:#}", host.open_pull_request(&pr).unwrap_err()).contains("write:pullrequest")
        );
    }

    #[test]
    fn link_headers_yield_only_the_next_page() {
        assert_eq!(
            next_link(Some(
                r#"<https://a/x?page=1>; rel="prev", <https://a/x?page=3>; rel="next""#
            )),
            Some("https://a/x?page=3".into())
        );
        assert_eq!(next_link(Some(r#"<https://a/x?page=1>; rel="prev""#)), None);
        assert_eq!(next_link(None), None);
    }

    #[test]
    fn unsafe_workspaces_and_missing_users_are_rejected() {
        let hosts = HttpHosts::default();
        assert!(
            hosts
                .host(GitProvider::GitHub, "a/b", credential(None))
                .is_err()
        );
        assert!(
            hosts
                .host(GitProvider::Bitbucket, "tekusco", credential(None))
                .is_err()
        );
        assert!(
            hosts
                .host(GitProvider::GitLab, "x", credential(None))
                .is_err()
        );
    }
}

#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore = "reaches api.github.com"]
    fn native_tls_reaches_github() {
        let host = HttpHosts::default()
            .host(
                GitProvider::GitHub,
                "acme",
                Credential {
                    user: None,
                    token: "invalid".into(),
                    renewal: None,
                },
            )
            .unwrap();
        let err = host.verify().unwrap_err().to_string();
        assert!(err.contains("(401)"), "{err}");
    }
}
