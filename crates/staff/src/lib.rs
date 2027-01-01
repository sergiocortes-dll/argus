use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub const AGENTS_DIR: &str = "agents";
pub const LEAD: &str = "lead";
pub const TASKER: &str = "tasker";
pub const JOBS: [&str; 5] = [
    LEAD,
    TASKER,
    "implementer",
    "task-reviewer",
    "quality-reviewer",
];

// The employee that comes with Argus for each job has the name of the job.
const BUILT_IN: [(&str, &str); 5] = [
    (LEAD, include_str!("../employees/lead.toml")),
    (TASKER, include_str!("../employees/tasker.toml")),
    ("implementer", include_str!("../employees/implementer.toml")),
    (
        "task-reviewer",
        include_str!("../employees/task-reviewer.toml"),
    ),
    (
        "quality-reviewer",
        include_str!("../employees/quality-reviewer.toml"),
    ),
];

// It has no permissions on purpose: those belong to the team.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sheet {
    pub job: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    pub instructions: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Employee {
    pub name: String,
    pub sheet: Sheet,
    // None for the ones that come with Argus.
    pub file: Option<PathBuf>,
}

pub fn writes(job: &str) -> bool {
    job == "implementer"
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn parse(name: &str, text: &str) -> Result<Sheet> {
    let sheet: Sheet = toml::from_str(text).with_context(|| format!("employee {name}"))?;
    check(name, &sheet)?;
    Ok(sheet)
}

fn check(name: &str, sheet: &Sheet) -> Result<()> {
    if !valid_name(name) {
        bail!("employee {name:?}: names use a-z, 0-9 and '-'");
    }
    if !JOBS.contains(&sheet.job.as_str()) {
        bail!(
            "employee {name}: {:?} is not a job; jobs: {}",
            sheet.job,
            JOBS.join(", ")
        );
    }
    if sheet.description.trim().is_empty() || sheet.instructions.trim().is_empty() {
        bail!("employee {name} needs a description and instructions");
    }
    Ok(())
}

pub fn file(root: &Path, name: &str) -> PathBuf {
    root.join(AGENTS_DIR).join(format!("{name}.toml"))
}

// A file of the team with the name of one that comes with Argus takes its place.
pub fn load(root: &Path) -> (Vec<Employee>, Vec<String>) {
    let mut found = BTreeMap::new();
    for (name, text) in BUILT_IN {
        if let Ok(sheet) = parse(name, text) {
            let employee = Employee {
                name: name.into(),
                sheet,
                file: None,
            };
            found.insert(name.to_string(), employee);
        }
    }
    let mut errors = Vec::new();
    let entries = fs::read_dir(root.join(AGENTS_DIR)).into_iter().flatten();
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let read = fs::read_to_string(&path).map_err(anyhow::Error::from);
        match read.and_then(|text| parse(&name, &text)) {
            Ok(sheet) => {
                let employee = Employee {
                    name: name.to_string(),
                    sheet,
                    file: Some(path.clone()),
                };
                found.insert(name.to_string(), employee);
            }
            Err(error) => errors.push(format!("{error:#}")),
        }
    }
    let mut found: Vec<Employee> = found.into_values().collect();
    found.sort_by_key(|e| JOBS.iter().position(|job| *job == e.sheet.job));
    (found, errors)
}

pub fn find(root: &Path, job: &str, name: Option<&str>) -> Result<Employee> {
    let name = name.unwrap_or(job);
    let (found, errors) = load(root);
    let employee = found.into_iter().find(|e| e.name == name);
    let Some(employee) = employee else {
        let broken = errors.iter().find(|e| e.contains(name));
        bail!(
            "no employee {name:?} for the job {job}{}",
            broken.map_or(String::new(), |e| format!(": {e}"))
        );
    };
    if employee.sheet.job != job {
        bail!("{name} is a {}, not a {job}", employee.sheet.job);
    }
    Ok(employee)
}

// What the lead reads to choose.
pub fn list(root: &Path, profiles: &[String]) -> String {
    let (found, _) = load(root);
    let mut out = String::new();
    for job in JOBS.iter().filter(|job| **job != LEAD && **job != TASKER) {
        let _ = writeln!(out, "{job}:");
        for employee in found.iter().filter(|e| e.sheet.job == *job) {
            let profile = employee.sheet.profile.as_deref();
            let profile = profile.map_or(String::new(), |p| format!(" (profile {p})"));
            let about = employee.sheet.description.trim();
            let _ = writeln!(out, "- {}: {about}{profile}", employee.name);
        }
    }
    let _ = write!(
        out,
        "Profiles a new employee can use: {}",
        profiles.join(", ")
    );
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hire {
    pub name: String,
    pub sheet: Sheet,
}

impl Hire {
    pub fn text(&self) -> Result<String> {
        Ok(toml::to_string_pretty(&self.sheet)?)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub jobs: BTreeMap<String, String>,
    pub hires: Vec<Hire>,
}

#[derive(Deserialize)]
struct Block {
    #[serde(default)]
    new: BTreeMap<String, Sheet>,
    #[serde(flatten)]
    jobs: BTreeMap<String, String>,
}

// The choice of the lead, between the lines <team> and </team> of its reply.
pub fn choice(root: &Path, profiles: &[String], reply: &str) -> Result<Choice> {
    let lines: Vec<&str> = reply.lines().collect();
    let open = lines.iter().rposition(|line| line.trim() == "<team>");
    let open = open.context("the reply has no <team> block")?;
    let block = lines[open + 1..]
        .iter()
        .take_while(|line| line.trim() != "</team>")
        .filter(|line| !line.trim_start().starts_with("```"))
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let block: Block = toml::from_str(&block).context("the <team> block")?;
    let (known, _) = load(root);
    let taken: BTreeSet<&str> = known.iter().map(|e| e.name.as_str()).collect();
    let mut hires = Vec::new();
    for (name, sheet) in block.new {
        check(&name, &sheet)?;
        if taken.contains(name.as_str()) || file(root, &name).exists() {
            bail!("there is already an employee {name}");
        }
        if sheet.job == LEAD {
            bail!("the lead cannot propose another lead");
        }
        if let Some(profile) = sheet.profile.as_ref().filter(|p| !profiles.contains(p)) {
            bail!("employee {name}: there is no profile {profile:?}");
        }
        hires.push(Hire { name, sheet });
    }
    for (job, name) in &block.jobs {
        let has = |job: &str| {
            let old = known.iter().any(|e| &e.name == name && e.sheet.job == job);
            old || hires.iter().any(|h| &h.name == name && h.sheet.job == job)
        };
        if !has(job) {
            bail!("there is no {job} called {name:?}");
        }
    }
    Ok(Choice {
        jobs: block.jobs,
        hires,
    })
}

pub fn hire(root: &Path, name: &str, text: &str) -> Result<PathBuf> {
    parse(name, text)?;
    let path = file(root, name);
    if path.exists() {
        bail!("there is already an employee {name}");
    }
    fs::create_dir_all(root.join(AGENTS_DIR))?;
    fs::write(&path, text).with_context(|| path.display().to_string())?;
    Ok(path)
}

// Copies one that comes with Argus to the team, to change it.
pub fn adopt(root: &Path, name: &str) -> Result<PathBuf> {
    let (_, text) = BUILT_IN
        .iter()
        .find(|(known, _)| *known == name)
        .with_context(|| format!("Argus brings no employee {name:?}"))?;
    hire(root, name, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn team(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("argus-staff-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    const NEW: &str = "I need someone.\n<team>\n```toml\nimplementer = \"python-web\"\n\n[new.python-web]\njob = \"implementer\"\ndescription = \"Python web servers\"\nprofile = \"fast\"\ninstructions = '''\nUse the standard library.\n'''\n```\n</team>\n";

    #[test]
    fn argus_brings_one_employee_for_each_job() {
        let root = team("built-in");
        let (found, errors) = load(&root);
        assert!(errors.is_empty());
        let names: Vec<&str> = found.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, JOBS);
        for job in JOBS {
            assert_eq!(find(&root, job, None).unwrap().sheet.job, job);
        }
        assert!(find(&root, "implementer", Some("task-reviewer")).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_proposed_employee_exists_only_once_hired() {
        let root = team("hire");
        let profiles = ["fast".to_string()];
        let choice = choice(&root, &profiles, NEW).unwrap();
        assert_eq!(choice.jobs["implementer"], "python-web");
        assert!(find(&root, "implementer", Some("python-web")).is_err());
        let hire_text = choice.hires[0].text().unwrap();
        hire(&root, "python-web", &hire_text).unwrap();
        let found = find(&root, "implementer", Some("python-web")).unwrap();
        assert_eq!(found.sheet, choice.hires[0].sheet);
        assert!(list(&root, &profiles).contains("- python-web: Python web servers (profile fast)"));
        assert!(hire(&root, "python-web", &hire_text).is_err());
        assert!(super::choice(&root, &profiles, NEW).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_choice_cannot_ask_for_more_than_the_team_has() {
        let root = team("limits");
        let profiles = ["fast".to_string()];
        let says = |text: &str| choice(&root, &profiles, &format!("<team>\n{text}\n</team>"));
        assert_eq!(says("").unwrap(), Choice::default());
        assert!(says("implementer = 'implementer'").is_ok());
        for bad in [
            "implementer = 'nobody'",
            "implementer = 'task-reviewer'",
            "[new.x]\njob = 'implementer'\ndescription = 'd'\ninstructions = 'i'\nread_only = false",
            "[new.x]\njob = 'implementer'\ndescription = 'd'\ninstructions = 'i'\nprofile = 'huge'",
            "[new.'../x']\njob = 'implementer'\ndescription = 'd'\ninstructions = 'i'",
            "[new.boss]\njob = 'lead'\ndescription = 'd'\ninstructions = 'i'",
            "[new.implementer]\njob = 'implementer'\ndescription = 'd'\ninstructions = 'i'",
        ] {
            assert!(says(bad).is_err(), "{bad}");
        }
        assert!(choice(&root, &profiles, "the usual people").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_of_the_team_takes_the_place_of_the_built_in() {
        let root = team("adopt");
        let path = adopt(&root, "implementer").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replace("in any language", "in Rust")).unwrap();
        fs::write(root.join("agents/broken.toml"), "job = 'pilot'").unwrap();
        let found = find(&root, "implementer", None).unwrap();
        assert!(found.sheet.description.ends_with("in Rust"));
        assert_eq!(found.file, Some(path));
        assert_eq!(load(&root).1.len(), 1);
        assert!(adopt(&root, "nobody").is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
