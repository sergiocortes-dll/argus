use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use teams_application::Git;
use teams_domain::Branch;

pub struct GitCli;

const MAX_NEW_FILE: u64 = 200_000;

fn added_file(dir: &Path, name: &str) -> String {
    let path = dir.join(name);
    let header = format!("diff --git a/{name} b/{name}\nnew file\n");
    let small = path
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= MAX_NEW_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) if small => {
            let body: String = text.lines().map(|line| format!("+{line}\n")).collect();
            format!("{header}@@ +1,{} @@\n{body}", text.lines().count())
        }
        _ => format!("{header}(binary or large file, not shown)\n"),
    }
}

impl GitCli {
    pub fn changes(&self, dir: &Path) -> Result<String> {
        let diff = [
            "diff",
            "HEAD",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
        ];
        let mut text = self.run(Some(dir), diff)?;
        let new = ["ls-files", "--others", "--exclude-standard", "-z"];
        for name in self.run(Some(dir), new)?.split('\0') {
            if !name.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&added_file(dir, name));
            }
        }
        Ok(text)
    }

    // Takes the commits other people pushed to the branch.
    pub fn catch_up(&self, dir: &Path) -> Result<()> {
        let branch = self.current_branch(dir)?;
        self.fetch(dir)?;
        let remote = format!("origin/{branch}");
        if self.has_ref(dir, &format!("refs/remotes/{remote}")) {
            self.run(Some(dir), ["merge", "--ff-only", "--quiet", &remote])?;
        }
        Ok(())
    }

    fn ahead_of(&self, dir: &Path, base: &Branch) -> String {
        let remote = format!("origin/{base}");
        if self.has_ref(dir, &format!("refs/remotes/{remote}")) {
            format!("{remote}..HEAD")
        } else {
            format!("{base}..HEAD")
        }
    }

    pub fn recent_titles(&self, dir: &Path, limit: u32) -> Result<Vec<String>> {
        let limit = format!("--max-count={limit}");
        let args = ["log", "--no-merges", "--format=%s", limit.as_str()];
        let log = self.run(Some(dir), args)?;
        Ok(log.lines().map(str::to_owned).collect())
    }

    // Newest first: when, id and title.
    pub fn commits_since(&self, dir: &Path, seconds: u64) -> Result<Vec<(u64, String, String)>> {
        let since = format!("--since=@{seconds}");
        let args = ["log", "--no-merges", "--format=%ct %H %s", since.as_str()];
        let log = self.run(Some(dir), args)?;
        let commit = |line: &str| {
            let mut parts = line.splitn(3, ' ');
            let at = parts.next()?.parse().ok()?;
            Some((at, parts.next()?.to_string(), parts.next()?.to_string()))
        };
        Ok(log.lines().filter_map(commit).collect())
    }

    pub fn commit_files(&self, dir: &Path, commit: &str) -> Result<Vec<String>> {
        self.names(dir, &["show", "--format=", "--name-only", "-z", commit])
    }

    pub fn changed_files(&self, dir: &Path) -> Result<Vec<String>> {
        let mut names = self.names(dir, &["diff", "HEAD", "--name-only", "-z"])?;
        names.extend(self.names(dir, &["ls-files", "--others", "--exclude-standard", "-z"])?);
        Ok(names)
    }

    fn names(&self, dir: &Path, args: &[&str]) -> Result<Vec<String>> {
        let out = self.run(Some(dir), args)?;
        let names = out.split('\0').map(|name| name.trim_matches('\n'));
        Ok(names.filter(|n| !n.is_empty()).map(str::to_owned).collect())
    }

    fn run<I, S>(&self, dir: Option<&Path>, args: I) -> Result<String>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let args: Vec<_> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
        let mut cmd = Command::new("git");
        if let Some(dir) = dir {
            cmd.arg("-C").arg(dir);
        }
        cmd.args(&args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let shown = args
            .iter()
            .map(|a| a.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        let output = cmd
            .output()
            .with_context(|| format!("run git {shown}; is git installed?"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("git {shown}: {}", stderr.trim());
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    fn has_ref(&self, repo: &Path, name: &str) -> bool {
        self.run(Some(repo), ["rev-parse", "--verify", "--quiet", name])
            .is_ok()
    }
}

impl Git for GitCli {
    fn is_repository(&self, path: &Path) -> bool {
        path.join(".git").exists()
    }

    fn clone_repository(&self, url: &str, dest: &Path, branch: Option<&Branch>) -> Result<()> {
        let mut args = vec![OsStr::new("clone").to_owned()];
        if let Some(branch) = branch {
            args.push("--branch".into());
            args.push(branch.as_str().into());
        }
        args.push("--".into());
        args.push(url.into());
        args.push(dest.as_os_str().to_owned());
        self.run(None, args).map(drop).map_err(|error| {
            if format!("{error:#}").contains("not found in upstream") {
                error.context("the repository has no commits yet; add a first commit (a README is enough) and try again")
            } else {
                error
            }
        })
    }

    fn current_branch(&self, repo: &Path) -> Result<Branch> {
        let name = self.run(Some(repo), ["rev-parse", "--abbrev-ref", "HEAD"])?;
        Ok(Branch::new(&name)?)
    }

    fn fetch(&self, repo: &Path) -> Result<()> {
        self.run(Some(repo), ["fetch", "--prune", "origin"])
            .map(drop)
    }

    fn add_worktree(&self, base: &Path, dest: &Path, branch: &Branch, start: &str) -> Result<()> {
        let dest = dest.as_os_str();
        let branch = branch.as_str();
        let remote = format!("origin/{branch}");
        if self.has_ref(base, &format!("refs/heads/{branch}")) {
            self.run(
                Some(base),
                [
                    OsStr::new("worktree"),
                    "add".as_ref(),
                    dest,
                    branch.as_ref(),
                ],
            )
        } else if self.has_ref(base, &format!("refs/remotes/{remote}")) {
            self.run(
                Some(base),
                [
                    OsStr::new("worktree"),
                    "add".as_ref(),
                    "--track".as_ref(),
                    "-b".as_ref(),
                    branch.as_ref(),
                    dest,
                    remote.as_ref(),
                ],
            )
        } else {
            self.run(
                Some(base),
                [
                    OsStr::new("worktree"),
                    "add".as_ref(),
                    "--no-track".as_ref(),
                    "-b".as_ref(),
                    branch.as_ref(),
                    dest,
                    start.as_ref(),
                ],
            )
        }
        .map(drop)
    }

    fn remove_worktree(&self, base: &Path, dest: &Path, force: bool) -> Result<()> {
        let mut args = vec![OsStr::new("worktree"), "remove".as_ref()];
        if force {
            args.push("--force".as_ref());
        }
        args.push(dest.as_os_str());
        self.run(Some(base), args)?;
        self.run(Some(base), ["worktree", "prune"]).map(drop)
    }

    fn has_changes(&self, dir: &Path) -> Result<bool> {
        Ok(!self
            .run(Some(dir), ["status", "--porcelain"])?
            .trim()
            .is_empty())
    }

    fn commit_all(&self, dir: &Path, title: &str, body: &str) -> Result<()> {
        self.run(Some(dir), ["add", "--all"])?;
        let mut args = vec!["commit", "--quiet", "-m", title];
        if !body.is_empty() {
            args.extend(["-m", body]);
        }
        self.run(Some(dir), args).map(drop)
    }

    fn branch_commits(&self, dir: &Path, base: &Branch) -> Result<Vec<String>> {
        let range = self.ahead_of(dir, base);
        let args = [
            "log",
            "--no-merges",
            "--reverse",
            "-z",
            "--format=%B",
            &range,
        ];
        let log = self.run(Some(dir), args)?;
        let messages = log.split('\0').map(|message| message.trim().to_owned());
        Ok(messages.filter(|message| !message.is_empty()).collect())
    }

    fn commits_ahead(&self, dir: &Path, base: &Branch) -> Result<u32> {
        let range = self.ahead_of(dir, base);
        let count = self.run(Some(dir), ["rev-list", "--count", range.as_str()])?;
        count
            .trim()
            .parse()
            .context("unexpected git rev-list output")
    }

    fn push(&self, dir: &Path, branch: &Branch) -> Result<()> {
        self.run(
            Some(dir),
            [
                "push",
                "--quiet",
                "--set-upstream",
                "origin",
                branch.as_str(),
            ],
        )
        .map(drop)
    }

    fn protect(&self, dir: &Path) -> Result<()> {
        for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if entry.file_name() != ".git" {
                    self.protect(&path)?;
                }
            } else if kind.is_file() {
                let mut permissions = entry.metadata()?.permissions();
                permissions.set_readonly(true);
                std::fs::set_permissions(&path, permissions)
                    .with_context(|| format!("protect {}", path.display()))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    struct Sandbox(PathBuf);

    impl Drop for Sandbox {
        fn drop(&mut self) {
            unprotect(&self.0);
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn unprotect(dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                unprotect(&path);
            } else if let Ok(meta) = entry.metadata() {
                let mut permissions = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = std::fs::set_permissions(&path, permissions);
            }
        }
    }

    fn origin(name: &str) -> Sandbox {
        let dir = std::env::temp_dir().join(format!("argus-git-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("origin");
        std::fs::create_dir_all(&src).unwrap();
        let git = GitCli;
        git.run(Some(&src), ["init", "-q", "-b", "develop"])
            .unwrap();
        std::fs::write(src.join("readme.md"), "hello\n").unwrap();
        git.run(Some(&src), ["add", "."]).unwrap();
        git.run(
            Some(&src),
            [
                "-c",
                "user.name=argus",
                "-c",
                "user.email=argus@example.com",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        )
        .unwrap();
        git.run(Some(&src), ["branch", "feature/existing"]).unwrap();
        Sandbox(dir)
    }

    #[test]
    fn clone_protect_and_worktrees_round_trip() {
        let sandbox = origin("flow");
        let git = GitCli;
        let url = sandbox.0.join("origin");
        let base = sandbox.0.join("repositories").join("app");
        git.clone_repository(&url.to_string_lossy(), &base, None)
            .unwrap();
        assert!(git.is_repository(&base));
        assert_eq!(git.current_branch(&base).unwrap().as_str(), "develop");
        git.protect(&base).unwrap();
        assert!(
            std::fs::metadata(base.join("readme.md"))
                .unwrap()
                .permissions()
                .readonly()
        );
        git.fetch(&base).unwrap();

        let fresh = sandbox.0.join("worktrees").join("new");
        git.add_worktree(
            &base,
            &fresh,
            &Branch::new("feature/new").unwrap(),
            "origin/develop",
        )
        .unwrap();
        assert!(fresh.join("readme.md").is_file());
        assert_eq!(git.current_branch(&fresh).unwrap().as_str(), "feature/new");
        let upstream = git.run(Some(&fresh), ["rev-parse", "--abbrev-ref", "@{upstream}"]);
        assert!(upstream.is_err(), "a new branch must not track develop");

        let develop = Branch::new("develop").unwrap();
        assert!(!git.has_changes(&fresh).unwrap());
        assert_eq!(git.commits_ahead(&fresh, &develop).unwrap(), 0);
        git.run(Some(&fresh), ["config", "user.name", "argus"])
            .unwrap();
        git.run(Some(&fresh), ["config", "user.email", "argus@example.com"])
            .unwrap();
        std::fs::write(fresh.join("login.rs"), "fn login() {}\n").unwrap();
        assert!(git.has_changes(&fresh).unwrap());
        let changes = git.changes(&fresh).unwrap();
        assert!(changes.contains("b/login.rs\nnew file\n@@ +1,1 @@\n+fn login() {}"));
        git.commit_all(&fresh, "TSK-1: login", "body").unwrap();
        assert!(!git.has_changes(&fresh).unwrap());
        assert_eq!(git.commits_ahead(&fresh, &develop).unwrap(), 1);
        assert_eq!(
            git.branch_commits(&fresh, &develop).unwrap(),
            ["TSK-1: login\n\nbody"]
        );
        git.push(&fresh, &Branch::new("feature/new").unwrap())
            .unwrap();
        let pushed = git
            .run(Some(&url), ["log", "-1", "--format=%s", "feature/new"])
            .unwrap();
        assert_eq!(pushed, "TSK-1: login");
        assert_eq!(git.recent_titles(&fresh, 1).unwrap(), ["TSK-1: login"]);
        assert!(git.recent_titles(&sandbox.0, 1).is_err());

        let existing = sandbox.0.join("worktrees").join("existing");
        git.add_worktree(
            &base,
            &existing,
            &Branch::new("feature/existing").unwrap(),
            "origin/develop",
        )
        .unwrap();
        let upstream = git
            .run(
                Some(&existing),
                ["rev-parse", "--abbrev-ref", "@{upstream}"],
            )
            .unwrap();
        assert_eq!(upstream, "origin/feature/existing");

        std::fs::write(fresh.join("dirty.txt"), "x").unwrap();
        assert!(git.remove_worktree(&base, &fresh, false).is_err());
        git.remove_worktree(&base, &fresh, true).unwrap();
        assert!(!fresh.exists());
    }

    #[test]
    fn failures_carry_git_stderr() {
        let sandbox = origin("fail");
        let err = GitCli
            .clone_repository(
                &sandbox.0.join("missing").to_string_lossy(),
                &sandbox.0.join("x"),
                None,
            )
            .unwrap_err();
        assert!(err.to_string().starts_with("git clone"), "{err}");
    }
}
