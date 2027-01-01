use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::{Library, Page, Work};

const MOST: usize = 6;
const MOST_FILES: usize = 15;
const MOST_TEXT: usize = 40_000;

// Lowercase and without the accents of Latin letters, so that "accion" finds "Acción".
pub fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            '\\' => '/',
            c => c,
        })
        .collect()
}

struct Entry<'a> {
    item: Found<'a>,
    exact: Vec<String>,
    fields: [(f64, String); 4],
}

#[derive(Debug, Clone, Copy)]
pub enum Found<'a> {
    Work(&'a Work),
    Page(&'a Page),
}

impl Library {
    fn entries(&self) -> Vec<Entry<'_>> {
        let text = |path: &str| fold(&fs::read_to_string(self.root.join(path)).unwrap_or_default());
        let works = self.works.iter().map(|work| {
            let exact = [
                work.task.as_deref(),
                Some(work.id.as_str()),
                work.pull_request_number(),
                work.pull_request.as_deref(),
                work.branch.as_deref(),
            ];
            let commits = work.commits.iter().map(|commit| commit.id.as_str());
            let documents: Vec<String> = work.documents().map(|(_, path)| text(&path)).collect();
            Entry {
                item: Found::Work(work),
                exact: exact
                    .into_iter()
                    .flatten()
                    .chain(commits)
                    .map(fold)
                    .collect(),
                fields: [
                    (5.0, fold(&work.files.join("\n"))),
                    (4.0, fold(&work.title)),
                    (2.0, fold(&work.instruction)),
                    (1.0, documents.join("\n")),
                ],
            }
        });
        let pages = self.pages.iter().map(|page| Entry {
            item: Found::Page(page),
            exact: vec![fold(&page.path)],
            fields: [
                (4.0, fold(&page.path)),
                (4.0, fold(&page.title)),
                (0.0, String::new()),
                (1.0, text(&page.path)),
            ],
        });
        works.chain(pages).collect()
    }

    // The best matches first; words that few of them have count more.
    pub fn search(&self, query: &str) -> Vec<Found<'_>> {
        let words = fold(query);
        let words: BTreeSet<&str> = words
            .split_whitespace()
            .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()))
            .filter(|word| word.chars().count() > 1)
            .collect();
        let entries = self.entries();
        let weight = |entry: &Entry<'_>, word: &str| {
            let same =
                |known: &String| known == word || (word.len() >= 7 && known.starts_with(word));
            if entry.exact.iter().any(same) {
                return 12.0;
            }
            let has = entry.fields.iter().filter(|(_, text)| text.contains(word));
            has.map(|(weight, _)| *weight).fold(0.0, f64::max)
        };
        let mut scores = vec![(0.0, 0); entries.len()];
        for word in &words {
            let found: Vec<f64> = entries.iter().map(|entry| weight(entry, word)).collect();
            let have = found.iter().filter(|w| **w > 0.0).count().max(1) as f64;
            let rare = (1.0 + entries.len() as f64 / have).ln();
            for (score, weight) in scores.iter_mut().zip(found) {
                score.0 += weight * rare;
                score.1 += usize::from(weight > 0.0);
            }
        }
        let mut ranked: Vec<(f64, Found<'_>)> = entries
            .iter()
            .zip(scores)
            .filter(|(_, (_, hits))| *hits > 0 && hits * 2 >= words.len())
            .map(|(entry, (score, hits))| (score * hits as f64, entry.item))
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        ranked.into_iter().map(|(_, item)| item).collect()
    }

    // The route to each match, for an agent.
    pub fn find(&self, query: &str) -> String {
        let found = self.search(query);
        if found.is_empty() {
            return format!(
                "Nothing about {query:?} in {} pieces of work and {} documents. Try fewer words, a file or a task id.",
                self.works.len(),
                self.pages.len()
            );
        }
        let mut out = String::new();
        for (index, item) in found.iter().take(MOST).enumerate() {
            let _ = write!(out, "{}. ", index + 1);
            match item {
                Found::Work(work) => self.describe(work, &mut out),
                Found::Page(page) => {
                    let _ = writeln!(out, "{} (document: {})", page.title, page.path);
                }
            }
        }
        if found.len() > MOST {
            let _ = writeln!(out, "{} more; add words to narrow it.", found.len() - MOST);
        }
        out.push_str("Read a document with docs.read. This is a record of the past: check it against the code.");
        out
    }

    fn describe(&self, work: &Work, out: &mut String) {
        let about = [&work.task, &work.repo].into_iter().flatten();
        let mut about: Vec<&str> = about.map(String::as_str).collect();
        about.push(&work.status);
        let _ = writeln!(out, "{} ({})", work.title, about.join(", "));
        let asked: String = work.instruction.chars().take(200).collect();
        let _ = writeln!(out, "   asked: {}", asked.replace('\n', " "));
        let documents: Vec<String> = work.documents().map(|(_, path)| path).collect();
        let _ = writeln!(out, "   documents: {}", documents.join(", "));
        if let Some(url) = &work.pull_request {
            let _ = writeln!(out, "   pull request: {url}");
        }
        if !work.commits.is_empty() {
            let short = |id: &str| id.get(..10).unwrap_or(id).to_string();
            let ids: Vec<String> = work.commits.iter().map(|c| short(&c.id)).collect();
            let _ = writeln!(out, "   commits: {}", ids.join(", "));
        }
        if !work.files.is_empty() {
            let shown: Vec<&str> = work.files.iter().map(String::as_str).collect();
            let more = match shown.len().saturating_sub(MOST_FILES) {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            let shown = shown[..shown.len().min(MOST_FILES)].join(", ");
            let _ = writeln!(out, "   files: {shown}{more}");
        }
        let related = self.related(work);
        if !related.is_empty() {
            let name = |other: &&Work| match &other.task {
                Some(task) => format!("{} ({task})", other.title),
                None => other.title.clone(),
            };
            let names: Vec<String> = related.iter().take(4).map(name).collect();
            let _ = writeln!(out, "   same files or task: {}", names.join("; "));
        }
    }

    // Only what the library lists can be read, so it never reaches secrets or other folders.
    pub fn read(&self, path: &str) -> Result<String> {
        let path = path.trim().replace('\\', "/");
        let listed = self.pages.iter().any(|page| page.path == path)
            || self
                .works
                .iter()
                .any(|work| work.documents().any(|(_, known)| known == path));
        if !listed {
            bail!("{path:?} is not a document of the team; docs.find gives the paths");
        }
        read_text(&self.root.join(&path))
    }
}

fn read_text(path: &Path) -> Result<String> {
    let bytes = fs::read(path).with_context(|| path.display().to_string())?;
    let text = String::from_utf8_lossy(&bytes);
    if text.chars().count() <= MOST_TEXT {
        return Ok(text.into_owned());
    }
    let start: String = text.chars().take(MOST_TEXT).collect();
    Ok(format!("{start}\n\n(cut: the document is longer)"))
}
