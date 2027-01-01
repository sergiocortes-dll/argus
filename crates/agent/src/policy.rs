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
    pub workdir: Option<String>,
}

impl Policy {
    pub fn decide(&self, class: Class, subject: &str) -> Decision {
        let normalized = squeeze(subject);
        let slashes = |text: &str| squeeze(text).replace('\\', "/");
        let plain = slashes(subject);
        if let Some(rule) = self
            .deny
            .iter()
            .find(|rule| !rule.trim().is_empty() && plain.contains(&slashes(rule)))
        {
            return Decision::Deny(format!("denied by the team rule \"{rule}\""));
        }
        match class {
            Class::Read => Decision::Allow,
            Class::ReadOutside => Decision::Ask,
            Class::Execute if self.runs_unasked(subject) => Decision::Allow,
            Class::Action if self.read_only && self.changes_nothing(&normalized) => Decision::Allow,
            Class::Action if self.read_only => Decision::Deny(
                "the agent is read-only here; an action runs only when allow_actions lists it and its manifest says read_only = true".into(),
            ),
            _ if self.read_only => Decision::Deny("the team is read-only for the agent".into()),
            Class::Write => Decision::Ask,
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

    fn runs_unasked(&self, command: &str) -> bool {
        let steps = command.trim().replace("&&", "\n").replace("||", "\n");
        steps.split(['\n', ';']).all(|step| {
            let mut parts = step.split('|').map(quieted);
            parts.next().is_some_and(|part| self.is_harmless(part)) && parts.all(shortens)
        })
    }

    fn is_harmless(&self, step: &str) -> bool {
        let here = |folder: &str| {
            let workdir = self.workdir.as_deref();
            workdir.is_some_and(|workdir| same_folder(workdir, folder))
        };
        enters(step).is_some_and(here)
            || (!self.is_near_a_deny_rule(step) && inspects(&without_globs(step), &here))
            || (!self.read_only && self.allows_command(step))
    }

    fn is_near_a_deny_rule(&self, step: &str) -> bool {
        let plain = |text: &str| squeeze(text).to_ascii_lowercase().replace('\\', "/");
        let step = plain(step);
        self.deny.iter().any(|rule| {
            let rule = plain(rule);
            let rule = rule.trim_matches('/');
            !rule.is_empty() && step.contains(rule)
        })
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
        if command.contains(['&', '|', ';', '>', '<', '`', '(', '\n', '\r']) {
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

const VERSIONED: [&str; 14] = [
    "bun", "cargo", "deno", "dotnet", "git", "go", "java", "node", "npm", "pnpm", "py", "python",
    "python3", "rustc",
];

fn words(step: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut rest = step.trim();
    while let Some(first) = rest.chars().next() {
        let after = match first {
            '"' | '\'' => {
                let (word, after) = rest[1..].split_once(first)?;
                let quotable = |c: char| c.is_ascii_graphic() || c == ' ';
                if word.contains(['$', '`', '\\', '!']) || !word.chars().all(quotable) {
                    return None;
                }
                if !after.is_empty() && !after.starts_with(' ') {
                    return None;
                }
                words.push(word.to_string());
                after
            }
            _ => {
                let (word, after) = rest.split_once(' ').unwrap_or((rest, ""));
                let plain = |c: char| c.is_ascii_alphanumeric() || "._/-:^~,".contains(c);
                if !word.chars().all(plain) {
                    return None;
                }
                words.push(word.to_string());
                after
            }
        };
        rest = after.trim_start();
    }
    Some(words)
}

fn enters(step: &str) -> Option<&str> {
    let (command, folder) = step.trim().split_once(' ')?;
    if command != "cd" && !command.eq_ignore_ascii_case("Set-Location") {
        return None;
    }
    let folder = folder.trim();
    let folder = folder.strip_prefix("-LiteralPath ").unwrap_or(folder);
    let quoted = |q: char| folder.strip_prefix(q)?.strip_suffix(q);
    Some(quoted('"').or_else(|| quoted('\'')).unwrap_or(folder))
}

fn quieted(part: &str) -> &str {
    let part = part.trim();
    ["2>&1", "2>/dev/null"]
        .iter()
        .find_map(|quiet| part.strip_suffix(quiet)?.strip_suffix(' '))
        .unwrap_or(part)
}

fn is_count(word: &str) -> bool {
    word.parse::<u32>().is_ok()
}

fn is_minus_count(word: &str) -> bool {
    word.strip_prefix('-').is_some_and(is_count)
}

fn shortens(filter: &str) -> bool {
    let Some(words) = words(filter) else {
        return false;
    };
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words[..] {
        ["head" | "tail"] | ["wc", "-l"] => true,
        ["head" | "tail", "-n", lines] => is_count(lines),
        ["head" | "tail", lines] => is_minus_count(lines),
        ["grep", ref args @ ..] => greps(args, false),
        [cmdlet, "-First" | "-Last", lines] => {
            cmdlet.eq_ignore_ascii_case("Select-Object") && is_count(lines)
        }
        [cmdlet, names] => {
            cmdlet.eq_ignore_ascii_case("Select-Object")
                && names.chars().all(|c| c.is_ascii_alphanumeric() || c == ',')
        }
        _ => false,
    }
}

fn greps(args: &[&str], in_files: bool) -> bool {
    let options = args.iter().take_while(|a| a.starts_with('-')).count();
    let (options, rest) = args.split_at(options);
    let known = |o: &&str| o.len() > 1 && o[1..].chars().all(|c| "nicvwEFlo".contains(c));
    let Some((_pattern, files)) = rest.split_first() else {
        return false;
    };
    options.iter().all(known)
        && files.is_empty() != in_files
        && files.iter().all(|file| is_plain_file(file))
}

fn inspects(step: &str, here: &dyn Fn(&str) -> bool) -> bool {
    let Some(words) = words(step) else {
        return false;
    };
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let files = |args: &[&str], options: &[&str]| {
        args.iter().all(|arg| {
            if arg.starts_with('-') {
                options.iter().any(|o| o.eq_ignore_ascii_case(arg))
            } else {
                is_plain_file(arg)
            }
        })
    };
    let names_a_file = |args: &[&str]| args.iter().any(|a| !a.starts_with('-'));
    match words[..] {
        ["pwd"] | ["echo", ..] => true,
        [program, "--version"] => VERSIONED.contains(&program),
        ["ls", ref args @ ..] => args.iter().all(|arg| match arg.strip_prefix('-') {
            Some(flags) => flags.chars().all(|c| "1aAhlrRSt".contains(c)),
            None => is_plain_file(arg),
        }),
        ["cat", ref args @ ..] => names_a_file(args) && files(args, &["-n"]),
        ["wc", ref args @ ..] => names_a_file(args) && files(args, &["-l", "-c", "-w"]),
        ["head" | "tail", "-n", lines, file] => is_count(lines) && is_plain_file(file),
        ["head" | "tail", lines, file] => is_minus_count(lines) && is_plain_file(file),
        ["head" | "tail", file] => is_plain_file(file),
        ["grep", ref args @ ..] => greps(args, true),
        ["git", "-C", folder, ref args @ ..] => here(folder) && reads_git(args),
        ["git", ref args @ ..] => reads_git(args),
        [cmdlet, ref args @ ..] if cmdlet.eq_ignore_ascii_case("Get-Location") => args.is_empty(),
        [cmdlet, ref args @ ..] if cmdlet.eq_ignore_ascii_case("Get-ChildItem") => files(
            args,
            &["-Force", "-Recurse", "-Name", "-File", "-Directory"],
        ),
        [cmdlet, file, ref args @ ..] if cmdlet.eq_ignore_ascii_case("Get-Content") => {
            is_plain_file(file)
                && match args {
                    [] | ["-Raw"] => true,
                    ["-TotalCount" | "-Tail", lines] => is_count(lines),
                    _ => false,
                }
        }
        _ => false,
    }
}

// Only for commands that never print a file's contents: a glob could reach a denied one.
fn without_globs(step: &str) -> String {
    let words = step.trim().split(' ');
    if !words.clone().next().is_some_and(|w| w == "ls" || w == "wc") {
        return step.to_string();
    }
    let words: Vec<&str> = words
        .map(|word| if is_plain_glob(word) { "x" } else { word })
        .collect();
    words.join(" ")
}

fn is_plain_glob(word: &str) -> bool {
    let in_a_folder = word.split_once('*').is_some_and(|(at, _)| at.contains('/'));
    in_a_folder
        && !word
            .split('/')
            .any(|p| p.starts_with('.') && p.contains('*'))
        && is_plain_file(&word.replace('*', "x"))
}

fn reads_git(args: &[&str]) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._/-:^~".contains(c);
    let Some((command, args)) = args.split_first() else {
        return false;
    };
    GIT_READS.contains(command)
        && args.iter().all(|word| {
            if word.starts_with('-') {
                GIT_READ_OPTIONS.contains(word) || is_minus_count(word)
            } else {
                word.chars().all(plain) && inside_the_folder(word)
            }
        })
}

fn inside_the_folder(word: &str) -> bool {
    let drive = word.as_bytes().get(1) == Some(&b':');
    !drive && !word.starts_with(['/', '~']) && !word.split(['/', ':']).any(|part| part == "..")
}

// Windows opens the same file as `KEY.` or `key~1`, and PowerShell reads `env:X`: they would dodge a deny rule.
fn is_plain_file(word: &str) -> bool {
    let path = word.strip_prefix("./").unwrap_or(word);
    let path = path.strip_suffix('/').unwrap_or(path);
    let plain = |c: char| c.is_ascii_alphanumeric() || "._/-".contains(c);
    word == "."
        || (!word.starts_with('-')
            && path.chars().all(plain)
            && path
                .split('/')
                .all(|part| !part.is_empty() && !part.ends_with('.')))
}

fn same_folder(a: &str, b: &str) -> bool {
    let plain = |path: &str| {
        if !cfg!(windows) {
            return path.trim_end_matches('/').to_string();
        }
        let path = path.replace('\\', "/").to_ascii_lowercase();
        let path = path.strip_prefix("//?/").unwrap_or(&path);
        let path = path.trim_end_matches('/');
        match path.as_bytes() {
            [b'/', drive, b'/', ..] if drive.is_ascii_alphabetic() => {
                format!("{}:{}", *drive as char, &path[2..])
            }
            _ => path.to_string(),
        }
    };
    plain(a) == plain(b)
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
            workdir: None,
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
            "cat -n src/lib.rs | head -40; wc -l ./src/lib.rs",
            "head -n 20 README.md && tail -5 a.py; grep -n \"fn main\" src/main.rs",
            "python --version || py --version",
            "git ls-files notas && wc -l notas/* notas/tests/*.py 2>/dev/null",
            "ls -la notas/*.py",
            "echo \"== status ==\" && git diff | grep -v x",
            "Get-Location; Get-ChildItem -Force | Select-Object Name; Get-Content a.py -Tail 5",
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
            "ls ..",
            "ls /etc",
            "ls ~",
            "ls --color=x",
            "cat",
            "cat /etc/passwd",
            "cat ../x",
            "cat ~/x",
            "cat a//b",
            "cat C:/x",
            "cat x*",
            "cat notas/*",
            "head -5 notas/*",
            "grep x notas/*",
            "wc -l *",
            "wc -l ../*",
            "wc -l notas/.*",
            "wc -l notas/*/../x",
            "ls /etc/*",
            "ls notas/* > x",
            "cat x > y",
            "cat env:TOKEN",
            "ls env:",
            "Get-Content env:TOKEN",
            "Get-ChildItem env:",
            "Get-Content a -Wait",
            "Get-ChildItem | Select-Object { curl x }",
            "Get-ChildItem | ForEach-Object Delete",
            "grep x",
            "grep -r x .",
            "grep -f x y",
            "grep x a | xargs rm",
            "echo \"$(curl x)\"",
            "echo \"a\"b",
            "echo (curl x)",
            "curl --version",
            "python --version x",
            "cd x && git status",
            "cd C:/work/app && git status",
            "git -C C:/work/app status",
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
    fn going_to_its_own_folder_needs_no_approval() {
        let policy = Policy {
            workdir: Some("C:/Work/app one".into()),
            allow_commands: vec!["cargo test".into()],
            deny: vec!["/secrets/".into(), ".env".into()],
            ..Policy::default()
        };
        let mut allowed = vec![
            "cd \"C:/Work/app one\" && git status --short",
            "Set-Location 'C:/Work/app one'; cargo test 2>&1 | tail -5",
            "Set-Location -LiteralPath 'C:/Work/app one/'; pwd",
            "git -C \"C:/Work/app one\" log --oneline -3",
            "cargo test -q && git diff --stat",
        ];
        if cfg!(windows) {
            allowed.extend(["cd \"c:\\work\\APP one\"", "cd '/c/work/app one' && ls"]);
        }
        for command in allowed {
            assert_eq!(
                policy.decide(Class::Execute, command),
                Decision::Allow,
                "{command}"
            );
        }
        for command in [
            "cd \"C:/Work/app one/..\" && git status",
            "cd \"C:/Work/app one\" && curl x",
            "cd \"C:/Work/app one\" && cd secrets && cat key",
            "cat secrets/key",
            "cat SECRETS/key",
            "cat .ENV",
            "cat \"sec\"rets/key",
            "cargo test (curl x)",
            "cargo test \"a; curl x\"",
            "cargo test | sh",
            "cargo test & curl x",
        ] {
            assert_eq!(
                policy.decide(Class::Execute, command),
                Decision::Ask,
                "{command}"
            );
        }
        let read_only = Policy {
            read_only: true,
            ..policy
        };
        assert!(matches!(
            read_only.decide(Class::Execute, "cargo test | tail -5"),
            Decision::Deny(_)
        ));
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
