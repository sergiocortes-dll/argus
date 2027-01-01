use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use pipelines::{State, Status};
use serde::{Deserialize, Serialize};

use crate::DOCS_DIR;
use crate::sections::{Section, split};

pub(crate) const RECORD: &str = "work.json";
const LOOSE: &str = "loose";
pub const DOCUMENTS: [&str; 5] = ["spec", "plan", "tasks", "decisions", "result"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    pub run: Option<String>,
    pub ok: bool,
}

// One instruction and everything that came from it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    pub id: String,
    pub title: String,
    pub instruction: String,
    pub pipeline: String,
    pub status: String,
    pub at: Option<u64>,
    #[serde(default)]
    pub task: Option<String>,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub issue: Option<String>,
    #[serde(default)]
    pub pull_request: Option<String>,
    #[serde(default)]
    pub steps: Vec<Step>,
    #[serde(default)]
    pub commits: Vec<Commit>,
    #[serde(default)]
    pub files: Vec<String>,
    // What Argus wrote in each document, to leave alone the ones a person has edited.
    #[serde(default)]
    pub written: BTreeMap<String, u64>,
}

impl Work {
    // Its folder from the root of the team.
    pub fn folder(&self) -> String {
        let task = self.task.as_deref().unwrap_or(LOOSE);
        format!("{DOCS_DIR}/{task}/{}", self.id)
    }

    pub fn documents(&self) -> impl Iterator<Item = (&'static str, String)> {
        let written = |name: &&str| self.written.contains_key(*name);
        DOCUMENTS
            .into_iter()
            .filter(written)
            .map(|name| (name, format!("{}/{name}.md", self.folder())))
    }

    pub fn pull_request_number(&self) -> Option<&str> {
        self.pull_request.as_deref()?.rsplit('/').next()
    }
}

// What only git and the team know about a run.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub task: Option<String>,
    pub repo: Option<String>,
    pub branch: Option<String>,
    pub commits: Vec<Commit>,
    pub files: Vec<String>,
}

// The stage whose reply became the pull request, with its title.
pub fn delivered_title(state: &State) -> Option<&str> {
    let mut stages = state.history.iter().rev().map(|record| &record.stage);
    let marked = |stage: &&String| {
        let output = state.vars.get(&format!("{stage}.output"));
        output.is_some_and(|output| output.lines().any(|l| l.trim() == "<pull-request>"))
    };
    let title = state.vars.get(&format!("{}.title", stages.find(marked)?))?;
    Some(title.as_str()).filter(|title| !title.is_empty())
}

fn read(path: &Path) -> Option<Work> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

pub(crate) fn folders(root: &Path) -> Vec<PathBuf> {
    let inside = |dir: PathBuf| {
        let entries = fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|entry| entry.path()).filter(|p| p.is_dir())
    };
    let tasks = inside(root.join(DOCS_DIR));
    let found = tasks.flat_map(inside);
    found.filter(|dir| dir.join(RECORD).is_file()).collect()
}

pub fn is_recorded(root: &Path, id: &str) -> bool {
    let named = |dir: &PathBuf| dir.file_name().is_some_and(|name| name == id);
    folders(root).iter().any(named)
}

pub fn works(root: &Path) -> Vec<Work> {
    let mut works: Vec<Work> = folders(root)
        .iter()
        .filter_map(|dir| read(&dir.join(RECORD)))
        .collect();
    works.sort_by(|a, b| b.id.cmp(&a.id));
    works
}

fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn day(at: u64) -> String {
    let (y, mo, d, h, mi, _) = runs::utc(at);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02} UTC")
}

fn quote(text: &str) -> String {
    let lines: Vec<String> = text.trim().lines().map(|l| format!("> {l}")).collect();
    lines.join("\n")
}

fn status(state: &State) -> &'static str {
    match state.status {
        Status::Running => "working",
        Status::Waiting => "waiting",
        Status::Done => "done",
        Status::Failed => "failed",
        Status::Rejected => "rejected",
    }
}

// Writes the documents of a run and its record. Safe to repeat.
pub fn record(root: &Path, state: &State, facts: Facts) -> Result<Work> {
    let previous = folders(root)
        .into_iter()
        .find(|dir| dir.file_name().is_some_and(|name| *name == *state.id));
    let old = previous.as_deref().and_then(|dir| read(&dir.join(RECORD)));
    let old = old.unwrap_or_default();
    let first = state.instruction.trim().lines().next().unwrap_or_default();
    let title = delivered_title(state).unwrap_or(first).to_string();
    let var = |name: &str| state.vars.get(name).filter(|v| !v.is_empty()).cloned();
    let mut commits = old.commits;
    for commit in facts.commits {
        if !commits.iter().any(|known| known.id == commit.id) {
            commits.push(commit);
        }
    }
    let mut work = Work {
        id: state.id.clone(),
        title,
        instruction: state.instruction.clone(),
        pipeline: state.pipeline.clone(),
        status: status(state).into(),
        at: state.history.last().map(|record| record.at),
        // The folder is named after the task, so it stays when the worktree is gone.
        task: old.task.or(facts.task),
        repo: facts.repo.or(old.repo),
        branch: facts.branch.or(old.branch),
        issue: var("issue_url"),
        pull_request: var("pr_url"),
        steps: state
            .history
            .iter()
            .filter(|record| !record.summary.starts_with("skipped"))
            .map(|record| Step {
                name: record.stage.clone(),
                run: record.run.clone(),
                ok: record.ok,
            })
            .collect(),
        commits,
        files: if facts.files.is_empty() {
            old.files
        } else {
            facts.files
        },
        written: old.written,
    };
    let dir = previous.unwrap_or_else(|| root.join(work.folder()));
    fs::create_dir_all(&dir).with_context(|| dir.display().to_string())?;
    for (name, text) in documents(state, &work) {
        let path = dir.join(format!("{name}.md"));
        let known = work.written.get(name).copied();
        let edited = fs::read_to_string(&path).is_ok_and(|now| Some(hash(&now)) != known);
        if !edited {
            fs::write(&path, &text)?;
            work.written.insert(name.into(), hash(&text));
        } else {
            work.written.entry(name.into()).or_default();
        }
    }
    let path = dir.join(RECORD);
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(&work)?)?;
    fs::rename(&tmp, &path)?;
    Ok(work)
}

fn documents(state: &State, work: &Work) -> Vec<(&'static str, String)> {
    let mut stages: Vec<&str> = Vec::new();
    for record in &state.history {
        if !stages.contains(&record.stage.as_str()) {
            stages.push(&record.stage);
        }
    }
    let output = |stage: &str| state.vars.get(&format!("{stage}.output"));
    let mut spec = None;
    let mut plan = None;
    let mut tasks = None;
    let mut choices = Vec::new();
    for stage in &stages {
        let Some(reply) = output(stage) else {
            continue;
        };
        let found = split(reply);
        if found.is_empty() && *stage == "plan" {
            plan = Some(reply.clone());
        }
        for (section, text) in found {
            match section {
                Section::Spec => spec = spec.or(Some(text)),
                Section::Plan => plan = plan.or(Some(text)),
                Section::Tasks => tasks = Some(text),
                Section::Decisions => choices.push((*stage, text)),
            }
        }
    }
    let about = about(work);
    let page = |name: &str, body: &str| {
        let title = work.title.as_str();
        format!("# {name}: {title}\n\n{about}\n\n{}\n", body.trim())
    };
    let mut asked = format!("## What was asked\n\n{}\n", quote(&state.instruction));
    if let Some(spec) = spec {
        asked.push_str(&format!("\n{spec}\n"));
    }
    let mut out = vec![("spec", page("Spec", &asked))];
    out.extend(plan.map(|text| ("plan", page("Plan", &text))));
    out.extend(tasks.map(|text| ("tasks", page("Tasks", &text))));
    let decided = decisions(state, &choices);
    if !decided.is_empty() {
        out.push(("decisions", page("Decisions", &decided)));
    }
    if delivered_title(state).is_some() || work.pull_request.is_some() {
        out.push(("result", page("Result", &result(state, work, &stages))));
    }
    out
}

fn about(work: &Work) -> String {
    let parts = [&work.task, &work.repo, &work.branch];
    let mut parts: Vec<&str> = parts.into_iter().flatten().map(String::as_str).collect();
    let run = format!("run {}", work.id);
    parts.push(&run);
    parts.extend(work.issue.as_deref());
    parts.join(" · ")
}

fn decisions(state: &State, choices: &[(&str, String)]) -> String {
    let mut out = String::new();
    if !state.decisions.is_empty() {
        out.push_str("## By the person who approves\n\n");
    }
    for made in &state.decisions {
        let _ = match made.feedback.as_deref() {
            None => writeln!(out, "- {}: approved {}.", day(made.at), made.stage),
            Some("") => writeln!(out, "- {}: ended the work at {}.", day(made.at), made.stage),
            Some(why) => writeln!(
                out,
                "- {}: sent {} back.\n{}",
                day(made.at),
                made.stage,
                quote(why)
            ),
        };
    }
    for (stage, text) in choices {
        let _ = write!(out, "\n## In {stage}\n\n{text}\n");
    }
    out
}

fn result(state: &State, work: &Work, stages: &[&str]) -> String {
    let mut out = format!("- Status: {}\n", work.status);
    if let Some(url) = &work.pull_request {
        let _ = writeln!(out, "- Pull request: {url}");
    }
    for commit in &work.commits {
        let id = commit.id.get(..10).unwrap_or(&commit.id);
        let _ = writeln!(out, "- Commit: `{id}` {}", commit.title);
    }
    if let Some(checks) = state.vars.get("checks") {
        let _ = writeln!(out, "- Checks: {checks}");
    }
    let by = |stage: &&str| {
        let mut made = state.history.iter().rev().filter(|r| r.stage == *stage);
        let employee = made.next()?.employee.as_ref()?;
        Some(format!("{stage} by {employee}"))
    };
    let team: Vec<String> = stages.iter().filter_map(by).collect();
    if !team.is_empty() {
        let _ = writeln!(out, "- Team: {}", team.join(", "));
    }
    if !work.files.is_empty() {
        out.push_str("\n## Files\n\n");
        for file in &work.files {
            let _ = writeln!(out, "- `{file}`");
        }
    }
    for stage in stages {
        let reply = state.vars.get(&format!("{stage}.output"));
        let text = state.vars.get(&format!("{stage}.pr"));
        let (Some(reply), Some(text)) = (reply, text) else {
            continue;
        };
        if text != reply && !text.is_empty() {
            let _ = write!(out, "\n## What changed\n\n{text}\n");
        } else if !matches!(*stage, "plan" | "lead") && split(reply).is_empty() {
            let _ = write!(out, "\n## {stage}\n\n{reply}\n");
        }
    }
    out
}
