use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(file: &str) -> String {
    std::fs::read_to_string(root().join(file)).unwrap_or_else(|e| panic!("{file}: {e}"))
}

#[test]
fn the_documents_speak_of_this_version() {
    let version = env!("CARGO_PKG_VERSION");
    let minor = version.rsplit_once('.').unwrap().0;
    assert!(read("README.md").contains(&format!("(v{minor})")));
    assert!(read("PLAN.md").contains(&format!("v{version}")));
    assert!(read("CLAUDE.md").contains(&format!("v{version}")));
    assert!(read("packaging/notes.md").starts_with("## "));
}

#[test]
fn the_files_the_readme_links_to_exist() {
    let readme = read("README.md");
    let links = readme
        .split("](")
        .skip(1)
        .filter_map(|l| l.split(')').next());
    for link in links.filter(|link| !link.starts_with("http")) {
        assert!(root().join(link).exists(), "{link}");
    }
}

#[test]
fn the_commands_of_the_readme_are_in_the_help() {
    let help = Command::new(env!("CARGO_BIN_EXE_argus"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&help.stdout).into_owned();
    let readme = read("README.md");
    let commands: Vec<&str> = readme
        .lines()
        .filter_map(|line| line.trim().strip_prefix("argus "))
        .collect();
    assert!(commands.len() > 5, "{commands:?}");
    for command in commands {
        let (group, verb) = command.split_once(' ').unwrap();
        let verb = verb.split(' ').next().unwrap();
        let known = help.lines().any(|line| {
            let line = line.trim().strip_prefix("argus ").unwrap_or_default();
            let verbs = line.strip_prefix(group).unwrap_or_default();
            verbs.split(' ').any(|word| word == verb)
        });
        assert!(known, "{command}: not in the help");
    }
}
