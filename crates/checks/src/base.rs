use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use agent_infra::run_process;
use anyhow::{Result, anyhow};
use llm::Cancel;

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    let output = run_process(cmd, Duration::from_secs(300), &Cancel::default())
        .map_err(|error| anyhow!("git {}: {error}", args.first().unwrap_or(&"")))?;
    Ok(output
        .split_once('\n')
        .map_or(String::new(), |(_, rest)| rest.to_string()))
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Changes {
    pub added: Vec<String>,
    pub edited: Vec<String>,
    pub removed: Vec<String>,
}

impl Changes {
    pub fn read(dir: &Path) -> Result<Self> {
        let mut changes = Self::default();
        let status = git(
            dir,
            &[
                "diff",
                "--name-status",
                "--no-renames",
                "--relative",
                "-z",
                "HEAD",
            ],
        )?;
        let mut parts = status.trim_end().split('\0');
        while let (Some(kind), Some(name)) = (parts.next(), parts.next()) {
            let list = match kind.trim() {
                "A" => &mut changes.added,
                "D" => &mut changes.removed,
                _ => &mut changes.edited,
            };
            list.push(name.to_string());
        }
        let new = git(dir, &["ls-files", "--others", "--exclude-standard", "-z"])?;
        let new = new.trim_end().split('\0').filter(|name| !name.is_empty());
        changes.added.extend(new.map(str::to_string));
        Ok(changes)
    }

    pub fn written(&self) -> impl Iterator<Item = &String> {
        self.added.iter().chain(&self.edited)
    }
}

// A copy of the last commit, to run the new checks without the change.
pub struct Copy {
    pub dir: PathBuf,
}

impl Copy {
    pub fn new(source: &Path) -> Result<Self> {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("argus-before-{}-{number}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        let copy = Self { dir };
        let target = copy.dir.to_string_lossy().into_owned();
        let head = git(source, &["rev-parse", "HEAD"])?;
        git(
            source,
            &[
                "clone",
                "--quiet",
                "--shared",
                "--no-checkout",
                ".",
                &target,
            ],
        )?;
        git(&copy.dir, &["checkout", "--quiet", "--detach", head.trim()])?;
        Ok(copy)
    }

    pub fn bring(&self, source: &Path, name: &str) -> Result<()> {
        let target = self.dir.join(name);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(source.join(name), target)?;
        Ok(())
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        #[cfg(windows)]
        clear_read_only(&self.dir.join(".git"));
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.dir).is_ok() || !self.dir.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

// Git marks its objects read-only, and Windows refuses to delete those.
#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)]
fn clear_read_only(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            clear_read_only(&path);
        } else if meta.permissions().readonly() {
            let mut permissions = meta.permissions();
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(&path, permissions);
        }
    }
}

// `*` stays inside a folder, `**` crosses them.
pub fn matches(pattern: &str, name: &str) -> bool {
    fn go(pattern: &[u8], name: &[u8]) -> bool {
        match pattern {
            [] => name.is_empty(),
            [b'*', b'*', b'/', rest @ ..] => {
                go(rest, name)
                    || name
                        .iter()
                        .enumerate()
                        .any(|(i, c)| *c == b'/' && go(rest, &name[i + 1..]))
            }
            [b'*', b'*', rest @ ..] => (0..=name.len()).any(|i| go(rest, &name[i..])),
            [b'*', rest @ ..] => {
                let end = name.iter().position(|c| *c == b'/').unwrap_or(name.len());
                (0..=end).any(|i| go(rest, &name[i..]))
            }
            [b'?', rest @ ..] => name.first().is_some_and(|c| *c != b'/') && go(rest, &name[1..]),
            [c, rest @ ..] => name.first() == Some(c) && go(rest, &name[1..]),
        }
    }
    go(pattern.as_bytes(), name.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn patterns_follow_folders() {
        assert!(matches("**/test_*.py", "test_a.py"));
        assert!(matches("**/test_*.py", "a/b/test_a.py"));
        assert!(!matches("**/test_*.py", "a/test_a.py/x"));
        assert!(!matches("*.py", "a/b.py"));
        assert!(matches("**/tests/**", "crates/a/tests/b/c.rs"));
        assert!(matches("a?.txt", "ab.txt"));
        assert!(!matches("a?.txt", "a/.txt"));
    }
}
