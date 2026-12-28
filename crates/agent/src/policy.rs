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
            _ if self.read_only => Decision::Deny("the team is read-only for the agent".into()),
            Class::Write => Decision::Ask,
            Class::Execute if self.allows_command(&normalized) => Decision::Allow,
            Class::Execute => Decision::Ask,
            Class::Action => {
                let name = normalized.split(' ').next().unwrap_or_default();
                if self.allow_actions.iter().any(|a| a.trim() == name) {
                    Decision::Allow
                } else {
                    Decision::Ask
                }
            }
        }
    }

    fn allows_command(&self, command: &str) -> bool {
        if command.contains(['&', '|', ';', '>', '<', '`', '\n']) || command.contains("$(") {
            return false;
        }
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
        ] {
            assert_eq!(
                policy.decide(Class::Execute, command),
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
