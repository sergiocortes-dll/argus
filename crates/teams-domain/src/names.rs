use std::fmt;

use crate::DomainError;

const WINDOWS_DEVICES: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

struct Rule {
    kind: &'static str,
    max: usize,
    extra: &'static [char],
    lowercase: bool,
}

impl Rule {
    fn check(&self, value: &str) -> Result<String, DomainError> {
        let fail = |reason| DomainError::InvalidName {
            kind: self.kind,
            value: value.to_owned(),
            reason,
        };
        let Some(first) = value.chars().next() else {
            return Err(fail("empty"));
        };
        if value.len() > self.max {
            return Err(fail("too long"));
        }
        if !first.is_ascii_alphanumeric() {
            return Err(fail("must start with a letter or digit"));
        }
        if self.lowercase && value.chars().any(|c| c.is_ascii_uppercase()) {
            return Err(fail("must be lowercase"));
        }
        if !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || self.extra.contains(&c))
        {
            return Err(fail("has characters other than letters, digits and - _ ."));
        }
        let stem = value.split('.').next().unwrap_or_default();
        if WINDOWS_DEVICES.contains(&stem.to_ascii_lowercase().as_str()) {
            return Err(fail("is a reserved device name on Windows"));
        }
        Ok(value.to_owned())
    }
}

macro_rules! name {
    ($name:ident, $kind:literal, $max:literal, $extra:expr, $lowercase:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: &str) -> Result<Self, DomainError> {
                Rule {
                    kind: $kind,
                    max: $max,
                    extra: $extra,
                    lowercase: $lowercase,
                }
                .check(value)
                .map(Self)
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

name!(TeamName, "team name", 32, &['-', '_'], true);
name!(RepoName, "repository name", 100, &['-', '_', '.'], false);
name!(TaskId, "task id", 64, &['-', '_'], false);
name!(TaskKind, "task type", 32, &['-'], true);
name!(Sprint, "sprint", 32, &['-', '_', '.'], false);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Branch(String);

impl Branch {
    pub fn new(value: &str) -> Result<Self, DomainError> {
        let fail = |reason| DomainError::InvalidName {
            kind: "branch",
            value: value.to_owned(),
            reason,
        };
        if value.is_empty() {
            return Err(fail("empty"));
        }
        if value.len() > 200 {
            return Err(fail("too long"));
        }
        if value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
        {
            return Err(fail("has spaces or one of ~ ^ : ? * [ \\"));
        }
        if value.starts_with(['-', '/']) || value.ends_with(['/', '.']) {
            return Err(fail("starts with - or /, or ends with / or ."));
        }
        if [".lock"].iter().any(|s| value.ends_with(s))
            || ["..", "//", "@{", "/."].iter().any(|s| value.contains(s))
            || value == "@"
        {
            return Err(fail("is not a valid git ref"));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Branch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_names_are_lowercase_folder_names() {
        assert!(TeamName::new("tekus").is_ok());
        assert!(TeamName::new("side-project_2").is_ok());
        assert!(TeamName::new("").is_err());
        assert!(TeamName::new("Tekus").is_err());
        assert!(TeamName::new("-x").is_err());
        assert!(TeamName::new("a/b").is_err());
        assert!(TeamName::new("..").is_err());
        assert!(TeamName::new(&"a".repeat(33)).is_err());
    }

    #[test]
    fn windows_device_names_are_rejected() {
        assert!(TeamName::new("con").is_err());
        assert!(RepoName::new("NUL.txt").is_err());
        assert!(RepoName::new("console").is_ok());
    }

    #[test]
    fn repo_names_allow_dots_and_case() {
        assert!(RepoName::new("ark_kiosk").is_ok());
        assert!(RepoName::new("My.Repo-1").is_ok());
        assert!(RepoName::new(".hidden").is_err());
    }

    #[test]
    fn task_ids_and_kinds() {
        assert_eq!(TaskId::new("TSK-4675").unwrap().as_str(), "TSK-4675");
        assert!(TaskId::new("TSK 1").is_err());
        assert!(TaskKind::new("feature").is_ok());
        assert!(TaskKind::new("Fix").is_err());
    }

    #[test]
    fn branches_follow_git_ref_rules() {
        assert!(Branch::new("feature/TSK-4675-shared-header").is_ok());
        for bad in [
            "", "a b", "a..b", "-a", "a/", "a.lock", "a//b", "a@{1}", "a:b", "@", "a/.b",
        ] {
            assert!(Branch::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn errors_name_the_kind_and_value() {
        let err = TeamName::new("A").unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid team name \"A\": must be lowercase"
        );
    }
}
