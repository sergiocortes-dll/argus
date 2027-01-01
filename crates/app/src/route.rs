use std::path::Path;

use knowledge::Work;

use crate::App;
use crate::canvas::{ACCENT, BAD, BORDER, GOOD, MUTED, RAISED, SURFACE, TEXT, WARN};
use crate::factory::{Factory, Hit, Screen};
use crate::layout::Area;
use crate::pages::Page as Data;
use crate::panel::{Entry, Panel, Pick};
use crate::screens::{Page, ago, back_link, heading, notice, shorten};
use crate::sections::{At, Row, group, hint, loading, row};

const MOST_FILES: usize = 24;
const NARROWEST: f32 = 150.0;
const TITLE: usize = 110;

struct Node {
    title: String,
    detail: String,
    color: [u8; 3],
    hit: Option<Hit>,
}

fn node(title: impl Into<String>, detail: impl Into<String>, hit: Option<Hit>) -> Node {
    Node {
        title: title.into(),
        detail: detail.into(),
        color: TEXT,
        hit,
    }
}

pub(crate) fn status_color(status: &str) -> [u8; 3] {
    match status {
        "done" => GOOD,
        "failed" => BAD,
        "waiting" => WARN,
        "working" => ACCENT,
        _ => MUTED,
    }
}

fn columns(work: &Work, root: &Path) -> Vec<(&'static str, Vec<Node>)> {
    let run = Hit::Show(Screen::Run(work.id.clone()));
    let asked = work.instruction.lines().next().unwrap_or_default();
    let mut asks = vec![node("Instruction", asked, Some(run))];
    if let Some(url) = &work.issue {
        asks.push(node("Issue", url, Some(Hit::Open(url.clone()))));
    }
    if let Some(task) = &work.task {
        let hit = Hit::Show(Screen::Task(task.clone()));
        asks.push(node(task, "task", Some(hit)));
    }
    let documents = work.documents().map(|(name, path)| {
        let mut title = name.to_string();
        title[..1].make_ascii_uppercase();
        let hit = Hit::Show(Screen::Doc(root.join(path)));
        node(title, format!("{name}.md"), Some(hit))
    });
    let steps = work.steps.iter().map(|step| Node {
        title: step.name.clone(),
        detail: if step.ok { "passed" } else { "failed" }.into(),
        color: if step.ok { TEXT } else { BAD },
        hit: step.run.clone().map(|run| Hit::Pick(Pick::Run(run))),
    });
    let mut out: Vec<Node> = work
        .commits
        .iter()
        .map(|commit| {
            let id = commit.id.get(..10).unwrap_or(&commit.id);
            let page = work.pull_request.as_deref().and_then(|url| {
                let (repo, _) = url.split_once("/pull/")?;
                Some(Hit::Open(format!("{repo}/commit/{}", commit.id)))
            });
            node(format!("Commit {id}"), &commit.title, page)
        })
        .collect();
    if let Some(url) = &work.pull_request {
        let number = work.pull_request_number().unwrap_or_default();
        let title = format!("Pull request {number}");
        out.push(node(title, url, Some(Hit::Open(url.clone()))));
    }
    let repo = work.repo.clone().unwrap_or_default();
    let mut files: Vec<Node> = work
        .files
        .iter()
        .take(MOST_FILES)
        .map(|file| {
            let (folder, name) = file.rsplit_once('/').unwrap_or(("", file));
            let hit = Hit::Show(Screen::File(repo.clone(), file.clone()));
            let folder = if folder.is_empty() {
                "top folder"
            } else {
                folder
            };
            node(name, folder, Some(hit))
        })
        .collect();
    if let more @ 1.. = work.files.len().saturating_sub(MOST_FILES) {
        files.push(node(format!("{more} more"), "in the result", None));
    }
    let mut columns = vec![
        ("Asked", asks),
        ("Documents", documents.collect()),
        ("Work", steps.collect()),
        ("Delivered", out),
        ("Files", files),
    ];
    columns.retain(|(_, nodes)| !nodes.is_empty());
    columns
}

fn draw_node(c: &mut Page<'_>, node: &Node, area: Area) {
    let u = c.unit;
    let hot = node.hit.clone().is_some_and(|hit| c.hit(area, hit));
    let (fill, border) = if hot {
        (RAISED, ACCENT)
    } else {
        (SURFACE, BORDER)
    };
    c.card(area, fill, border);
    let title = c.ink(node.color, 0.93, true);
    let small = c.ink(MUTED, 0.82, false);
    let (x, w) = (area.x + 10.0 * u, area.w - 20.0 * u);
    let top = area.y + 7.0 * u;
    c.line(x, top, w, &node.title, title);
    c.line(x, top + c.line_height(title), w, &node.detail, small);
}

// Every column hangs from the one before it.
fn graph(c: &mut Page<'_>, columns: &[(&str, Vec<Node>)], (x, y, w): At) -> f32 {
    let u = c.unit;
    let line = u.max(1.0).round();
    let label = c.ink(MUTED, 0.86, true);
    let tall =
        c.line_height(c.ink(TEXT, 0.93, true)) + c.line_height(c.ink(TEXT, 0.82, false)) + 14.0 * u;
    let gap = 26.0 * u;
    let space = 8.0 * u;
    let count = columns.len().max(1) as f32;
    let width = (w - gap * (count - 1.0)) / count;
    let beside = width >= NARROWEST * u;
    let mut top = y;
    let mut bottom = y;
    let mut last = y;
    for (index, (name, nodes)) in columns.iter().enumerate() {
        let (left, width) = match beside {
            true => (x + index as f32 * (width + gap), width),
            false => (x + gap, w - gap),
        };
        let first = if beside { y } else { top };
        c.line(left, first, width, name, label);
        let start = first + c.line_height(label) + 6.0 * u;
        let rail = left - gap / 2.0;
        let middle = |index: usize| start + index as f32 * (tall + space) + tall / 2.0;
        if index > 0 || !beside {
            let from = if beside { left - gap } else { rail };
            let mut stroke = |x, y, w, h| c.rect(Area { x, y, w, h }, BORDER, 0.0);
            if beside {
                stroke(from, middle(0), gap / 2.0, line);
            }
            let above = if beside || index == 0 {
                middle(0)
            } else {
                last
            };
            let end = middle(nodes.len() - 1);
            stroke(rail, above, line, end - above + line);
            last = end;
            for index in 0..nodes.len() {
                stroke(rail, middle(index), gap / 2.0, line);
            }
        }
        for (index, node) in nodes.iter().enumerate() {
            let area = Area {
                x: left,
                y: start + index as f32 * (tall + space),
                w: width,
                h: tall,
            };
            draw_node(c, node, area);
        }
        top = start + nodes.len() as f32 * (tall + space) + 8.0 * u;
        bottom = bottom.max(top);
    }
    bottom
}

pub(crate) fn work_rows(c: &mut Page<'_>, works: &[Work], (x, mut y, w): At, now: u64) -> f32 {
    for work in works {
        let mut about: Vec<&str> = [&work.task, &work.repo]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        let when = ago(now, work.at);
        about.push(&when);
        let files = match work.files.len() {
            0 => String::new(),
            1 => "1 file".into(),
            count => format!("{count} files"),
        };
        about.push(&files);
        about.retain(|part| !part.is_empty());
        let item = Row {
            title: &shorten(&work.title, TITLE),
            detail: &about.join(" · "),
            right: (&work.status, status_color(&work.status)),
            hit: Some(Hit::Show(Screen::Route(work.id.clone()))),
        };
        y = row(c, (x, y, w), item);
    }
    y
}

pub(crate) fn route(c: &mut Page<'_>, factory: &Factory, (x, y, w): At, now: u64) -> f32 {
    let u = c.unit;
    let y = back_link(c, (x, y), "Docs", Screen::Docs);
    let y = notice(c, factory, x, y, w);
    let Some(Data::Route(root, work, related)) = &factory.page else {
        return loading(c, factory, (x, y, w));
    };
    let mut about: Vec<&str> = vec![&work.status];
    about.extend(work.repo.as_deref());
    about.extend(work.branch.as_deref());
    let title = shorten(&work.title, TITLE);
    let y = heading(c, (x, y, w), &title, &about.join(" · "), None);
    let mut y = graph(c, &columns(work, root), (x, y, w));
    if !related.is_empty() {
        y = group(c, (x, y + 10.0 * u, w), "Same files or task");
        y = work_rows(c, related, (x, y, w), now);
    }
    y
}

// The work that shares a file or a task.
pub(crate) fn shared(c: &mut Page<'_>, factory: &Factory, (x, y, w): At, now: u64) -> f32 {
    let y = back_link(c, (x, y), "Docs", Screen::Docs);
    let y = notice(c, factory, x, y, w);
    let (title, summary) = match &factory.screen {
        Screen::File(repo, file) => (file, format!("Work that changed this file of {repo}.")),
        Screen::Task(task) => (task, "Work done for this task.".into()),
        _ => return y,
    };
    let y = heading(c, (x, y, w), title, &summary, None);
    let Some(Data::Shared(works)) = &factory.page else {
        return loading(c, factory, (x, y, w));
    };
    if works.is_empty() {
        return hint(c, (x, y, w), "Nothing recorded yet.");
    }
    work_rows(c, works, (x, y, w), now)
}

impl App {
    pub(crate) fn find_document(&mut self) {
        let mut panel = Panel::new("Find", "Nothing has those words");
        if let Some(Ok((root, team))) = self.teams.as_ref().map(|teams| teams.active_team()) {
            let library = crate::library::open(&root, &team);
            let works = library.works.iter().map(|work| {
                let task = work.task.as_deref().unwrap_or("-");
                Entry {
                    label: format!(" {task:<12} {}", work.title),
                    search: format!(
                        "{task} {} {} {}",
                        work.title,
                        work.instruction,
                        work.files.join(" ")
                    ),
                    pick: Pick::Page(Screen::Route(work.id.clone())),
                }
            });
            let pages = library.pages.iter().map(|page| Entry {
                label: format!(" {:<12} {} · {}", "document", page.title, page.path),
                search: format!("{} {}", page.title, page.path),
                pick: Pick::Page(Screen::Doc(root.join(&page.path))),
            });
            panel.entries = works.chain(pages).collect();
        }
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }
}
