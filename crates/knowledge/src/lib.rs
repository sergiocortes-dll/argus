use std::fs;
use std::path::{Path, PathBuf};

mod find;
mod sections;
mod work;

pub use find::{Found, fold};
pub use work::{Commit, DOCUMENTS, Facts, Step, Work, delivered_title, is_recorded, record, works};

pub const DOCS_DIR: &str = "docs";
pub const FORMAT: &str = include_str!("format.md");
const OWN_FORMAT: &str = "docs/templates/format.md";
const MOST_PAGES: usize = 1000;

// How the documents of a change are written; a team can have its own.
pub fn format(root: &Path) -> String {
    fs::read_to_string(root.join(OWN_FORMAT)).unwrap_or_else(|_| FORMAT.into())
}

// A document that a person wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub path: String,
    pub title: String,
}

#[derive(Debug, Clone, Default)]
pub struct Library {
    root: PathBuf,
    pub works: Vec<Work>,
    pub pages: Vec<Page>,
}

impl Library {
    pub fn open(root: &Path, repositories: &[String]) -> Self {
        let mut paths = Vec::new();
        paths.extend(Some("ARGUS.md".to_string()).filter(|p| root.join(p).is_file()));
        collect(root, "rules", 3, &mut paths);
        collect(root, DOCS_DIR, 4, &mut paths);
        for repo in repositories {
            let repo = format!("repositories/{repo}");
            collect(root, &repo, 0, &mut paths);
            collect(root, &format!("{repo}/docs"), 4, &mut paths);
        }
        let page = |path: String| Page {
            title: title(&root.join(&path)).unwrap_or_else(|| path.clone()),
            path,
        };
        Self {
            root: root.to_owned(),
            works: works(root),
            pages: paths.into_iter().map(page).collect(),
        }
    }

    pub fn work(&self, id: &str) -> Option<&Work> {
        self.works.iter().find(|work| work.id == id)
    }

    // Other work on the same task or on the same files, the closest first.
    pub fn related<'a>(&'a self, work: &Work) -> Vec<&'a Work> {
        related(&self.works, work)
    }
}

pub fn related<'a>(works: &'a [Work], work: &Work) -> Vec<&'a Work> {
    let shared = |other: &Work| {
        if other.repo != work.repo {
            return 0;
        }
        let files = other.files.iter().filter(|file| work.files.contains(file));
        files.count() + usize::from(work.task.is_some() && other.task == work.task)
    };
    let others = works.iter().filter(|other| other.id != work.id);
    let mut found: Vec<(usize, &Work)> = others.map(|other| (shared(other), other)).collect();
    found.retain(|(count, _)| *count > 0);
    found.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
    found.into_iter().map(|(_, other)| other).collect()
}

fn title(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let title = text.lines().find_map(|line| line.strip_prefix("# "))?;
    Some(title.trim().to_string()).filter(|title| !title.is_empty())
}

// Markdown files under a folder, without the ones Argus writes.
fn collect(root: &Path, folder: &str, depth: usize, found: &mut Vec<String>) {
    let dir = root.join(folder);
    if dir.join(work::RECORD).is_file() || folder == "docs/templates" {
        return;
    }
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .filter(|entry| entry.file_type().is_ok_and(|kind| !kind.is_symlink()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && name != "node_modules")
        .collect();
    names.sort();
    for name in names {
        let path = format!("{folder}/{name}");
        if found.len() >= MOST_PAGES {
            return;
        }
        if root.join(&path).is_dir() {
            if depth > 0 {
                collect(root, &path, depth - 1, found);
            }
        } else if name.to_lowercase().ends_with(".md") {
            found.push(path);
        }
    }
}
