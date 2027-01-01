use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use anyhow::{Context, Result, bail};
use pipelines::{Pipeline, RunStore, State};

pub(crate) type Parts = BTreeMap<String, String>;

// The items under `# Work` of the spec: `- <repository>: what it must do`.
pub(crate) fn parts(spec: &str, repositories: &[String]) -> Result<Parts> {
    let mut found = Parts::new();
    let mut open: Option<String> = None;
    let work = spec.lines().skip_while(|line| {
        !line
            .strip_prefix("# ")
            .is_some_and(|title| title.trim().eq_ignore_ascii_case("work"))
    });
    for line in work.skip(1).take_while(|line| !line.starts_with("# ")) {
        let item = line.strip_prefix("- ").or(line.strip_prefix("* "));
        let named = item.and_then(|item| item.split_once(':'));
        if let Some((name, text)) = named {
            // What follows the name, such as "(branch main)", is a remark.
            let name = name.split_whitespace().next().unwrap_or_default();
            let name = name.trim_matches(['*', '`']);
            let known = repositories.iter().find(|r| r.eq_ignore_ascii_case(name));
            let known = known.with_context(|| {
                let all = repositories.join(", ");
                format!("the team has no repository {name:?} ({all}); send the spec back")
            })?;
            let text = text.trim_start_matches("**").trim();
            let part = found.entry(known.clone()).or_default();
            part.push_str(text);
            part.push('\n');
            open = Some(known.clone());
        } else if let Some(part) = open.as_ref().and_then(|name| found.get_mut(name)) {
            part.push_str(line);
            part.push('\n');
        }
    }
    if found.is_empty() {
        bail!("the spec has no repository under `# Work`; send it back");
    }
    Ok(found)
}

// Everything that was said, word for word: a summary would lose what matters.
pub(crate) fn instruction(state: &State, spec: &str, parts: &Parts, repository: &str) -> String {
    let own = parts.get(repository).map_or("", |part| part.trim());
    let first = own.lines().next().unwrap_or_default();
    let mut text = format!(
        "{repository}: {first}\n\nBuild the part of {repository} in this work. Other people build the other repositories at the same time.\n\n## The request, word for word\n\n{}\n",
        state.instruction.trim()
    );
    let answers = state.decisions.iter().filter_map(|d| d.feedback.as_deref());
    let answers: Vec<&str> = answers.filter(|answer| !answer.is_empty()).collect();
    if !answers.is_empty() {
        text.push_str(&format!(
            "\n## What the person answered\n\n{}\n",
            answers.join("\n\n")
        ));
    }
    text.push_str(&format!(
        "\n## The approved spec and the part of each repository\n\n{}\n\nIf the spec does not answer something, ask the tasker who wrote it with the tasker.ask tool; its run is {}.",
        spec.trim(),
        state.id
    ));
    text
}

fn inputs(pipeline: &Pipeline, task: &str, repository: &str, folder: &Path) -> Vec<String> {
    let value = |input: &pipelines::Input| match input.name.as_str() {
        _ if pipeline.is_folder(input) => Some(folder.to_string_lossy().into_owned()),
        "task" => Some(task.to_string()),
        "repo" => Some(repository.to_string()),
        _ => None,
    };
    let given = pipeline.inputs.iter();
    given
        .filter_map(|input| Some(format!("{}={}", input.name, value(input)?)))
        .collect()
}

pub(crate) struct Job<'a> {
    pub home: &'a Path,
    pub root: &'a Path,
    pub team: &'a str,
    pub task: &'a str,
    pub then: &'a str,
}

pub(crate) fn start(
    job: &Job,
    state: &State,
    parts: &Parts,
    spec: &str,
    folders: &BTreeMap<String, PathBuf>,
) -> Result<()> {
    let pipeline = pipelines::find(job.root, job.then)?;
    let notes = RunStore::new(job.root).evidence_dir(&state.id)?;
    std::fs::create_dir_all(&notes)?;
    let mut started: Vec<(&String, PathBuf, Child)> = Vec::new();
    for (repository, folder) in folders {
        let done = notes.join(format!("{repository}.run"));
        if let Ok(run) = std::fs::read_to_string(&done) {
            println!("{repository} already has its run {}", run.trim());
            continue;
        }
        let file = notes.join(format!("{repository}.md"));
        std::fs::write(&file, instruction(state, spec, parts, repository))?;
        let child = Command::new(std::env::current_exe()?)
            .args(["pipeline", "start", job.then])
            .args(inputs(&pipeline, job.task, repository, folder))
            .arg("--instruction-file")
            .arg(&file)
            .args(["--team", job.team])
            .env("ARGUS_HOME", job.home)
            .env_remove(actions::OUTPUT_VAR)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        started.push((repository, done, child));
    }
    let waits: Vec<_> = started
        .into_iter()
        .map(|(repository, done, child)| {
            let wait = std::thread::spawn(move || child.wait_with_output());
            (repository, done, wait)
        })
        .collect();
    let mut failed = Vec::new();
    for (repository, done, wait) in waits {
        let output = wait
            .join()
            .map_err(|_| anyhow::anyhow!("a run panicked"))??;
        let text = String::from_utf8_lossy(&output.stdout);
        let run = text
            .lines()
            .find_map(|line| line.strip_prefix("pipeline run "));
        match run {
            Some(run) => {
                std::fs::write(&done, run.trim())?;
                let end = if output.status.success() {
                    "its plan waits for you"
                } else {
                    "it stopped; open it to see why and retry it"
                };
                println!("{repository}: run {} started, {end}", run.trim());
            }
            None => {
                let error = String::from_utf8_lossy(&output.stderr);
                failed.push(format!("{repository}: {}", error.trim()));
            }
        }
    }
    if !failed.is_empty() {
        bail!("could not start {}", failed.join("\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "# Spec\nLog in.\n- api: not this one\n\n# Work\n- **API**: serve POST /login\n  with a token (FR-001)\n- `web` (rama `main`): the form\n";

    fn repositories() -> Vec<String> {
        vec!["api".into(), "web".into(), "db".into()]
    }

    #[test]
    fn the_spec_says_what_each_repository_does() {
        let parts = parts(SPEC, &repositories()).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts["api"], "serve POST /login\n  with a token (FR-001)\n");
        assert_eq!(parts["web"], "the form\n");
        let error = super::parts("# Work\n- mobile: x", &repositories()).unwrap_err();
        assert!(error.to_string().contains("no repository \"mobile\""));
        assert!(super::parts("# Spec\n- api: x", &repositories()).is_err());
    }

    #[test]
    fn each_implementer_gets_everything_that_was_said() {
        let state: State = serde_json::from_value(serde_json::json!({
            "id": "p1", "pipeline": "split", "instruction": "People must log in.", "vars": {}, "next": 1,
            "status": "running", "reason": null, "history": [],
            "decisions": [
                {"stage": "spec", "feedback": "1. Tokens last a day", "at": 1},
                {"stage": "spec", "feedback": null, "at": 2},
            ],
        }))
        .unwrap();
        let parts = parts(SPEC, &repositories()).unwrap();
        let text = instruction(&state, SPEC, &parts, "web");
        assert!(text.starts_with("web: the form\n"));
        for said in [
            "People must log in.",
            "Tokens last a day",
            SPEC.trim(),
            "its run is p1",
        ] {
            assert!(text.contains(said), "{said}");
        }
    }
}
