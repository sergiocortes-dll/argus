use std::fmt;

use crate::DomainError;

pub const REPOSITORIES: &str = "repositories";
pub const RESERVED: [&str; 12] = [
    REPOSITORIES,
    "secrets",
    "rules",
    "tasks",
    "specials",
    "conversations",
    "actions",
    "runs",
    "pipelines",
    "roles",
    "team.toml",
    "ARGUS.md",
];

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelPath(Vec<String>);

impl RelPath {
    pub fn new(value: &str) -> Result<Self, DomainError> {
        let fail = |reason| DomainError::InvalidPath {
            value: value.to_owned(),
            reason,
        };
        if value.starts_with(['/', '\\']) || value.as_bytes().get(1) == Some(&b':') {
            return Err(fail("must be relative"));
        }
        let parts: Vec<String> = value.split(['/', '\\']).map(str::to_owned).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Err(fail("has an empty component"));
        }
        if parts.iter().any(|p| p == "." || p == "..") {
            return Err(fail("has . or .. components"));
        }
        if value
            .chars()
            .any(|c| c.is_control() || "<>:\"|?*".contains(c))
        {
            return Err(fail("has characters that are not allowed in file names"));
        }
        Ok(Self(parts))
    }

    pub fn components(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    pub fn starts_with(&self, prefix: &RelPath) -> bool {
        self.0.starts_with(&prefix.0)
    }

    pub fn is_reserved(&self) -> bool {
        self.0
            .first()
            .is_some_and(|first| RESERVED.iter().any(|r| r.eq_ignore_ascii_case(first)))
    }

    pub fn is_read_only(&self) -> bool {
        self.0
            .first()
            .is_some_and(|first| first.eq_ignore_ascii_case(REPOSITORIES))
    }

    pub fn overlaps(&self, other: &RelPath) -> bool {
        let fold = |p: &RelPath| -> Vec<String> { p.0.iter().map(|c| c.to_lowercase()).collect() };
        let (a, b) = (fold(self), fold(other));
        a.starts_with(&b) || b.starts_with(&a)
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.join("/"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(value: &str) -> RelPath {
        RelPath::new(value).unwrap()
    }

    #[test]
    fn paths_are_relative_and_normalized_to_slashes() {
        assert_eq!(path("worktrees\\a/b").to_string(), "worktrees/a/b");
        for bad in ["", "/abs", "\\abs", "C:/x", "a//b", "a/../b", "./a", "a/b?"] {
            assert!(RelPath::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn repositories_are_read_only_and_reserved() {
        assert!(path("repositories/ark_kiosk/src").is_read_only());
        assert!(path("Repositories/x").is_read_only());
        assert!(!path("worktrees/x").is_read_only());
        assert!(path("secrets/token").is_reserved());
        assert!(!path("worktrees/secrets").is_reserved());
    }

    #[test]
    fn nested_paths_overlap_regardless_of_case() {
        assert!(path("worktrees/a").overlaps(&path("worktrees/a/b")));
        assert!(path("worktrees/A/b").overlaps(&path("worktrees/a")));
        assert!(!path("worktrees/a").overlaps(&path("worktrees/ab")));
    }
}
