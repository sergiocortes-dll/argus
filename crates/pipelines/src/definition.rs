use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::PIPELINES_DIR;
use crate::template::names;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    pub default: Option<String>,
    #[serde(default)]
    pub folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Agent {
        prompt: String,
        role: Option<String>,
        profile: Option<String>,
        read_only: bool,
    },
    Action {
        action: String,
        inputs: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stage {
    pub name: String,
    pub step: Step,
    pub cwd: Option<String>,
    pub gate: Option<String>,
    pub back: Option<String>,
    pub save: Option<String>,
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    pub name: String,
    pub description: String,
    pub inputs: Vec<Input>,
    pub stages: Vec<Stage>,
    pub reply_on_review: bool,
}

impl Pipeline {
    pub fn is_folder(&self, input: &Input) -> bool {
        let reference = format!("{{{}}}", input.name);
        input.folder
            || self
                .stages
                .iter()
                .any(|s| s.cwd.as_deref() == Some(reference.as_str()))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    description: String,
    #[serde(default)]
    inputs: Vec<Input>,
    stages: Vec<StageFile>,
    #[serde(default = "yes")]
    reply_on_review: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StageFile {
    name: String,
    prompt: Option<String>,
    role: Option<String>,
    profile: Option<String>,
    #[serde(default)]
    read_only: bool,
    action: Option<String>,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    cwd: Option<String>,
    gate: Option<String>,
    back: Option<String>,
    save: Option<String>,
    #[serde(default)]
    optional: bool,
}

pub fn pipelines_dir(team_root: &Path) -> PathBuf {
    team_root.join(PIPELINES_DIR)
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

pub fn parse(name: &str, text: &str) -> Result<Pipeline> {
    if !valid_name(name) {
        bail!("{name}: names use a-z, 0-9, '.', '-' and '_'");
    }
    let file: File = toml::from_str(text).with_context(|| format!("{name}.toml"))?;
    if file.stages.is_empty() {
        bail!("{name}: a pipeline needs at least one stage");
    }
    let mut known: BTreeSet<String> = [
        "instruction",
        "team_root",
        "pipeline",
        "evidence",
        "feedback",
        "issue",
        "issue_title",
        "issue_url",
        crate::run::RECENT_COMMITS,
        crate::run::DOCUMENT_FORMAT,
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    for input in &file.inputs {
        if !known.insert(input.name.clone()) {
            bail!("{name}: input {} is declared twice or reserved", input.name);
        }
    }
    let mut stages = Vec::new();
    let mut seen = BTreeSet::new();
    for stage in file.stages {
        let label = format!("{name}: stage {}", stage.name);
        if !valid_name(&stage.name) || !seen.insert(stage.name.clone()) {
            bail!("{label}: stage names are unique and use a-z, 0-9, '.', '-' and '_'");
        }
        let step = match (stage.prompt, stage.action) {
            (Some(prompt), None) => {
                if !stage.inputs.is_empty() {
                    bail!("{label}: inputs belong to action stages");
                }
                Step::Agent {
                    prompt,
                    role: stage.role,
                    profile: stage.profile,
                    read_only: stage.read_only,
                }
            }
            (None, Some(action)) => {
                if stage.role.is_some() || stage.profile.is_some() || stage.read_only {
                    bail!("{label}: role, profile and read_only belong to agent stages");
                }
                Step::Action {
                    action,
                    inputs: stage.inputs,
                }
            }
            _ => bail!("{label}: give either prompt (an agent stage) or action"),
        };
        if let Some(back) = &stage.back {
            if stage.gate.is_none() && matches!(step, Step::Agent { .. }) {
                bail!("{label}: back needs a gate in an agent stage");
            }
            let earlier = stages
                .iter()
                .any(|s: &Stage| &s.name == back && matches!(s.step, Step::Agent { .. }));
            if !earlier && (back != &stage.name || stage.gate.is_none()) {
                bail!("{label}: back must name this or an earlier agent stage");
            }
        }
        let mut texts: Vec<&str> = stage
            .cwd
            .iter()
            .chain(stage.save.iter())
            .map(String::as_str)
            .collect();
        match &step {
            Step::Agent { prompt, .. } => texts.push(prompt),
            Step::Action { inputs, .. } => texts.extend(inputs.values().map(String::as_str)),
        }
        for text in texts {
            for var in names(text) {
                let well_formed = !var.is_empty()
                    && var.chars().all(|c| {
                        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.')
                    });
                let later_stage = var
                    .strip_suffix(".output")
                    .or_else(|| var.strip_suffix(".result"))
                    .is_some_and(|stage_name| !known.contains(&var) && !seen.contains(stage_name));
                let no_agent =
                    (var.ends_with(".pr") || var.ends_with(".title")) && !known.contains(&var);
                if !well_formed || later_stage || no_agent {
                    bail!("{label}: {{{var}}} is not a variable available here");
                }
            }
        }
        known.insert(format!("{}.output", stage.name));
        known.insert(format!("{}.result", stage.name));
        if matches!(step, Step::Agent { .. }) {
            known.insert(format!("{}.pr", stage.name));
            known.insert(format!("{}.title", stage.name));
        }
        stages.push(Stage {
            name: stage.name,
            step,
            cwd: stage.cwd,
            gate: stage.gate.filter(|g| !g.trim().is_empty()),
            back: stage.back,
            save: stage.save,
            optional: stage.optional,
        });
    }
    Ok(Pipeline {
        name: name.to_string(),
        description: file.description,
        inputs: file.inputs,
        stages,
        reply_on_review: file.reply_on_review,
    })
}

pub fn discover(team_root: &Path) -> (Vec<Pipeline>, Vec<String>) {
    let mut found = Vec::new();
    let mut errors = Vec::new();
    let Ok(entries) = fs::read_dir(pipelines_dir(team_root)) else {
        return (found, errors);
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        match fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|text| parse(&name, &text))
        {
            Ok(pipeline) => found.push(pipeline),
            Err(error) => errors.push(format!("{error:#}")),
        }
    }
    (found, errors)
}

pub fn find(team_root: &Path, name: &str) -> Result<Pipeline> {
    if !valid_name(name) {
        bail!("no pipeline named {name:?}");
    }
    let path = pipelines_dir(team_root).join(format!("{name}.toml"));
    let text = fs::read_to_string(&path)
        .with_context(|| format!("no pipeline named {name:?} ({})", path.display()))?;
    parse(name, &text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_parse() {
        for (name, text) in crate::TEMPLATES {
            parse(name, text).unwrap();
        }
    }

    #[test]
    fn bad_definitions_are_explained() {
        let cases = [
            ("description = 'x'\nstages = []", "at least one stage"),
            ("description = 'x'\n[[stages]]\nname = 'a'", "either prompt"),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\nprompt = 'p'\naction = 'b'",
                "either prompt",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\naction = 'b'\nrole = 'r'",
                "belong to agent",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\nprompt = '{Nope!}'",
                "not a variable",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\nprompt = '{b.output}'\n[[stages]]\nname = 'b'\nprompt = 'q'",
                "not a variable",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\naction = 'b'\n[[stages]]\nname = 'c'\nprompt = '{a.pr}'",
                "not a variable",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\naction = 'b'\n[[stages]]\nname = 'c'\nprompt = '{a.title}'",
                "not a variable",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\nprompt = 'p'\n[[stages]]\nname = 'a'\nprompt = 'q'",
                "unique",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\nprompt = 'p'\ngate = 'ok?'\nback = 'z'",
                "earlier agent stage",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\nprompt = 'p'\nback = 'a'",
                "needs a gate",
            ),
            (
                "description = 'x'\n[[stages]]\nname = 'a'\naction = 'b'\nback = 'a'",
                "earlier agent stage",
            ),
            (
                "description = 'x'\ncolour = 1\n[[stages]]\nname = 'a'\nprompt = 'p'",
                "unknown field",
            ),
        ];
        for (text, expected) in cases {
            let error = format!("{:#}", parse("t", text).unwrap_err());
            assert!(error.contains(expected), "{text}: {error}");
        }
        assert!(parse("Bad", "description='x'").is_err());
    }
}
