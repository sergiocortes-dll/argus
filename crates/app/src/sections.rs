use render::Span;
use runs::Outcome;

use crate::canvas::{ACCENT, BAD, BORDER, GOOD, MUTED, RAISED, SURFACE, TEXT, WARN};
use crate::factory::{Factory, Hit, Screen};
use crate::layout::Area;
use crate::pages::Page as Data;
use crate::panel::Pick;
use crate::screens::{Page, ago, back_link, heading, notice, run_card};
use crate::shortcuts::Action;

const MOST_WORK: usize = 30;

pub(crate) type At = (f32, f32, f32);

pub(crate) struct Row<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    pub right: (&'a str, [u8; 3]),
    pub hit: Option<Hit>,
}

pub(crate) fn row(c: &mut Page<'_>, (x, y, w): At, row: Row<'_>) -> f32 {
    let u = c.unit;
    let title = c.ink(TEXT, 1.0, true);
    let small = c.ink(MUTED, 0.93, false);
    let lines = if row.detail.is_empty() {
        0.0
    } else {
        c.line_height(small) + 2.0 * u
    };
    let h = c.line_height(title) + lines + 20.0 * u;
    let area = Area { x, y, w, h };
    let hot = row.hit.is_some_and(|hit| c.hit(area, hit));
    let (fill, border) = if hot {
        (RAISED, ACCENT)
    } else {
        (SURFACE, BORDER)
    };
    c.card(area, fill, border);
    let pad = 16.0 * u;
    let ink = c.ink(row.right.1, 0.86, false);
    let side = c.text_width(row.right.0, ink);
    let top = y + 10.0 * u;
    c.line(x + pad, top, w - 3.0 * pad - side, row.title, title);
    c.line(
        x + w - pad - side,
        top + 2.0 * u,
        side + u,
        row.right.0,
        ink,
    );
    if !row.detail.is_empty() {
        let below = top + c.line_height(title) + 2.0 * u;
        c.line(x + pad, below, w - 2.0 * pad, row.detail, small);
    }
    y + h + 8.0 * u
}

pub(crate) fn group(c: &mut Page<'_>, (x, y, w): At, name: &str) -> f32 {
    let ink = c.ink(TEXT, 1.08, true);
    c.line(x, y, w, name, ink);
    y + c.line_height(ink) + 8.0 * c.unit
}

pub(crate) fn hint(c: &mut Page<'_>, (x, y, w): At, text: &str) -> f32 {
    let spans = vec![Span {
        text: text.into(),
        color: MUTED,
        bold: false,
        mono: false,
    }];
    y + c.paragraph(x, y, w, c.body, spans) + 12.0 * c.unit
}

pub(crate) fn loading(c: &mut Page<'_>, factory: &Factory, at: At) -> f32 {
    if factory.notice.is_some() {
        return at.1;
    }
    hint(c, at, "Reading…")
}

pub(crate) fn work(c: &mut Page<'_>, factory: &Factory, (x, y, w): At) -> f32 {
    let u = c.unit;
    let summary = "Open tasks and the worktree of each one.";
    let y = heading(
        c,
        (x, y, w),
        "Work",
        summary,
        Some(("New task", Hit::NewTask)),
    );
    let mut y = notice(c, factory, x, y, w);
    let Some(Data::Work(work)) = &factory.page else {
        return loading(c, factory, (x, y, w));
    };
    if work.tasks.is_empty() {
        let text = "No open tasks. A task gives the work an id, a branch and a folder of its own.";
        y = hint(c, (x, y, w), text);
    }
    for task in &work.tasks {
        let title = c.ink(TEXT, 1.0, true);
        let small = c.ink(MUTED, 0.93, false);
        let line = c.line_height(title);
        let button = c.button_height();
        let count = task.worktrees.len() as f32;
        let extra = f32::from(u8::from(task.more_repositories));
        let area = Area {
            x,
            y,
            w,
            h: line + (count + extra) * (button + 6.0 * u) + 26.0 * u,
        };
        c.card(area, SURFACE, BORDER);
        let pad = 16.0 * u;
        let mut at = y + 12.0 * u;
        let side = c.text_width(&task.kind, small);
        let name = format!("{}  {}", task.id, task.title);
        c.line(x + pad, at, w - 3.0 * pad - side, &name, title);
        c.line(x + w - pad - side, at, side + u, &task.kind, small);
        at += line + 8.0 * u;
        for tree in &task.worktrees {
            let start = if task.worktrees.len() == 1 {
                task.id.clone()
            } else {
                tree.dir.to_string_lossy().into_owned()
            };
            let start = Hit::NewWork(None, Some(start));
            let mut left = x + pad;
            left += c.button(left, at, "Start work", true, start) + 8.0 * u;
            let open = Hit::Pick(Pick::Open(tree.dir.clone()));
            left += c.button(left, at, "Open terminal", false, open) + 14.0 * u;
            let text = format!("{} · {}", tree.repo, tree.branch);
            let top = at + (button - c.line_height(small)) / 2.0;
            c.line(left, top, x + w - pad - left, &text, small);
            at += button + 6.0 * u;
        }
        if task.more_repositories {
            let hit = Hit::Pick(Pick::WorktreeFor(task.id.clone()));
            c.button(x + pad, at, "Add a worktree", false, hit);
        }
        y += area.h + 10.0 * u;
    }
    y = group(c, (x, y + 8.0 * u, w), "Repositories");
    for (name, detail) in &work.repositories {
        let item = Row {
            title: name,
            detail,
            right: ("", MUTED),
            hit: None,
        };
        y = row(c, (x, y, w), item);
    }
    if work.repositories.is_empty() {
        let text = match work.git {
            Some(_) => "No repositories yet.",
            None => "No repositories yet. Connect a git provider to add them.",
        };
        y = hint(c, (x, y, w), text);
    }
    let mut left = x;
    if let Some(git) = &work.git {
        let add = Hit::Pick(Pick::Remotes);
        left += c.button(left, y, "Add a repository", false, add) + 10.0 * u;
        let text = format!("Reconnect {git}");
        c.button(left, y, &text, false, Hit::Pick(Pick::Connect));
    } else {
        let connect = Hit::Pick(Pick::Connect);
        c.button(left, y, "Connect a git provider", false, connect);
    }
    y + c.button_height()
}

pub(crate) fn pipelines(c: &mut Page<'_>, factory: &Factory, (x, y, w): At, now: u64) -> f32 {
    let u = c.unit;
    let summary = "The steps each kind of work follows, and every run.";
    let action = Some(("New work", Hit::NewWork(None, None)));
    let y = heading(c, (x, y, w), "Pipelines", summary, action);
    let mut y = notice(c, factory, x, y, w);
    let Some(Data::Pipelines(data)) = &factory.page else {
        return loading(c, factory, (x, y, w));
    };
    for error in &data.errors {
        let ink = c.ink(BAD, 1.0, false);
        c.line(x, y, w, error, ink);
        y += c.line_height(ink) + 6.0 * u;
    }
    for pipeline in &data.found {
        let stages: Vec<String> = pipeline
            .stages
            .iter()
            .map(|(name, gate)| match gate {
                true => format!("{name} (you approve)"),
                false => name.clone(),
            })
            .collect();
        let stages = stages.join("  ›  ");
        let item = Row {
            title: &format!("{}: {}", pipeline.name, pipeline.description),
            detail: &stages,
            right: ("start", ACCENT),
            hit: Some(Hit::NewWork(Some(pipeline.name.clone()), None)),
        };
        y = row(c, (x, y, w), item);
    }
    if data.found.is_empty() {
        let text = "No pipelines yet. The generic one plans, builds, checks, reviews and delivers.";
        y = hint(c, (x, y, w), text);
        c.button(x, y, "Add the generic pipeline", true, Hit::AddPipeline);
        y += c.button_height() + 10.0 * u;
    }
    if !data.actions.is_empty() {
        y = group(c, (x, y + 10.0 * u, w), "Actions");
        for (name, description) in &data.actions {
            let item = Row {
                title: name,
                detail: description,
                right: ("run", ACCENT),
                hit: Some(Hit::Pick(Pick::Action(name.clone()))),
            };
            y = row(c, (x, y, w), item);
        }
    }
    if !factory.cards.is_empty() {
        y = group(c, (x, y + 10.0 * u, w), "Runs");
        for card in &factory.cards {
            y = run_card(c, card, (x, y, w), now) + 8.0 * u;
        }
    }
    y
}

fn thousands(tokens: u64) -> String {
    match tokens {
        0..1_000 => tokens.to_string(),
        1_000..1_000_000 => format!("{:.1}k", tokens as f64 / 1e3),
        _ => format!("{:.1}M", tokens as f64 / 1e6),
    }
}

fn duration(run: &runs::Summary) -> String {
    let Some(end) = run.finished else {
        return String::new();
    };
    match end.saturating_sub(run.started) / 1000 {
        seconds @ 0..60 => format!(" · {seconds} s"),
        seconds => format!(" · {} min {} s", seconds / 60, seconds % 60),
    }
}

pub(crate) fn agents(c: &mut Page<'_>, factory: &Factory, (x, y, w): At, now: u64) -> f32 {
    let u = c.unit;
    let summary = "Who does the work, and what each one did.";
    let action = Some(("Talk to the agent", Hit::Do(Action::Agent)));
    let y = heading(c, (x, y, w), "Agents", summary, action);
    let mut y = notice(c, factory, x, y, w);
    let Some(Data::Agents(data)) = &factory.page else {
        return loading(c, factory, (x, y, w));
    };
    for employee in &data.employees {
        let engine = match employee.profile.as_str() {
            "" => String::new(),
            profile => format!(" · {profile}"),
        };
        let times = match employee.done {
            0 => String::new(),
            1 => "1 stage done".into(),
            many => format!("{many} stages done"),
        };
        let title = match employee.name == employee.job {
            true => employee.name.clone(),
            false => format!("{} · {}", employee.name, employee.job),
        };
        let item = Row {
            title: &title,
            detail: &format!("{}{engine}", employee.about),
            right: (&times, MUTED),
            hit: employee
                .file
                .clone()
                .map(|file| Hit::Show(Screen::Doc(file))),
        };
        y = row(c, (x, y, w), item);
    }
    for error in &data.errors {
        y = hint(c, (x, y, w), error);
    }
    y = group(c, (x, y + 10.0 * u, w), "Engines");
    for profile in &data.profiles {
        let detail = match profile.stages.is_empty() {
            true => "No pipeline stage uses it.".into(),
            false => format!("Works on {}", profile.stages.join(", ")),
        };
        let item = Row {
            title: &format!("{} · {}", profile.name, profile.engine),
            detail: &detail,
            right: (if profile.active { "default" } else { "" }, GOOD),
            hit: None,
        };
        y = row(c, (x, y, w), item);
    }
    y = group(c, (x, y + 10.0 * u, w), "Recent runs");
    if data.runs.is_empty() {
        return hint(c, (x, y, w), "No agent has worked in this team yet.");
    }
    let (input, output) = data.tokens;
    let total = format!(
        "{} runs in total · {} tokens read, {} written",
        data.total,
        thousands(input),
        thousands(output)
    );
    y = hint(c, (x, y, w), &total);
    for (title, run) in &data.runs {
        let (word, color) = match run.outcome {
            Outcome::Running => ("working", ACCENT),
            Outcome::Done => ("done", GOOD),
            Outcome::Failed => ("failed", BAD),
            _ => ("stopped", WARN),
        };
        let detail = format!(
            "{} · {}{} · {} tools · {} tokens written",
            run.engine,
            ago(now, Some(run.started)),
            duration(run),
            run.tools,
            thousands(run.output_tokens)
        );
        let item = Row {
            title,
            detail: &detail,
            right: (word, color),
            hit: Some(Hit::Pick(Pick::Run(run.id.clone()))),
        };
        y = row(c, (x, y, w), item);
    }
    y
}

pub(crate) fn docs(c: &mut Page<'_>, factory: &Factory, (x, y, w): At, now: u64) -> f32 {
    let u = c.unit;
    let summary = "What was asked, decided and delivered, and the guides of the team.";
    let y = heading(c, (x, y, w), "Docs", summary, Some(("Find", Hit::Find)));
    let mut y = notice(c, factory, x, y, w);
    let Some(Data::Docs(works, groups)) = &factory.page else {
        return loading(c, factory, (x, y, w));
    };
    y = group(c, (x, y, w), "Work");
    if works.is_empty() {
        y = hint(
            c,
            (x, y, w),
            "Each piece of work leaves its spec, plan, tasks, decisions and result here.",
        );
    }
    let shown = &works[..works.len().min(MOST_WORK)];
    y = crate::route::work_rows(c, shown, (x, y, w), now);
    if works.len() > MOST_WORK {
        let text = format!("{} more: use Find.", works.len() - MOST_WORK);
        y = hint(c, (x, y, w), &text);
    }
    y += 10.0 * u;
    for docs in groups {
        y = group(c, (x, y, w), &docs.name);
        for (name, path) in &docs.files {
            let ink = c.ink(TEXT, 1.0, false);
            let area = Area {
                x: x - 8.0 * u,
                y,
                w: w + 8.0 * u,
                h: c.line_height(ink) + 10.0 * u,
            };
            let hot = c.hit(area, Hit::Show(Screen::Doc(path.clone())));
            if hot {
                c.rect(area, RAISED, 7.0);
            }
            let ink = c.ink(if hot { ACCENT } else { TEXT }, 1.0, false);
            c.line(x, y + 5.0 * u, w, name, ink);
            y += area.h;
        }
        y += 18.0 * u;
    }
    y
}

pub(crate) fn doc_header(c: &mut Page<'_>, factory: &Factory, (x, y, w): At) -> f32 {
    let (back, screen) = match &factory.page {
        Some(Data::Doc(_, _, Some(work))) => ("Its work", Screen::Route(work.clone())),
        _ => ("Docs", Screen::Docs),
    };
    let y = back_link(c, (x, y), back, screen);
    let y = notice(c, factory, x, y, w);
    let Some(Data::Doc(name, ..)) = &factory.page else {
        return y;
    };
    let ink = c.ink(MUTED, 1.0, true);
    c.line(x, y, w, name, ink);
    let y = y + c.line_height(ink) + 10.0 * c.unit;
    let line = Area {
        x,
        y,
        w,
        h: c.unit.max(1.0).round(),
    };
    c.rect(line, BORDER, 0.0);
    y + 14.0 * c.unit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_counts_are_short() {
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(12_345), "12.3k");
        assert_eq!(thousands(2_500_000), "2.5M");
    }
}
