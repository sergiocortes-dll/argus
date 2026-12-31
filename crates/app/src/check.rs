use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use checks::{Kind, Report, Status};
use teams_domain::Team;

const LAST: &str = "last";
// The repository's own older way to check: an action of the team with this name.
const VERIFY: &str = "verify";

fn same(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

// A worktree of the team, by folder or by the id of a task with only one.
fn place(root: &Path, team: &Team, value: &str) -> Result<(PathBuf, Option<String>)> {
    let dir = |w: &teams_domain::Worktree| teams_application::worktree_dir(root, &w.path);
    let folder = Path::new(value);
    if folder.is_dir() {
        let found = team.worktrees().iter().find(|w| same(&dir(w), folder));
        return Ok(match found {
            Some(found) => (dir(found), Some(found.repo.to_string())),
            None => (folder.to_owned(), None),
        });
    }
    let of_task = |w: &&teams_domain::Worktree| w.task.as_str().eq_ignore_ascii_case(value.trim());
    let mut found = team.worktrees().iter().filter(of_task);
    match (found.next(), found.next()) {
        (Some(only), None) => Ok((dir(only), Some(only.repo.to_string()))),
        (Some(_), Some(_)) => bail!("{value} has several worktrees; give the folder of one"),
        _ => bail!("{value} is not a folder nor a task with a worktree"),
    }
}

// A pipeline run keeps the evidence of every attempt; any other check keeps only the last.
fn evidence(root: &Path, dir: &Path, given: Option<&str>) -> Result<PathBuf> {
    let Some(given) = given else {
        let name = dir.file_name().unwrap_or_default();
        let last = root.join(checks::CHECKS_DIR).join(LAST).join(name);
        let _ = std::fs::remove_dir_all(&last);
        return Ok(last);
    };
    let given = Path::new(given);
    let runs = root.join(pipelines::PIPELINES_DIR).join("runs");
    let parent = given.parent().unwrap_or(given);
    if !given.is_dir() || !same(parent, &runs) {
        bail!("{} is not the evidence of a pipeline run", given.display());
    }
    let next = (1..).map(|n| given.join(format!("checks-{n}")));
    let mut free = next.skip_while(|path| path.exists());
    free.next().context("no room for the evidence")
}

// The newest report of a pipeline run and the folder of its pictures.
pub(crate) fn latest(evidence: &Path) -> Option<(PathBuf, Report)> {
    let dir = (1..)
        .map(|n| evidence.join(format!("checks-{n}")))
        .take_while(|path| path.is_dir())
        .last()?;
    Some((dir.clone(), read(&dir)?))
}

pub(crate) fn read(dir: &Path) -> Option<Report> {
    let text = std::fs::read_to_string(dir.join(checks::REPORT)).ok()?;
    serde_json::from_str(&text).ok()
}

fn verify(root: &Path, action: &actions::Action, dir: &Path, repo: &str) -> Result<Report> {
    let dir = dir.to_string_lossy().replace('\\', "/");
    let known = [
        ("workdir", dir.as_str()),
        ("worktree", &dir),
        ("repo", repo),
    ];
    let given = known
        .iter()
        .filter(|(name, _)| action.inputs.iter().any(|i| i.name == *name))
        .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
        .collect();
    let outcome = action.run(root, &given, &llm::Cancel::default())?;
    let first = outcome.output.lines().next().unwrap_or_default();
    Ok(Report {
        checks: vec![checks::Check {
            kind: Kind::Tests,
            name: VERIFY.into(),
            status: if outcome.ok {
                Status::Passed
            } else {
                Status::Failed
            },
            reason: if outcome.ok { "" } else { first }.into(),
            secs: outcome.duration.as_secs(),
            details: outcome.output,
            shots: Vec::new(),
            before: None,
        }],
        notes: Vec::new(),
    })
}

pub(crate) struct Checked {
    pub report: Report,
    pub evidence: PathBuf,
    pub hint: Option<String>,
}

pub(crate) fn run(root: &Path, team: &Team, value: &str, given: Option<&str>) -> Result<Checked> {
    let (dir, repo) = place(root, team, value)?;
    let evidence = evidence(root, &dir, given)?;
    let nothing = |why: String| {
        (
            Report::default(),
            Some(format!("Nothing was checked: {why}")),
        )
    };
    let (report, hint) = match &repo {
        None => nothing(format!("{} is not a worktree of the team.", dir.display())),
        // The agent cannot fix this file, so it does not get the error back as a failure.
        Some(repo) => match checks::load(root, repo) {
            Err(error) => nothing(format!("{error:#}")),
            Ok(Some(config)) => {
                let report = checks::run(&config, &dir, &evidence, &llm::Cancel::default())?;
                (report, None)
            }
            Ok(None) => match actions::discover(root).0.iter().find(|a| a.name == VERIFY) {
                Some(action) => (verify(root, action, &dir, repo)?, None),
                None => nothing(format!(
                    "the team has not said how to check {repo}. Start with: argus check init {repo}"
                )),
            },
        },
    };
    std::fs::create_dir_all(&evidence)?;
    let json = serde_json::to_string_pretty(&report)?;
    std::fs::write(evidence.join(checks::REPORT), json)?;
    Ok(Checked {
        report,
        evidence,
        hint,
    })
}

pub(crate) fn init(root: &Path, team: &Team, repo: &str) -> Result<PathBuf> {
    let known = team
        .repositories()
        .iter()
        .find(|r| r.name.as_str() == repo)
        .with_context(|| format!("the team has no repository {repo:?}"))?;
    let path = checks::path(root, known.name.as_str());
    if path.exists() {
        bail!("{} already exists; edit it", path.display());
    }
    let text = checks::propose(&root.join("repositories").join(known.name.as_str()));
    std::fs::create_dir_all(root.join(checks::CHECKS_DIR))?;
    std::fs::write(&path, text)?;
    Ok(path)
}

// The pictures an agent gets with the result: where it failed, or how each journey ended.
pub(crate) fn pictures_for_agent(dir: &Path) -> Vec<PathBuf> {
    const MOST: usize = 4;
    let Some(report) = read(dir) else {
        return Vec::new();
    };
    let failed = report.failed();
    report
        .checks
        .iter()
        .filter(|c| !failed || c.status == Status::Failed)
        .filter_map(|c| c.shots.last())
        .take(MOST)
        .map(|shot| dir.join(&shot.file))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_keeps_the_evidence_of_every_attempt() {
        let root = std::env::temp_dir().join(format!("argus-evidence-{}", std::process::id()));
        let run = root.join("pipelines/runs/p1");
        std::fs::create_dir_all(&run).unwrap();
        let given = run.to_string_lossy().into_owned();
        assert!(latest(&run).is_none());
        for n in 1..=2 {
            let dir = evidence(&root, &root, Some(&given)).unwrap();
            assert_eq!(dir, run.join(format!("checks-{n}")));
            std::fs::create_dir_all(&dir).unwrap();
            let note = format!("attempt {n}");
            let report = Report {
                notes: vec![note],
                ..Report::default()
            };
            let json = serde_json::to_string(&report).unwrap();
            std::fs::write(dir.join(checks::REPORT), json).unwrap();
        }
        assert_eq!(latest(&run).unwrap().1.notes, ["attempt 2"]);
        let outside = root.to_string_lossy().into_owned();
        assert!(evidence(&root, &root, Some(&outside)).is_err());
        let last = evidence(&root, &root.join("wt"), None).unwrap();
        assert_eq!(last, root.join("checks/last/wt"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
