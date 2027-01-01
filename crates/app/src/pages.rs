use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use pipelines::{Pipeline, State, Status, Step};
use render::Picture;
use teams_application::{TeamStore, worktree_dir};
use teams_domain::{TaskStatus, Team, TeamName};
use teams_infra::FsTeamStore;

use crate::config::{AgentSettings, ProviderKind};
use crate::factory::Screen;
use crate::markdown::{self, Block};

const MAX_LINES: usize = 20_000;
const MAX_PICTURES: usize = 12;
const MAX_PICTURE_BYTES: u64 = 20_000_000;
const PICTURE_WIDTH: u32 = 1400;
const MAX_DOCS: usize = 300;
const MAX_DOC_BYTES: u64 = 1_000_000;
const RUNS_SHOWN: usize = 40;
const TITLE: usize = 150;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Card {
    pub id: String,
    pub pipeline: String,
    pub instruction: String,
    pub status: Status,
    pub detail: String,
    pub at: Option<u64>,
    // How its pull request is, while Argus watches it.
    pub pull: Option<crate::watch::Phase>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    Done,
    Skipped,
    Failed,
    Current,
    Pending,
}

// One picture, or two to compare.
pub(crate) type Row = Vec<(String, Arc<Picture>)>;

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Body {
    Prose(Vec<Block>),
    Lines(Vec<(String, LineKind)>),
    Pictures(Vec<Row>),
}

impl Body {
    pub(crate) fn text(&self) -> String {
        match self {
            Self::Prose(blocks) => blocks
                .iter()
                .map(|block| {
                    block
                        .spans
                        .iter()
                        .map(|s| s.text.as_str())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n"),
            Self::Lines(lines) => {
                let lines: Vec<&str> = lines.iter().map(|(line, _)| line.as_str()).collect();
                lines.join("\n")
            }
            Self::Pictures(_) => String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineKind {
    Plain,
    Added,
    Removed,
    Header,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Tab {
    pub name: String,
    pub run: Option<String>,
    pub body: Body,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Detail {
    pub card: Card,
    pub history: usize,
    pub stages: Vec<(String, Mark)>,
    pub gate: Option<String>,
    pub can_redo: bool,
    pub url: Option<String>,
    pub documented: bool,
    pub tabs: Vec<Tab>,
    pub first_tab: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeRow {
    pub repo: String,
    pub branch: String,
    pub dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskRow {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub worktrees: Vec<WorktreeRow>,
    pub more_repositories: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Work {
    pub tasks: Vec<TaskRow>,
    pub repositories: Vec<(String, String)>,
    pub git: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PipelineRow {
    pub name: String,
    pub description: String,
    pub stages: Vec<(String, bool)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Pipelines {
    pub found: Vec<PipelineRow>,
    pub actions: Vec<(String, String)>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfileRow {
    pub name: String,
    pub engine: String,
    pub active: bool,
    pub stages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmployeeRow {
    pub name: String,
    pub job: String,
    pub about: String,
    pub profile: String,
    pub done: usize,
    pub file: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Agents {
    pub employees: Vec<EmployeeRow>,
    pub errors: Vec<String>,
    pub profiles: Vec<ProfileRow>,
    pub runs: Vec<(String, runs::Summary)>,
    pub total: usize,
    pub tokens: (u64, u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocGroup {
    pub name: String,
    pub files: Vec<(String, PathBuf)>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Page {
    Run(Box<Detail>),
    Work(Work),
    Pipelines(Pipelines),
    Agents(Agents),
    Docs(Vec<knowledge::Work>, Vec<DocGroup>),
    Doc(String, Body, Option<String>),
    Route(PathBuf, Box<knowledge::Work>, Vec<knowledge::Work>),
    Shared(Vec<knowledge::Work>),
}

fn card(state: &State, pipeline: Option<&Pipeline>) -> Card {
    let detail = match state.status {
        Status::Waiting => pipeline
            .and_then(|p| state.gate(p))
            .unwrap_or_else(|| "Waiting for your approval".into()),
        Status::Running => pipeline
            .and_then(|p| p.stages.get(state.next))
            .map(|s| format!("Working on {}", s.name))
            .unwrap_or_else(|| "Working".into()),
        Status::Done => state
            .vars
            .get("pr_url")
            .cloned()
            .unwrap_or_else(|| "Finished".into()),
        Status::Failed | Status::Rejected => state.reason.clone().unwrap_or_default(),
    };
    Card {
        id: state.id.clone(),
        pipeline: state.pipeline.clone(),
        instruction: state.instruction.clone(),
        status: state.status,
        detail: detail.lines().next().unwrap_or_default().to_owned(),
        at: state.history.last().map(|record| record.at),
        pull: None,
    }
}

fn watched(mut card: Card, watches: &[crate::watch::Watch]) -> Card {
    let found = watches.iter().find(|watch| watch.run == card.id);
    if let Some(watch) = found.filter(|_| card.status == Status::Done) {
        card.pull = Some(watch.phase);
        card.detail = format!("PR #{} · {}", watch.number(), watch.note);
    }
    card
}

fn marks(state: &State, pipeline: &Pipeline) -> Vec<(String, Mark)> {
    let current = match state.status {
        Status::Waiting => state.next.checked_sub(1),
        Status::Running => Some(state.next),
        _ => None,
    };
    let stopped = matches!(state.status, Status::Failed | Status::Rejected);
    pipeline
        .stages
        .iter()
        .enumerate()
        .map(|(index, stage)| {
            let last = state.history.iter().rev().find(|r| r.stage == stage.name);
            let mark = match last {
                _ if current == Some(index) => Mark::Current,
                _ if index >= state.next && !stopped => Mark::Pending,
                Some(record) if !record.ok => Mark::Failed,
                Some(record) if record.summary.starts_with("skipped") => Mark::Skipped,
                Some(_) if index < state.next => Mark::Done,
                _ => Mark::Pending,
            };
            (stage.name.clone(), mark)
        })
        .collect()
}

// Command output may carry terminal escape sequences.
fn clean(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' if chars.next() == Some('[') => {
                chars.by_ref().find(|c| ('@'..='~').contains(c));
            }
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn plain(text: &str) -> Body {
    Body::Lines(
        text.lines()
            .take(MAX_LINES)
            .map(|line| (clean(line), LineKind::Plain))
            .collect(),
    )
}

fn diff(text: &str) -> Body {
    let mut in_hunk = false;
    let lines = text.lines().take(MAX_LINES).map(|line| {
        if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if line.starts_with("@@") {
            in_hunk = true;
            return (clean(line), LineKind::Header);
        }
        let kind = match line.as_bytes().first() {
            _ if !in_hunk => LineKind::Header,
            Some(b'+') => LineKind::Added,
            Some(b'-') => LineKind::Removed,
            _ => LineKind::Plain,
        };
        (clean(line), kind)
    });
    Body::Lines(lines.collect())
}

pub(crate) fn title(instruction: &str) -> String {
    let first = instruction.trim().lines().next().unwrap_or_default();
    crate::screens::shorten(first, TITLE)
}

// The report without what the runner adds around it.
fn report_text(output: &str) -> &str {
    let text = match output.split_once('\n') {
        Some((first, rest)) if first.starts_with("exit code") => rest,
        _ => output,
    };
    text.split("\n[stderr]\nError: some checks failed")
        .next()
        .unwrap_or(text)
}

const HIRE_TAB: &str = "new employee";

// The choice of the lead as a list; a proposed employee has its own tab.
fn chosen(output: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    let mut hire = false;
    for line in output.lines() {
        match line.trim() {
            "<team>" => inside = true,
            "</team>" => inside = false,
            text if inside => {
                hire |= text.starts_with('[');
                if let Some((job, name)) = text.split_once('=').filter(|_| !hire) {
                    let name = name.trim().trim_matches(['"', '\'']);
                    out.push_str(&format!("- {}: **{name}**\n", job.trim()));
                }
            }
            _ => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}

fn tabs(state: &State, pipeline: &Pipeline, changes: &str) -> Vec<Tab> {
    let mut tabs = Vec::new();
    if title(&state.instruction) != state.instruction.trim() {
        tabs.push(Tab {
            name: "instruction".into(),
            run: None,
            body: Body::Prose(markdown::parse(&state.instruction)),
        });
    }
    for stage in &pipeline.stages {
        let var = |suffix: &str| state.vars.get(&format!("{}.{suffix}", stage.name));
        let Some(output) = var("output").filter(|o| !o.trim().is_empty()) else {
            continue;
        };
        let agent = matches!(stage.step, Step::Agent(_));
        let check =
            matches!(&stage.step, Step::Action { action, .. } if action == crate::builtins::CHECK);
        let records = state.history.iter().rev();
        let run = records
            .filter(|record| record.stage == stage.name)
            .find_map(|record| record.run.clone());
        tabs.push(Tab {
            name: stage.name.clone(),
            run: run.clone(),
            body: if stage.agent().is_some_and(|step| step.chooses) {
                Body::Prose(markdown::parse(&chosen(output)))
            } else if agent {
                Body::Prose(markdown::parse(output))
            } else if check {
                Body::Prose(markdown::parse(report_text(output)))
            } else {
                plain(output)
            },
        });
        if let (Some(title), Some(text)) = (var("title"), var("pr"))
            && agent
            && text != output
        {
            tabs.push(Tab {
                name: "pull request".into(),
                run: None,
                body: Body::Prose(markdown::parse(&format!("# {title}\n\n{text}"))),
            });
        }
    }
    let hires = crate::pipeline::hires(state);
    if !hires.is_empty() {
        let sheets: Vec<String> = hires
            .iter()
            .map(|(name, sheet)| {
                let profile = sheet.profile.as_deref().unwrap_or("the default");
                format!(
                    "# {name}\n\n{}\n\n- Job: {}\n- Profile: {profile}\n- Permissions: the ones of the team\n\n## Instructions\n\n{}",
                    sheet.description,
                    sheet.job,
                    sheet.instructions.trim()
                )
            })
            .collect();
        tabs.push(Tab {
            name: HIRE_TAB.into(),
            run: None,
            body: Body::Prose(markdown::parse(&sheets.join("\n\n"))),
        });
    }
    if !changes.trim().is_empty() {
        tabs.push(Tab {
            name: "changes".into(),
            run: None,
            body: diff(changes),
        });
    }
    tabs
}

fn detail(root: &Path, id: &str) -> Result<Detail> {
    let store = pipelines::RunStore::new(root);
    let state = store.load(id)?;
    let pipeline = pipelines::find(root, &state.pipeline)?;
    let folder = state
        .folder(&pipeline)
        .filter(|_| state.status != Status::Done);
    let changes = folder.as_ref().map_or_else(String::new, |dir| {
        teams_infra::GitCli
            .changes(dir)
            .unwrap_or_else(|error| format!("{error:#}"))
    });
    let mut tabs = tabs(&state, &pipeline, &changes);
    let changed = folder.map_or_else(Vec::new, |dir| changed_pictures(&dir, &changes));
    let evidence = store.evidence_dir(id)?;
    let mut rows = checked_pictures(&evidence);
    rows.extend(pictures(&evidence, changed));
    rows.truncate(MAX_PICTURES);
    if !rows.is_empty() {
        tabs.push(Tab {
            name: "screenshots".into(),
            run: None,
            body: Body::Pictures(rows),
        });
    }
    let waiting = state.waiting_on(&pipeline);
    let hire = tabs.iter().find(|tab| tab.name == HIRE_TAB);
    let hire = hire.map(|tab| tab.name.clone());
    let first_tab = hire
        .or_else(|| waiting.map(|stage| stage.name.clone()))
        .or_else(|| state.history.last().map(|record| record.stage.clone()))
        .filter(|name| tabs.iter().any(|tab| &tab.name == name))
        .or_else(|| tabs.last().map(|tab| tab.name.clone()))
        .unwrap_or_default();
    Ok(Detail {
        card: watched(card(&state, Some(&pipeline)), &crate::watch::list(root)),
        history: state.history.len(),
        stages: marks(&state, &pipeline),
        gate: state.gate(&pipeline),
        can_redo: waiting.is_some_and(|s| s.back.is_some() || matches!(s.step, Step::Agent(_))),
        url: crate::pipeline::delivered_pr(&state).map(|(url, _)| url.to_owned()),
        documented: knowledge::is_recorded(root, id),
        tabs,
        first_tab,
    })
}

// Averages blocks of pixels, so a large screenshot costs little memory.
fn shrink(picture: Picture) -> Picture {
    let step = picture.width.div_ceil(PICTURE_WIDTH).max(1);
    if step == 1 {
        return picture;
    }
    let (width, height) = (picture.width / step, (picture.height / step).max(1));
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0_u32; 4];
            let mut count = 0;
            for row in (y * step..(y + 1) * step).take_while(|row| *row < picture.height) {
                for col in x * step..(x + 1) * step {
                    let at = ((row * picture.width + col) * 4) as usize;
                    for (total, value) in sum.iter_mut().zip(&picture.rgba[at..at + 4]) {
                        *total += u32::from(*value);
                    }
                    count += 1;
                }
            }
            rgba.extend(sum.map(|total| (total / count.max(1)) as u8));
        }
    }
    Picture {
        width,
        height,
        rgba,
    }
}

fn picture(path: &Path) -> Result<Picture> {
    let size = std::fs::metadata(path)?.len();
    anyhow::ensure!(size <= MAX_PICTURE_BYTES, "the picture is too large");
    let mut decoder = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path)?));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let mut data = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut data)?;
    data.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => data,
        png::ColorType::Rgb => data
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::Grayscale => data.iter().flat_map(|v| [*v, *v, *v, 255]).collect(),
        png::ColorType::GrayscaleAlpha => data
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Indexed => anyhow::bail!("unsupported picture"),
    };
    Ok(shrink(Picture {
        width: info.width,
        height: info.height,
        rgba,
    }))
}

fn is_png(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

fn changed_pictures(dir: &Path, changes: &str) -> Vec<PathBuf> {
    changes
        .lines()
        .filter_map(|line| line.strip_prefix("diff --git ")?.split_once(" b/"))
        .map(|(_, name)| dir.join(name))
        .filter(|path| is_png(path) && path.is_file())
        .collect()
}

fn show(path: &Path, name: String) -> Option<(String, Arc<Picture>)> {
    match picture(path) {
        Ok(picture) => Some((name, Arc::new(picture))),
        Err(error) => {
            log::warn!("{}: {error:#}", path.display());
            None
        }
    }
}

fn pictures(evidence: &Path, changed: Vec<PathBuf>) -> Vec<Row> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(evidence)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| is_png(path))
        .collect();
    paths.sort();
    paths.extend(changed);
    paths
        .iter()
        .take(MAX_PICTURES)
        .filter_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            Some(vec![show(path, name)?])
        })
        .collect()
}

// What the last checks saw. A journey that also ran without the change starts with both ends.
fn checked_pictures(evidence: &Path) -> Vec<Row> {
    let Some((dir, report)) = crate::check::latest(evidence) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for check in &report.checks {
        let shown = |shot: &checks::Shot, what: &str| {
            show(&dir.join(&shot.file), format!("{} · {what}", check.name))
        };
        let mut shots = check.shots.as_slice();
        let before = check.before.as_ref().and_then(|b| b.shots.last());
        if let (Some(before), Some((after, rest))) = (before, shots.split_last()) {
            let pair = [shown(before, "before"), shown(after, "after")];
            rows.push(pair.into_iter().flatten().collect());
            shots = rest;
        }
        let single = |shot| Some(vec![shown(shot, &shot.name)?]);
        rows.extend(shots.iter().filter_map(single));
        if rows.len() >= MAX_PICTURES {
            break;
        }
    }
    rows.retain(|row: &Row| !row.is_empty());
    rows
}

fn work(root: &Path, team: &Team) -> Work {
    let open = team.tasks().iter().filter(|t| t.status == TaskStatus::Open);
    let tasks = open
        .map(|task| TaskRow {
            id: task.id.to_string(),
            kind: task.kind.to_string(),
            title: task.title.clone(),
            worktrees: team
                .worktrees()
                .iter()
                .filter(|w| w.task == task.id)
                .map(|w| WorktreeRow {
                    repo: w.repo.to_string(),
                    branch: w.branch.to_string(),
                    dir: worktree_dir(root, &w.path),
                })
                .collect(),
            more_repositories: !crate::work_ui::free_repositories(team, task.id.as_str())
                .is_empty(),
        })
        .collect();
    Work {
        tasks,
        repositories: team
            .repositories()
            .iter()
            .map(|r| (r.name.to_string(), format!("base branch {}", r.base_branch)))
            .collect(),
        git: team
            .git()
            .map(|git| format!("{} · {}", git.provider, git.workspace)),
    }
}

fn pipeline_rows(source: &Source) -> Pipelines {
    let (found, mut errors) = pipelines::discover(&source.root);
    let (actions, action_errors) =
        crate::builtins::catalog(&source.root, &source.home, source.team.as_str());
    errors.extend(action_errors);
    Pipelines {
        found: found
            .into_iter()
            .map(|p| PipelineRow {
                name: p.name,
                description: p.description,
                stages: p
                    .stages
                    .into_iter()
                    .map(|s| (s.name, s.gate.is_some()))
                    .collect(),
            })
            .collect(),
        actions: actions
            .into_iter()
            .map(|a| (a.name, a.description))
            .collect(),
        errors,
    }
}

fn agents(root: &Path, settings: &AgentSettings) -> Agents {
    let mut stages: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pipeline in pipelines::discover(root).0 {
        for stage in pipeline.stages {
            if let Step::Agent(step) = stage.step {
                let profile = step
                    .profile
                    .unwrap_or_else(|| settings.profile.name.clone());
                let names = stages.entry(profile).or_default();
                names.push(format!("{} / {}", pipeline.name, stage.name));
            }
        }
    }
    let profiles = settings
        .profiles
        .values()
        .map(|profile| ProfileRow {
            name: profile.name.clone(),
            engine: match profile.provider {
                ProviderKind::Anthropic => format!("Anthropic API · {}", profile.model),
                ProviderKind::OpenAi => format!("OpenAI-compatible API · {}", profile.model),
                ProviderKind::Cli(dialect) if profile.model.is_empty() => {
                    format!("{} CLI", dialect.program())
                }
                ProviderKind::Cli(dialect) => {
                    format!("{} CLI · {}", dialect.program(), profile.model)
                }
            },
            active: profile.name == settings.profile.name,
            stages: stages.remove(&profile.name).unwrap_or_default(),
        })
        .collect();
    let mut stages: BTreeMap<String, String> = BTreeMap::new();
    let mut done: BTreeMap<String, usize> = BTreeMap::new();
    for state in pipelines::RunStore::new(root).list() {
        for record in &state.history {
            if let Some(name) = record.employee.as_ref().filter(|_| record.ok) {
                *done.entry(name.clone()).or_default() += 1;
            }
            if let Some(run) = &record.run {
                let name = format!("{} · {}", record.stage, title(&state.instruction));
                stages.insert(run.clone(), name);
            }
        }
    }
    let mut runs = runs::RunStore::new(root).list();
    runs.retain(|run| run.engine != "action");
    let total = runs.len();
    let tokens = runs.iter().fold((0, 0), |(input, output), run| {
        (input + run.input_tokens, output + run.output_tokens)
    });
    runs.truncate(RUNS_SHOWN);
    let runs = runs
        .into_iter()
        .map(|run| {
            let name = stages.remove(&run.id);
            (name.unwrap_or_else(|| title(&run.instruction)), run)
        })
        .collect();
    let (found, errors) = staff::load(root);
    let employees = found
        .into_iter()
        .map(|employee| EmployeeRow {
            done: done.get(&employee.name).copied().unwrap_or_default(),
            name: employee.name,
            job: employee.sheet.job,
            about: employee.sheet.description,
            profile: employee.sheet.profile.unwrap_or_default(),
            file: employee.file,
        })
        .collect();
    Agents {
        employees,
        errors,
        profiles,
        runs,
        total,
        tokens,
    }
}

fn collect_docs(base: &Path, dir: &Path, depth: usize, files: &mut Vec<(String, PathBuf)>) {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if files.len() >= MAX_DOCS || name.starts_with('.') || name == "node_modules" {
            continue;
        }
        if path.is_symlink() || path.join("work.json").is_file() {
            continue;
        }
        if path.is_dir() {
            if depth > 0 {
                collect_docs(base, &path, depth - 1, files);
            }
        } else if path.extension().is_some_and(|e| e == "md" || e == "toml") {
            let shown = path.strip_prefix(base).unwrap_or(&path);
            files.push((shown.to_string_lossy().replace('\\', "/"), path.clone()));
        }
    }
}

const TEAM_DOCS: [&str; 6] = ["rules", "agents", "roles", "docs", "pipelines", "actions"];

fn docs(root: &Path, team: &Team) -> Vec<DocGroup> {
    let mut files = Vec::new();
    let entry = root.join("ARGUS.md");
    if entry.is_file() {
        files.push(("ARGUS.md".into(), entry));
    }
    for name in TEAM_DOCS {
        collect_docs(root, &root.join(name), 3, &mut files);
    }
    let mut groups = vec![DocGroup {
        name: format!("Team {}", team.name()),
        files,
    }];
    for repo in team.repositories() {
        let dir = root.join("repositories").join(repo.name.as_str());
        let mut files = Vec::new();
        collect_docs(&dir, &dir, 0, &mut files);
        files.retain(|(_, path)| path.extension().is_some_and(|e| e == "md"));
        collect_docs(&dir, &dir.join("docs"), 3, &mut files);
        groups.push(DocGroup {
            name: format!("Repository {}", repo.name),
            files,
        });
    }
    groups.retain(|group| !group.files.is_empty());
    groups
}

fn doc(root: &Path, path: &Path) -> Result<Page> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("read {}", path.display()))?
        .len();
    anyhow::ensure!(size <= MAX_DOC_BYTES, "{} is too large", path.display());
    let text = String::from_utf8_lossy(&std::fs::read(path)?).into_owned();
    let shown = path.strip_prefix(root).unwrap_or(path);
    let body = if path.extension().is_some_and(|e| e == "md") {
        Body::Prose(markdown::parse(&text))
    } else {
        plain(&text)
    };
    let folder = path.parent().filter(|dir| dir.join("work.json").is_file());
    let work = folder.and_then(|dir| Some(dir.file_name()?.to_string_lossy().into_owned()));
    Ok(Page::Doc(
        shown.to_string_lossy().replace('\\', "/"),
        body,
        work,
    ))
}

fn route(root: &Path, id: &str) -> Result<Page> {
    let works = knowledge::works(root);
    let work = works.iter().find(|work| work.id == id);
    let work = work.with_context(|| format!("{id} has no documents yet"))?;
    let related = knowledge::related(&works, work).into_iter().cloned();
    let related = related.collect();
    Ok(Page::Route(
        root.to_owned(),
        Box::new(work.clone()),
        related,
    ))
}

fn shared(root: &Path, wanted: impl Fn(&knowledge::Work) -> bool) -> Page {
    let mut works = knowledge::works(root);
    works.retain(wanted);
    Page::Shared(works)
}

pub(crate) struct Source {
    pub root: PathBuf,
    pub home: PathBuf,
    pub team: TeamName,
    pub agent: AgentSettings,
}

#[derive(Debug)]
pub(crate) struct Loaded {
    pub screen: Screen,
    pub cards: Vec<Card>,
    pub page: Option<Result<Page, String>>,
}

pub(crate) fn load(source: &Source, screen: Screen, known: Option<(Card, usize)>) -> Loaded {
    let root = &source.root;
    let (found, _) = pipelines::discover(root);
    let mut fresh = true;
    let watches = crate::watch::list(root);
    let cards = pipelines::RunStore::new(root)
        .list()
        .iter()
        .map(|state| {
            let card = card(state, found.iter().find(|p| p.name == state.pipeline));
            let card = watched(card, &watches);
            if known == Some((card.clone(), state.history.len())) {
                fresh = false;
            }
            card
        })
        .collect();
    let team = || FsTeamStore::open(&source.home)?.load(&source.team);
    let page = match &screen {
        Screen::Run(_) if !fresh => None,
        Screen::Run(id) => Some(detail(root, id).map(|d| Page::Run(Box::new(d)))),
        Screen::Work => Some(team().map(|team| Page::Work(work(root, &team)))),
        Screen::Pipelines => Some(Ok(Page::Pipelines(pipeline_rows(source)))),
        Screen::Agents => Some(Ok(Page::Agents(agents(root, &source.agent)))),
        Screen::Docs => {
            Some(team().map(|team| Page::Docs(knowledge::works(root), docs(root, &team))))
        }
        Screen::Route(id) => Some(route(root, id)),
        Screen::Task(task) => Some(Ok(shared(root, |w| w.task.as_ref() == Some(task)))),
        Screen::File(repo, file) => Some(Ok(shared(root, |w| {
            w.repo.as_deref().unwrap_or_default() == repo && w.files.contains(file)
        }))),
        Screen::Doc(path) => Some(doc(root, path)),
        Screen::Home | Screen::Form | Screen::Terminal => None,
    };
    Loaded {
        screen,
        cards,
        page: page.map(|page| page.map_err(|error| format!("{error:#}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIPELINE: &str = "description = 'x'\n[[stages]]\nname = 'plan'\nprompt = 'x'\ngate = 'Approve the plan'\n[[stages]]\nname = 'verify'\naction = 'verify'\n[[stages]]\nname = 'review'\nprompt = 'y'\ngate = 'Approve the result'\n";

    fn state(status: &str, next: usize, history: &str) -> State {
        serde_json::from_str(&format!(
            r##"{{"id":"p1","pipeline":"demo","instruction":"fix it","vars":{{"plan.output":"# Plan\n<pull-request>","plan.title":"Fix it","plan.pr":"Body","verify.output":"\u001b[32mok\u001b[0m\tdone"}},"next":{next},"status":"{status}","reason":"why","history":[{history}]}}"##
        ))
        .unwrap()
    }

    fn record(stage: &str, ok: bool, summary: &str) -> String {
        format!(r#"{{"stage":"{stage}","run":null,"ok":{ok},"summary":"{summary}","at":5}}"#)
    }

    #[test]
    fn a_waiting_run_shows_its_gate_stages_and_tabs() {
        let pipeline = pipelines::parse("demo", PIPELINE).unwrap();
        let history = [
            record("plan", true, "x"),
            record("verify", true, "skipped: no"),
        ]
        .join(",");
        let state = state("waiting", 3, &history);
        assert_eq!(card(&state, Some(&pipeline)).detail, "Approve the result");
        let marks: Vec<Mark> = marks(&state, &pipeline).into_iter().map(|m| m.1).collect();
        assert_eq!(marks, [Mark::Done, Mark::Skipped, Mark::Current]);
        let tabs = tabs(
            &state,
            &pipeline,
            "diff --git a b\n--- a\n+++ b\n@@ -1 +1 @@\n-x\n+y",
        );
        let names: Vec<&str> = tabs.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["plan", "pull request", "verify", "changes"]);
        assert_eq!(
            tabs[2].body,
            Body::Lines(vec![("ok    done".into(), LineKind::Plain)])
        );
        let Body::Lines(lines) = &tabs[3].body else {
            panic!("a diff has lines");
        };
        assert_eq!(lines[2].1, LineKind::Header);
        assert_eq!(lines[4].1, LineKind::Removed);
        assert_eq!(lines[5].1, LineKind::Added);
    }

    #[test]
    fn a_failed_run_marks_the_stage_that_stopped() {
        let pipeline = pipelines::parse("demo", PIPELINE).unwrap();
        let history = [record("plan", true, "x"), record("verify", false, "y")].join(",");
        let failed = state("failed", 2, &history);
        let shown: Vec<Mark> = marks(&failed, &pipeline).into_iter().map(|m| m.1).collect();
        assert_eq!(shown, [Mark::Done, Mark::Failed, Mark::Pending]);
        assert_eq!(card(&failed, None).detail, "why");
        let running = state("running", 1, &record("plan", true, "x"));
        assert_eq!(card(&running, Some(&pipeline)).detail, "Working on verify");
        assert_eq!(marks(&running, &pipeline)[1].1, Mark::Current);
    }

    #[test]
    fn pictures_are_read_and_large_ones_shrink() {
        let dir = std::env::temp_dir().join(format!("argus-pictures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        let file = std::fs::File::create(&path).unwrap();
        let mut encoder = png::Encoder::new(file, 2800, 2);
        encoder.set_color(png::ColorType::Rgb);
        let pixels: Vec<u8> = (0..2800 * 2).flat_map(|_| [10, 20, 30]).collect();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        writer.finish().unwrap();
        std::fs::write(dir.join("broken.png"), "x").unwrap();
        let changes = "diff --git a/a.png b/a.png\ndiff --git a/x.rs b/x.rs";
        assert_eq!(changed_pictures(&dir, changes), [path]);
        let found = pictures(&dir, Vec::new());
        assert_eq!(found.len(), 1);
        assert_eq!((found[0][0].1.width, found[0][0].1.height), (1400, 1));
        assert_eq!(found[0][0].1.rgba[..4], [10, 20, 30, 255]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn docs_list_the_files_of_the_team_and_its_repositories() {
        let root = std::env::temp_dir().join(format!("argus-docs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for file in [
            "ARGUS.md",
            "rules/git.md",
            "secrets/key.md",
            "repositories/app/README.md",
            "repositories/app/Cargo.toml",
            "repositories/app/src/notes.md",
        ] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "# Hi").unwrap();
        }
        let name = TeamName::new("acme").unwrap();
        let mut team = Team::create(name, teams_domain::WorktreeTemplate::default());
        team.add_repository(teams_domain::Repository {
            name: teams_domain::RepoName::new("app").unwrap(),
            url: "u".into(),
            base_branch: teams_domain::Branch::new("main").unwrap(),
        })
        .unwrap();
        let names: Vec<Vec<String>> = docs(&root, &team)
            .into_iter()
            .map(|group| group.files.into_iter().map(|f| f.0).collect())
            .collect();
        assert_eq!(names, [vec!["ARGUS.md", "rules/git.md"], vec!["README.md"]]);
        assert!(
            matches!(doc(&root, &root.join("rules/git.md")), Ok(Page::Doc(n, _, None)) if n == "rules/git.md")
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
