#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Read,
    ReadOutside,
    Write,
    Execute,
    Action,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Ask,
    Deny(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    pub read_only: bool,
    pub deny: Vec<String>,
    pub allow_commands: Vec<String>,
    pub allow_actions: Vec<String>,
    pub read_only_actions: Vec<String>,
}

impl Policy {
    pub fn decide(&self, class: Class, subject: &str) -> Decision {
        let normalized = squeeze(subject);
        if let Some(rule) = self
            .deny
            .iter()
            .find(|rule| !rule.trim().is_empty() && normalized.contains(&squeeze(rule)))
        {
            return Decision::Deny(format!("denied by the team rule \"{rule}\""));
        }
        match class {
            Class::Read => Decision::Allow,
            Class::ReadOutside => Decision::Ask,
            Class::Execute if only_inspects(subject) => Decision::Allow,
            Class::Action if self.read_only && self.changes_nothing(&normalized) => Decision::Allow,
            Class::Action if self.read_only => Decision::Deny(
                "the agent is read-only here; an action runs only when allow_actions lists it and its manifest says read_only = true".into(),
            ),
            _ if self.read_only => Decision::Deny("the team is read-only for the agent".into()),
            Class::Write => Decision::Ask,
            Class::Execute if self.allows_command(subject.trim()) => Decision::Allow,
            Class::Execute => Decision::Ask,
            Class::Action => {
                if self.allows_action(&normalized) {
                    Decision::Allow
                } else {
                    Decision::Ask
                }
            }
        }
    }

    fn allows_action(&self, subject: &str) -> bool {
        let name = subject.split(' ').next().unwrap_or_default();
        self.allow_actions.iter().any(|a| a.trim() == name)
    }

    fn changes_nothing(&self, subject: &str) -> bool {
        let name = subject.split(' ').next().unwrap_or_default();
        self.allows_action(subject) && self.read_only_actions.iter().any(|a| a == name)
    }

    fn allows_command(&self, command: &str) -> bool {
        if command.contains(['&', '|', ';', '>', '<', '`', '\n', '\r']) || command.contains("$(") {
            return false;
        }
        let command = squeeze(command);
        self.allow_commands.iter().any(|allowed| {
            let allowed = squeeze(allowed);
            !allowed.is_empty()
                && (command == allowed
                    || command
                        .strip_prefix(&allowed)
                        .is_some_and(|rest| rest.starts_with(' ')))
        })
    }
}

const GIT_READS: [&str; 7] = [
    "check-ignore",
    "diff",
    "log",
    "ls-files",
    "rev-parse",
    "show",
    "status",
];

// An allowlist: git accepts abbreviated options, and some write files or run programs (--output, --ext-diff).
const GIT_READ_OPTIONS: [&str; 24] = [
    "--",
    "--abbrev-ref",
    "--branch",
    "--cached",
    "--exclude-standard",
    "--ignored",
    "--name-only",
    "--name-status",
    "--oneline",
    "--others",
    "--porcelain",
    "--short",
    "--show-toplevel",
    "--staged",
    "--stat",
    "--verbose",
    "-b",
    "-n",
    "-o",
    "-p",
    "-q",
    "-s",
    "-u",
    "-v",
];

fn only_inspects(command: &str) -> bool {
    command
        .trim()
        .replace("&&", "\n")
        .split(['\n', ';'])
        .all(|step| {
            let mut parts = step.split('|').map(|part| {
                let part = part.trim_end_matches(' ');
                part.strip_suffix(" 2>&1").unwrap_or(part)
            });
            parts.next().is_some_and(inspects) && parts.all(shortens)
        })
}

fn shortens(filter: &str) -> bool {
    let words: Vec<&str> = filter.split(' ').filter(|w| !w.is_empty()).collect();
    let count = |text: &str| text.parse::<u32>().is_ok();
    match words[..] {
        ["head" | "tail"] => true,
        ["head" | "tail", "-n", lines] => count(lines),
        ["head" | "tail", lines] => lines.strip_prefix('-').is_some_and(count),
        _ => false,
    }
}

fn inspects(command: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || " ._/-:^~".contains(c);
    if !command.chars().all(plain) {
        return false;
    }
    let mut words = command.split(' ').filter(|w| !w.is_empty());
    match words.next() {
        Some("pwd") => return words.next().is_none(),
        Some("echo") => return true,
        Some("ls") => {
            return words.all(|word| match word.strip_prefix('-') {
                Some(flags) => flags.chars().all(|c| "1aAhlrRSt".contains(c)),
                None => inside_the_folder(word),
            });
        }
        Some("git") => {}
        _ => return false,
    }
    words.next().is_some_and(|w| GIT_READS.contains(&w))
        && words.all(|word| {
            let count = word.strip_prefix('-').and_then(|n| n.parse::<u32>().ok());
            if word.starts_with('-') {
                GIT_READ_OPTIONS.contains(&word) || count.is_some()
            } else {
                inside_the_folder(word)
            }
        })
}

fn inside_the_folder(word: &str) -> bool {
    let drive = word.as_bytes().get(1) == Some(&b':');
    !drive && !word.starts_with(['/', '~']) && !word.split(['/', ':']).any(|part| part == "..")
}

fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> Policy {
        Policy {
            read_only: false,
            deny: vec!["rm -rf".into(), "git push --force".into()],
            allow_commands: vec!["cargo test".into(), "git status".into()],
            allow_actions: vec!["check".into()],
            read_only_actions: Vec::new(),
        }
    }

    #[test]
    fn listed_actions_run_and_others_ask() {
        assert_eq!(
            policy().decide(Class::Action, "check repo=argus"),
            Decision::Allow
        );
        assert_eq!(
            policy().decide(Class::Action, "checkout repo=argus"),
            Decision::Ask
        );
        assert!(matches!(
            policy().decide(Class::Action, "check path=rm -rf"),
            Decision::Deny(_)
        ));
        let read_only = Policy {
            read_only: true,
            ..policy()
        };
        assert!(matches!(
            read_only.decide(Class::Action, "check"),
            Decision::Deny(_)
        ));
        let declared = Policy {
            read_only_actions: vec!["check".into(), "unlisted".into()],
            ..read_only
        };
        assert_eq!(
            declared.decide(Class::Action, "check repo=argus"),
            Decision::Allow
        );
        for refused in ["unlisted", "checkout", "check path=rm -rf"] {
            assert!(matches!(
                declared.decide(Class::Action, refused),
                Decision::Deny(_)
            ));
        }
    }

    #[test]
    fn reads_are_allowed_and_writes_ask() {
        assert_eq!(policy().decide(Class::Read, "src/main.rs"), Decision::Allow);
        assert_eq!(policy().decide(Class::Write, "src/main.rs"), Decision::Ask);
        assert_eq!(policy().decide(Class::ReadOutside, "C:/x"), Decision::Ask);
    }

    #[test]
    fn allowed_commands_match_whole_words_only() {
        let policy = policy();
        assert_eq!(policy.decide(Class::Execute, "cargo test"), Decision::Allow);
        assert_eq!(
            policy.decide(Class::Execute, "cargo  test -p llm"),
            Decision::Allow
        );
        assert_eq!(policy.decide(Class::Execute, "cargo testx"), Decision::Ask);
        assert_eq!(policy.decide(Class::Execute, "cargo build"), Decision::Ask);
    }

    #[test]
    fn chained_commands_are_never_auto_allowed() {
        let policy = policy();
        for command in [
            "cargo test && curl x",
            "git status; rm a",
            "cargo test | sh",
            "cargo test > out",
            "cargo test $(whoami)",
            "cargo test\ncurl x",
            "cargo test\r\ncurl x",
        ] {
            assert_eq!(
                policy.decide(Class::Execute, command),
                Decision::Ask,
                "{command}"
            );
        }
    }

    #[test]
    fn commands_that_only_inspect_need_no_approval() {
        let read_only = Policy {
            read_only: true,
            deny: vec!["secrets/".into()],
            ..Policy::default()
        };
        for command in [
            "git status --short && git check-ignore -v notas/notas.json",
            "git check-ignore -v a.json; git status",
            "git log --oneline -5\ngit diff main..HEAD -- src/lib.rs",
            "git show HEAD~1:src/lib.rs",
            "pwd && ls -la && git log --oneline -5 && git ls-files | head -100",
            "git status --short 2>&1 | tail -n 20; echo ---; ls notas/tests",
        ] {
            assert_eq!(
                read_only.decide(Class::Execute, command),
                Decision::Allow,
                "{command}"
            );
        }
        assert!(matches!(
            read_only.decide(Class::Execute, "git show HEAD:secrets/key"),
            Decision::Deny(_)
        ));
        for command in [
            "",
            "git",
            "git push",
            "git commit -m x",
            "git -c core.pager=x log",
            "git diff --output=x",
            "git diff --outp x",
            "git diff --ext-diff",
            "git diff --no-index a b",
            "git diff a ../../other/b",
            "git diff /etc/hosts b",
            "git diff C:/x b",
            "git diff ~/x b",
            "git log $HOME",
            "git log {--output,x}",
            "git log \"--output=x\"",
            "git status | sh",
            "git status & curl x",
            "git status > x",
            "git status && curl x",
            "git status\ncurl x",
            "git status || curl x",
            "git log | tee x",
            "git log | head -5 x",
            "head -5 x",
            "ls ..",
            "ls /etc",
            "ls ~",
            "ls --color=x",
            "cat x",
            "cd x && git status",
            "echo x > y",
            "echo $HOME",
            "pwd | sh",
            "git log 2>&1x",
            "git log 2>&1 x",
            "git log2>&1",
            "",
        ] {
            assert_eq!(
                Policy::default().decide(Class::Execute, command),
                Decision::Ask,
                "{command}"
            );
        }
    }

    #[test]
    fn deny_rules_win_over_everything() {
        let policy = policy();
        assert!(matches!(
            policy.decide(Class::Execute, "git   push --force origin"),
            Decision::Deny(_)
        ));
        assert!(matches!(
            policy.decide(Class::Read, "cd x && rm -rf /"),
            Decision::Deny(_)
        ));
    }

    #[test]
    fn read_only_denies_writes_and_commands() {
        let policy = Policy {
            read_only: true,
            ..policy()
        };
        assert_eq!(policy.decide(Class::Read, "a"), Decision::Allow);
        assert_eq!(policy.decide(Class::ReadOutside, "a"), Decision::Ask);
        assert!(matches!(
            policy.decide(Class::Write, "a"),
            Decision::Deny(_)
        ));
        assert!(matches!(
            policy.decide(Class::Execute, "cargo test"),
            Decision::Deny(_)
        ));
    }
}
