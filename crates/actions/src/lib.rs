mod tool;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use llm::Cancel;
use serde::Deserialize;

pub use tool::ActionTool;

pub const ACTIONS_DIR: &str = "actions";
const DEFAULT_TIMEOUT: u64 = 600;
const MAX_TIMEOUT: u64 = 7200;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    description: String,
    run: String,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    inputs: Vec<Input>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Text(String),
    Input(String),
    Flag(String, String),
    Switch(String, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runner {
    Script(PathBuf),
    Program {
        program: PathBuf,
        args: Vec<Arg>,
        env: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub name: String,
    pub description: String,
    pub runner: Runner,
    pub timeout: Duration,
    pub read_only: bool,
    pub inputs: Vec<Input>,
}

pub fn read_only_names(actions: &[Action]) -> Vec<String> {
    let safe = actions.iter().filter(|a| a.read_only);
    safe.map(|a| a.name.clone()).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub ok: bool,
    pub output: String,
    pub duration: Duration,
    pub set: BTreeMap<String, String>,
}

pub const OUTPUT_VAR: &str = "ARGUS_OUTPUT";

fn read_output(path: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let _ = std::fs::remove_file(path);
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim_end().to_string()))
        .filter(|(k, _)| {
            !k.is_empty()
                && k.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
        .collect()
}

pub fn actions_dir(team_root: &Path) -> PathBuf {
    team_root.join(ACTIONS_DIR)
}

pub fn discover_with(team_root: &Path, builtins: Vec<Action>) -> (Vec<Action>, Vec<String>) {
    let (found, mut errors) = discover(team_root);
    let mut actions = builtins;
    for action in found {
        if actions.iter().any(|a| a.name == action.name) {
            errors.push(format!(
                "{}: the name is taken by a built-in action",
                action.name
            ));
        } else {
            actions.push(action);
        }
    }
    (actions, errors)
}

pub fn discover(team_root: &Path) -> (Vec<Action>, Vec<String>) {
    let dir = actions_dir(team_root);
    let Ok(entries) = fs::read_dir(&dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    paths.sort();
    let mut actions = Vec::new();
    let mut errors = Vec::new();
    for path in paths {
        match load(&dir, &path) {
            Ok(action) => actions.push(action),
            Err(error) => errors.push(format!("{}: {error:#}", path.display())),
        }
    }
    (actions, errors)
}

pub fn find(team_root: &Path, name: &str) -> Result<Action> {
    let (actions, errors) = discover(team_root);
    if let Some(action) = actions.into_iter().find(|a| a.name == name) {
        return Ok(action);
    }
    match errors
        .into_iter()
        .find(|e| e.contains(&format!("{name}.toml")))
    {
        Some(error) => bail!("{error}"),
        None => bail!(
            "no action named {name:?} in {}",
            actions_dir(team_root).display()
        ),
    }
}

fn load(dir: &Path, path: &Path) -> Result<Action> {
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !valid_name(&name) {
        bail!("action names use a-z, 0-9, '.', '-' and '_'");
    }
    let text = fs::read_to_string(path)?;
    let manifest: Manifest = toml::from_str(&text)?;
    let script = dir.join(&manifest.run);
    if manifest.run.contains("..") || Path::new(&manifest.run).is_absolute() {
        bail!("run must be a script inside {}", dir.display());
    }
    if !script.is_file() {
        bail!("script {} does not exist", script.display());
    }
    let mut seen = Vec::new();
    for input in &manifest.inputs {
        if !valid_name(&input.name) || input.name.contains('.') {
            bail!("input {:?}: names use a-z, 0-9, '-' and '_'", input.name);
        }
        if seen.contains(&input.name) {
            bail!("input {:?} is declared twice", input.name);
        }
        seen.push(input.name.clone());
    }
    Ok(Action {
        name,
        description: manifest.description,
        runner: Runner::Script(script),
        read_only: manifest.read_only,
        timeout: Duration::from_secs(
            manifest
                .timeout_secs
                .unwrap_or(DEFAULT_TIMEOUT)
                .clamp(1, MAX_TIMEOUT),
        ),
        inputs: manifest.inputs,
    })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '-' | '_'))
}

impl Action {
    pub fn resolve(&self, given: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
        if let Some(unknown) = given
            .keys()
            .find(|k| !self.inputs.iter().any(|i| &i.name == *k))
        {
            bail!("{} has no input {unknown:?}", self.name);
        }
        let mut values = BTreeMap::new();
        for input in &self.inputs {
            match given.get(&input.name).or(input.default.as_ref()) {
                Some(value) => {
                    values.insert(input.name.clone(), value.clone());
                }
                None if input.required => bail!("{} needs input {:?}", self.name, input.name),
                None => {}
            }
        }
        Ok(values)
    }

    pub fn run(
        &self,
        team_root: &Path,
        given: &BTreeMap<String, String>,
        cancel: &Cancel,
    ) -> Result<Outcome> {
        let values = self.resolve(given)?;
        let mut cmd = match &self.runner {
            Runner::Script(script) => interpreter(script),
            Runner::Program { program, args, env } => {
                let mut cmd = Command::new(program);
                for arg in args {
                    match arg {
                        Arg::Text(text) => {
                            cmd.arg(text);
                        }
                        Arg::Input(name) => {
                            cmd.arg(values.get(name).map_or("", String::as_str));
                        }
                        Arg::Switch(flag, name) => {
                            if values.get(name).is_some_and(|v| !v.is_empty()) {
                                cmd.arg(flag);
                            }
                        }
                        Arg::Flag(flag, name) => {
                            if let Some(value) = values.get(name).filter(|v| !v.is_empty()) {
                                cmd.args([flag, value]);
                            }
                        }
                    }
                }
                cmd.envs(env.iter().map(|(k, v)| (k, v)));
                cmd
            }
        };
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let output_file = std::env::temp_dir().join(format!(
            "argus-output-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_file(&output_file);
        cmd.current_dir(team_root)
            .env("ARGUS_TEAM_ROOT", team_root)
            .env(OUTPUT_VAR, &output_file);
        for (name, value) in &values {
            cmd.env(env_name(name), value);
        }
        let started = Instant::now();
        let result = agent_infra::run_process(cmd, self.timeout, cancel);
        let (ok, output) = match result {
            Ok(output) => (true, output),
            Err(output) => (false, output),
        };
        Ok(Outcome {
            ok,
            output,
            duration: started.elapsed(),
            set: read_output(&output_file),
        })
    }
}

pub fn env_name(input: &str) -> String {
    format!(
        "ARGUS_INPUT_{}",
        input.to_ascii_uppercase().replace('-', "_")
    )
}

fn interpreter(script: &Path) -> Command {
    let ext = script
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let mut cmd = match ext.as_str() {
        "ps1" if cfg!(windows) => {
            let mut cmd = Command::new("powershell.exe");
            cmd.args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ]);
            cmd
        }
        "ps1" => {
            let mut cmd = Command::new("pwsh");
            cmd.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"]);
            cmd
        }
        "sh" => Command::new("bash"),
        "py" => Command::new(if cfg!(windows) { "python" } else { "python3" }),
        "cmd" | "bat" => {
            let mut cmd = Command::new("cmd.exe");
            cmd.arg("/C");
            cmd
        }
        _ => return Command::new(script),
    };
    cmd.arg(script);
    cmd
}

pub fn parse_inputs(pairs: &[&str]) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for pair in pairs {
        let (key, value) = pair
            .split_once('=')
            .with_context(|| format!("expected name=value, got {pair:?}"))?;
        map.insert(key.to_string(), value.to_string());
    }
    Ok(map)
}
