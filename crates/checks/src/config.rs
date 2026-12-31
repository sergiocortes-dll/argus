use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const CHECKS_DIR: &str = "checks";
pub const JOURNEYS_DIR: &str = ".argus/journeys";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub run: String,
    pub unless: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub name: String,
    pub run: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default = "timeout")]
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Web {
    pub name: String,
    pub run: String,
    #[serde(default = "url")]
    pub url: String,
    #[serde(default = "journeys")]
    pub journeys: String,
    #[serde(default = "ready")]
    pub ready_secs: u64,
    #[serde(default = "wait")]
    pub wait_secs: u64,
    #[serde(default = "width")]
    pub width: u32,
    #[serde(default = "height")]
    pub height: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub setup: Option<Setup>,
    #[serde(default)]
    pub code: Vec<Command>,
    #[serde(default)]
    pub tests: Vec<Command>,
    #[serde(default)]
    pub web: Vec<Web>,
}

fn timeout() -> u64 {
    600
}

fn url() -> String {
    "http://127.0.0.1:{port}".into()
}

fn journeys() -> String {
    JOURNEYS_DIR.into()
}

fn ready() -> u64 {
    60
}

fn wait() -> u64 {
    5
}

fn width() -> u32 {
    1280
}

fn height() -> u32 {
    720
}

pub fn path(team_root: &Path, repo: &str) -> PathBuf {
    team_root.join(CHECKS_DIR).join(format!("{repo}.toml"))
}

pub fn load(team_root: &Path, repo: &str) -> Result<Option<Config>> {
    let path = path(team_root, repo);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| path.display().to_string()),
    };
    parse(&text)
        .map(Some)
        .with_context(|| path.display().to_string())
}

pub fn parse(text: &str) -> Result<Config> {
    let config: Config = toml::from_str(text)?;
    let mut names = Vec::new();
    let commands = config.code.iter().chain(&config.tests).map(|c| &c.name);
    for name in commands.chain(config.web.iter().map(|w| &w.name)) {
        let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ');
        if name.trim().is_empty() || !name.chars().all(plain) {
            bail!("{name:?}: names use letters, numbers, '.', '-', '_' and spaces");
        }
        if names.contains(&name) {
            bail!("{name:?} is declared twice");
        }
        names.push(name);
    }
    if let Some(command) = config.code.iter().find(|c| !c.files.is_empty()) {
        bail!("{:?}: files belongs to [[tests]]", command.name);
    }
    for web in &config.web {
        let inside = Path::new(&web.journeys)
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir));
        if !inside {
            bail!("{:?}: journeys is a folder of the repository", web.name);
        }
        let host = crate::address(&web.url.replace("{port}", "1"))?.0;
        if !matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]") {
            bail!("{:?}: url must be on this computer, not {host}", web.name);
        }
    }
    Ok(config)
}

// What `argus check init` writes: a start to edit, from the files at the top of the repository.
pub fn propose(repo: &Path) -> String {
    let has = |name: &str| repo.join(name).exists();
    let mut out = String::from(
        "# How Argus checks this repository. Agents cannot edit this file.\n# Format: docs/checks.md in the Argus repository.\n",
    );
    let mut add = |kind: &str, name: &str, run: &str, files: &str| {
        out.push_str(&format!("\n[[{kind}]]\nname = \"{name}\"\nrun = '{run}'\n"));
        if !files.is_empty() {
            out.push_str(&format!("files = [{files}]\n"));
        }
    };
    if has("Cargo.toml") {
        add("code", "format", "cargo fmt --all --check", "");
        add(
            "code",
            "clippy",
            "cargo clippy --workspace --all-targets -- -D warnings -W clippy::cognitive_complexity",
            "",
        );
        add(
            "tests",
            "cargo",
            "cargo test --workspace",
            "\"**/tests/**\"",
        );
    }
    let package = std::fs::read_to_string(repo.join("package.json")).unwrap_or_default();
    let package: serde_json::Value = serde_json::from_str(&package).unwrap_or_default();
    let manager = if has("pnpm-lock.yaml") {
        "pnpm"
    } else if has("yarn.lock") {
        "yarn"
    } else {
        "npm"
    };
    let script = |name: &str| package["scripts"][name].is_string();
    for name in ["lint", "typecheck", "build"] {
        if script(name) {
            add("code", name, &format!("{manager} run {name}"), "");
        }
    }
    if script("test") {
        let files = "\"**/*.test.*\", \"**/*.spec.*\"";
        add("tests", "unit", &format!("{manager} run test"), files);
    }
    let python = ["pyproject.toml", "requirements.txt", "setup.py"]
        .iter()
        .any(|name| has(name))
        || has_python(repo, 2);
    if python {
        let python = if cfg!(windows) { "python" } else { "python3" };
        let run = format!("{python} -m unittest");
        add("tests", "python", &run, "\"**/test_*.py\"");
    }
    if package.is_object() {
        let install = if manager == "npm" { "ci" } else { "install" };
        out.push_str(&format!(
            "\n[setup]\nrun = '{manager} {install}'\nunless = \"node_modules\"\n"
        ));
    }
    let web = ["dev", "start"].into_iter().find(|name| script(name));
    let run = web.map(|name| format!("{manager} run {name}"));
    let (run, mark) = match run {
        Some(run) => (run, ""),
        None => (
            "python -m http.server {port} --bind 127.0.0.1".to_string(),
            "# ",
        ),
    };
    out.push_str(&format!(
        "\n# A web app: Argus opens it and follows the journeys in {JOURNEYS_DIR}/*.journey.\n# {{port}} is a free port, also given as the variable PORT.\n{mark}[[web]]\n{mark}name = \"app\"\n{mark}run = '{run}'\n"
    ));
    out
}

fn has_python(dir: &Path, depth: u32) -> bool {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|e| e.path()).any(|path| {
        let hidden = path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'));
        path.extension().is_some_and(|e| e == "py")
            || (depth > 0 && !hidden && path.is_dir() && has_python(&path, depth - 1))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_definition_has_defaults_and_its_mistakes_are_explained() {
        let config = parse("[[web]]\nname = 'app'\nrun = 'serve {port}'").unwrap();
        assert_eq!(config.web[0].journeys, JOURNEYS_DIR);
        assert_eq!((config.web[0].width, config.web[0].height), (1280, 720));
        let web = "[[web]]\nname = 'a'\nrun = 'x'\n";
        for (text, expected) in [
            (
                "[[code]]\nname = 'a'\nrun = 'x'\nfiles = ['b']".to_string(),
                "belongs to",
            ),
            ("[[code]]\nname = 'a/b'\nrun = 'x'".to_string(), "names use"),
            (
                "[[code]]\nname = 'a'\nrun = 'x'\n[[tests]]\nname = 'a'\nrun = 'x'".to_string(),
                "twice",
            ),
            (
                format!("{web}journeys = '../x'"),
                "folder of the repository",
            ),
            (
                format!("{web}url = 'http://example.com'"),
                "on this computer",
            ),
            (format!("{web}colour = 1"), "unknown field"),
        ] {
            let error = format!("{:#}", parse(&text).unwrap_err());
            assert!(error.contains(expected), "{text}: {error}");
        }
    }

    #[test]
    fn a_proposal_is_a_valid_definition() {
        let dir = std::env::temp_dir().join(format!("argus-propose-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("tool")).unwrap();
        assert_eq!(parse(&propose(&dir)).unwrap(), Config::default());
        std::fs::write(dir.join("tool/test_a.py"), "").unwrap();
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
        let scripts = r#"{"scripts": {"lint": "x", "test": "x", "dev": "x"}}"#;
        std::fs::write(dir.join("package.json"), scripts).unwrap();
        let config = parse(&propose(&dir)).unwrap();
        let names = |list: &[Command]| list.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&config.code), ["format", "clippy", "lint"]);
        assert_eq!(names(&config.tests), ["cargo", "unit", "python"]);
        assert_eq!(config.web[0].run, "npm run dev");
        assert_eq!(config.setup.unwrap().run, "npm ci");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
