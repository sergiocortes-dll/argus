use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::team_file::team_file;

const MAX_RULE_FILES: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentRules {
    pub read_only: bool,
    pub deny: Vec<String>,
    pub allow_commands: Vec<String>,
    pub allow_actions: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
struct Wrapper {
    #[serde(default)]
    agent: Option<toml::Value>,
}

pub fn load_agent_rules(root: &Path) -> Result<AgentRules> {
    let path = team_file(root);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(AgentRules::default()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let wrapper: Wrapper =
        toml::from_str(&text).with_context(|| format!("{} is not valid TOML", path.display()))?;
    let mut rules: AgentRules = match wrapper.agent {
        None => AgentRules::default(),
        Some(value) => value
            .try_into()
            .with_context(|| format!("[agent] in {}", path.display()))?,
    };
    if declares_checks(root) || rules.allow_actions.iter().any(|a| a == "verify") {
        rules.allow_actions.push("checks.run".into());
    }
    if root.join("docs").is_dir() {
        rules
            .allow_actions
            .extend(["docs.find".into(), "docs.read".into(), "tasker.ask".into()]);
    }
    Ok(rules)
}

// The team wrote these commands for its agents to run, so they need no other permission.
fn declares_checks(root: &Path) -> bool {
    let entries = fs::read_dir(root.join("checks")).into_iter().flatten();
    entries
        .flatten()
        .any(|entry| entry.path().extension().is_some_and(|e| e == "toml"))
}

pub fn load_rule_files(root: &Path) -> Vec<(String, String)> {
    let dir = root.join("rules");
    let mut found = Vec::new();
    let mut stack = vec![dir.clone()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
            {
                found.push(path);
            }
        }
    }
    found.sort();
    found
        .into_iter()
        .take(MAX_RULE_FILES)
        .filter_map(|path| {
            let text = fs::read_to_string(&path).ok()?;
            let name = path
                .strip_prefix(&dir)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            Some((name, text))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("argus-agent-file-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_the_agent_section_and_defaults_without_it() {
        let dir = temp("section");
        assert_eq!(load_agent_rules(&dir).unwrap(), AgentRules::default());
        fs::write(dir.join("team.toml"), "name = \"a\"\n").unwrap();
        assert_eq!(load_agent_rules(&dir).unwrap(), AgentRules::default());
        fs::write(
            dir.join("team.toml"),
            "name = \"a\"\n[agent]\nread_only = true\ndeny = [\"rm -rf\"]\nallow_commands = [\"cargo test\"]\n",
        )
        .unwrap();
        assert_eq!(
            load_agent_rules(&dir).unwrap(),
            AgentRules {
                read_only: true,
                deny: vec!["rm -rf".into()],
                allow_commands: vec!["cargo test".into()],
                allow_actions: Vec::new(),
            }
        );
        fs::create_dir_all(dir.join("checks")).unwrap();
        assert!(load_agent_rules(&dir).unwrap().allow_actions.is_empty());
        fs::write(dir.join("checks/app.toml"), "").unwrap();
        assert_eq!(
            load_agent_rules(&dir).unwrap().allow_actions,
            ["checks.run"]
        );
        fs::create_dir_all(dir.join("docs")).unwrap();
        assert_eq!(
            load_agent_rules(&dir).unwrap().allow_actions,
            ["checks.run", "docs.find", "docs.read", "tasker.ask"]
        );
        fs::write(dir.join("team.toml"), "[agent]\nreadonly = true\n").unwrap();
        assert!(load_agent_rules(&dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_markdown_rules_in_order() {
        let dir = temp("rules");
        fs::create_dir_all(dir.join("rules/sub")).unwrap();
        fs::write(dir.join("rules/b.md"), "B").unwrap();
        fs::write(dir.join("rules/a.md"), "A").unwrap();
        fs::write(dir.join("rules/sub/c.MD"), "C").unwrap();
        fs::write(dir.join("rules/notes.txt"), "skip").unwrap();
        assert_eq!(
            load_rule_files(&dir),
            vec![
                ("a.md".to_string(), "A".to_string()),
                ("b.md".to_string(), "B".to_string()),
                ("sub/c.MD".to_string(), "C".to_string()),
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
