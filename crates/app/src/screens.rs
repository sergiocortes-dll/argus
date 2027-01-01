use pipelines::Status;
use render::{GridPlacement, Image, Renderer, Span};
use terminal_infra::{Key, NamedKey};

use crate::canvas::{ACCENT, BAD, BORDER, Canvas, GOOD, MUTED, RAISED, SURFACE, TEXT, Tones, WARN};
use crate::factory::{Factory, Hit, Screen};
use crate::form;
use crate::layout::Area;
use crate::pages::{self, Body, Card, Detail, LineKind, Mark};
use crate::panel::Pick;
use crate::route;
use crate::sections;
use crate::shortcuts::Action;
use crate::view::{self, Metrics};
use crate::watch::Phase;
use crate::{App, FrameData};

const SIDEBAR: f32 = 176.0;
const TOPBAR: f32 = 44.0;
const NARROW: f32 = 760.0;
pub(crate) const COLUMN: f32 = 980.0;
const RECENT: usize = 12;
const STICKY: f32 = 0.55;

const NAV: [(&str, Screen); 6] = [
    ("Home", Screen::Home),
    ("Work", Screen::Work),
    ("Pipelines", Screen::Pipelines),
    ("Agents", Screen::Agents),
    ("Docs", Screen::Docs),
    ("Terminal", Screen::Terminal),
];

pub(crate) type Page<'a> = Canvas<'a>;

pub(crate) struct Scene<'a> {
    pub renderer: &'a mut Renderer,
    pub frame: &'a mut FrameData,
    pub metrics: Metrics,
    pub tones: Tones,
    pub scale: f32,
    pub body: f32,
    pub pointer: Option<(f32, f32)>,
    pub preedit: Option<&'a str>,
    pub team: Option<String>,
    pub now: u64,
}

fn status_look(status: Status) -> (&'static str, [u8; 3]) {
    match status {
        Status::Waiting => ("waiting for you", WARN),
        Status::Running => ("working", ACCENT),
        Status::Done => ("done", GOOD),
        Status::Failed => ("failed", BAD),
        Status::Rejected => ("rejected", MUTED),
    }
}

fn look_of(card: &Card) -> (&'static str, [u8; 3]) {
    match card.pull {
        Some(Phase::Looking | Phase::Working) => ("watching", ACCENT),
        Some(Phase::Ready) => ("ready to merge", GOOD),
        Some(Phase::Stuck) => ("needs you", WARN),
        Some(Phase::Ended) | None => status_look(card.status),
    }
}

pub(crate) fn ago(now: u64, at: Option<u64>) -> String {
    let Some(at) = at else {
        return String::new();
    };
    let minutes = now.saturating_sub(at) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..60 => format!("{minutes} min ago"),
        60..1440 => format!("{} h ago", minutes / 60),
        _ => format!("{} d ago", minutes / 1440),
    }
}

pub(crate) fn shorten(text: &str, max: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= max {
        return text;
    }
    let cut: String = text.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

// The window without the navigation: a sidebar, or a bar at the top of a narrow window.
pub(crate) fn content(shown: bool, (width, height): (u32, u32), scale: f32) -> Area {
    let (width, height) = (width as f32, height as f32);
    let (left, top) = match (shown, width >= NARROW * scale) {
        (false, _) => (0.0, 0.0),
        (true, true) => ((SIDEBAR * scale).round(), 0.0),
        (true, false) => (0.0, (TOPBAR * scale).round()),
    };
    Area {
        x: left,
        y: top,
        w: width - left,
        h: (height - top).max(0.0),
    }
}

fn section(factory: &Factory) -> &Screen {
    let screen = match &factory.screen {
        Screen::Form => &factory.back,
        screen => screen,
    };
    match screen {
        Screen::Run(_) | Screen::Form => &Screen::Home,
        Screen::Doc(_) | Screen::Route(_) | Screen::File(..) | Screen::Task(_) => &Screen::Docs,
        screen => screen,
    }
}

fn sidebar(c: &mut Page<'_>, factory: &Factory, area: Area, team: Option<&str>) {
    let u = c.unit;
    c.clip = area;
    c.rect(area, SURFACE, 0.0);
    let edge = Area {
        x: area.x + area.w - u.max(1.0).round(),
        w: u.max(1.0).round(),
        ..area
    };
    c.rect(edge, BORDER, 0.0);
    let title = c.ink(TEXT, 1.2, true);
    let x = area.x + 20.0 * u;
    c.line(x, 18.0 * u, area.w, "Argus", title);
    let mut y = 60.0 * u;
    let row = c.button_height();
    let small = c.ink(MUTED, 0.86, false);
    let waiting = factory.cards.iter().filter(|c| c.status == Status::Waiting);
    let waiting = waiting.count();
    for (name, screen) in NAV {
        let active = *section(factory) == screen;
        let item = Area {
            x: area.x + 10.0 * u,
            y,
            w: area.w - 20.0 * u,
            h: row,
        };
        let badge = screen == Screen::Home && waiting > 0;
        let hot = c.hit(item, Hit::Show(screen));
        if active || hot {
            c.rect(item, RAISED, 7.0);
        }
        let ink = c.ink(if active || hot { TEXT } else { MUTED }, 1.0, active);
        let top = y + (row - c.line_height(ink)) / 2.0;
        c.line(x, top, item.w, name, ink);
        if badge {
            let ink = c.ink(WARN, 0.93, true);
            let count = waiting.to_string();
            let w = c.text_width(&count, ink);
            c.line(item.x + item.w - w - 12.0 * u, top, w + u, &count, ink);
        }
        y += row + 2.0 * u;
    }
    let item = Area {
        x: area.x + 10.0 * u,
        y: area.y + area.h - row - 12.0 * u,
        w: area.w - 20.0 * u,
        h: row,
    };
    if item.y > y {
        if c.hit(item, Hit::Do(Action::Teams)) {
            c.rect(item, RAISED, 7.0);
        }
        let label = match team {
            Some(team) => format!("Team: {team}"),
            None => "Choose a team".into(),
        };
        let top = item.y + (row - c.line_height(small)) / 2.0;
        c.line(x, top, item.w - 16.0 * u, &label, small);
    }
}

fn topbar(c: &mut Page<'_>, factory: &Factory, area: Area) {
    let u = c.unit;
    c.clip = area;
    c.rect(area, SURFACE, 0.0);
    let edge = Area {
        y: area.y + area.h - u.max(1.0).round(),
        h: u.max(1.0).round(),
        ..area
    };
    c.rect(edge, BORDER, 0.0);
    let row = c.button_height();
    let y = area.y + (area.h - row) / 2.0;
    let mut x = area.x + 6.0 * u;
    for (name, screen) in NAV {
        let active = *section(factory) == screen;
        let ink = c.ink(if active { TEXT } else { MUTED }, 1.0, active);
        let item = Area {
            x,
            y,
            w: c.text_width(name, ink) + 18.0 * u,
            h: row,
        };
        if c.hit(item, Hit::Show(screen)) || active {
            c.rect(item, RAISED, 7.0);
        }
        let top = y + (row - c.line_height(ink)) / 2.0;
        c.line(x + 9.0 * u, top, item.w, name, ink);
        x += item.w + 2.0 * u;
    }
}

pub(crate) fn run_card(c: &mut Page<'_>, card: &Card, (x, y, w): (f32, f32, f32), now: u64) -> f32 {
    let u = c.unit;
    let h = (c.body * (1.45 + 0.86 * 1.45) + 30.0 * u).round();
    let area = Area { x, y, w, h };
    let hit = Hit::Show(Screen::Run(card.id.clone()));
    let hot = c.hit(area, hit);
    let border = if hot { ACCENT } else { BORDER };
    c.card(area, if hot { RAISED } else { SURFACE }, border);
    let (word, color) = look_of(card);
    let pad = 16.0 * u;
    let small = c.ink(MUTED, 0.86, false);
    let strong = c.ink(TEXT, 1.0, true);
    let status = c.ink(color, 0.86, true);
    let mut y = area.y + 12.0 * u;
    let width = area.w - 2.0 * pad;
    let badge = c.text_width(word, status);
    c.line(
        area.x + pad,
        y,
        width - badge - pad,
        &pages::title(&card.instruction),
        strong,
    );
    let right = area.x + area.w - pad - badge;
    c.line(right, y + 2.0 * u, badge + u, word, status);
    y += c.line_height(strong) + 4.0 * u;
    let when = ago(now, card.at);
    let when_width = c.text_width(&when, small);
    let about = format!("{} · {}", card.pipeline, card.detail);
    c.line(area.x + pad, y, width - when_width - pad, &about, small);
    c.line(
        area.x + area.w - pad - when_width,
        y,
        when_width + u,
        &when,
        small,
    );
    area.y + h
}

// Title, optional button at the right and summary; returns the y below.
pub(crate) fn heading(
    c: &mut Page<'_>,
    (x, mut y, width): (f32, f32, f32),
    title: &str,
    summary: &str,
    action: Option<(&str, Hit)>,
) -> f32 {
    let u = c.unit;
    let large = c.ink(TEXT, 1.6, true);
    let small = c.ink(MUTED, 1.0, false);
    let mut room = width;
    if let Some((label, hit)) = action {
        let ink = c.ink(TEXT, 1.0, true);
        let w = c.text_width(label, ink) + 28.0 * u;
        c.button(x + width - w, y, label, true, hit);
        room -= w + 12.0 * u;
    }
    c.line(x, y, room, title, large);
    y += c.line_height(large) + 4.0 * u;
    c.line(x, y, width, summary, small);
    y + c.line_height(small) + 20.0 * u
}

pub(crate) fn notice(c: &mut Page<'_>, factory: &Factory, x: f32, y: f32, width: f32) -> f32 {
    let Some(notice) = &factory.notice else {
        return y;
    };
    let spans = vec![Span {
        text: notice.clone(),
        color: BAD,
        bold: false,
        mono: false,
    }];
    y + c.paragraph(x, y, width, c.body, spans) + 14.0 * c.unit
}

pub(crate) fn no_team(c: &mut Page<'_>, x: f32, y: f32, width: f32) -> f32 {
    let u = c.unit;
    let summary = "Work belongs to a team: its repositories, tasks, rules and agents.";
    let y = heading(c, (x, y, width), "Welcome to Argus", summary, None);
    let teams = Hit::Do(Action::Teams);
    let w = c.button(x, y, "Choose or create a team", true, teams);
    let terminal = Hit::Show(Screen::Terminal);
    c.button(x + w + 10.0 * u, y, "Open the terminal", false, terminal);
    y + c.button_height()
}

fn home(
    c: &mut Page<'_>,
    factory: &Factory,
    (x, y, width): (f32, f32, f32),
    team: &str,
    now: u64,
) -> f32 {
    let u = c.unit;
    let title = c.ink(TEXT, 1.08, true);
    let waiting = |card: &&Card| card.status == Status::Waiting;
    let running = |card: &&Card| card.status == Status::Running;
    let summary = match factory.cards.iter().filter(waiting).count() {
        _ if !factory.ready => "Reading the runs…".into(),
        0 => "Nothing is waiting for you.".into(),
        1 => "1 run is waiting for you.".into(),
        n => format!("{n} runs are waiting for you."),
    };
    let action = Some(("New work", Hit::NewWork(None, None)));
    let y = heading(c, (x, y, width), team, &summary, action);
    let mut y = notice(c, factory, x, y, width);
    if factory.ready && factory.cards.is_empty() {
        let small = c.ink(MUTED, 1.0, false);
        let text = "No runs yet. Start with New work: give one instruction and approve the plan.";
        c.line(x, y, width, text, small);
        return y + c.line_height(small);
    }
    let pull = |card: &&Card| card.pull.is_some_and(|phase| phase != Phase::Ended);
    let finished = factory.cards.iter();
    let finished = finished.filter(|card| !waiting(card) && !running(card) && !pull(card));
    let sections: [(&str, Vec<&Card>); 4] = [
        (
            "Waiting for you",
            factory.cards.iter().filter(waiting).collect(),
        ),
        (
            "In progress",
            factory.cards.iter().filter(running).collect(),
        ),
        ("Pull requests", factory.cards.iter().filter(pull).collect()),
        ("Recent", finished.take(RECENT).collect()),
    ];
    for (name, cards) in sections.iter().filter(|(_, cards)| !cards.is_empty()) {
        c.line(x, y, width, name, title);
        y += c.line_height(title) + 8.0 * u;
        for card in cards {
            y = run_card(c, card, (x, y, width), now) + 8.0 * u;
        }
        y += 14.0 * u;
    }
    y
}

fn stage_row(c: &mut Page<'_>, detail: &Detail, x: f32, y: f32, width: f32) -> f32 {
    let u = c.unit;
    let mut at = x;
    let mut y = y;
    let ink = c.ink(MUTED, 0.93, false);
    let height = c.line_height(ink);
    for (name, mark) in &detail.stages {
        let (sign, color) = match mark {
            Mark::Done => ("✓", GOOD),
            Mark::Skipped => ("–", MUTED),
            Mark::Failed => ("✗", BAD),
            Mark::Current if detail.gate.is_some() => ("●", WARN),
            Mark::Current => ("●", ACCENT),
            Mark::Pending => ("○", MUTED),
        };
        let ink = c.ink(
            if *mark == Mark::Pending { MUTED } else { color },
            0.93,
            *mark == Mark::Current,
        );
        let text = format!("{sign} {name}");
        let w = c.text_width(&text, ink);
        if at + w > x + width && at > x {
            at = x;
            y += height + 4.0 * u;
        }
        c.line(at, y, w + u, &text, ink);
        at += w + 22.0 * u;
    }
    y + height
}

fn run_buttons(detail: &Detail) -> Vec<(&'static str, bool, Hit)> {
    let id = detail.card.id.clone();
    let mut buttons = Vec::new();
    match detail.card.status {
        Status::Waiting => {
            buttons.push((
                "Approve",
                true,
                Hit::Pick(Pick::PipelineApprove(id.clone())),
            ));
            let send = if detail.can_redo {
                "Send back"
            } else {
                "Reject"
            };
            buttons.push((send, false, Hit::Pick(Pick::PipelineReject(id))));
        }
        Status::Running => {
            buttons.push(("Watch it work", true, Hit::Pick(Pick::PipelineWatch(id))));
        }
        Status::Failed => {
            buttons.push(("Try again", true, Hit::Pick(Pick::PipelineRetry(id))));
        }
        Status::Done if detail.url.is_some() => {
            let review = Hit::Pick(Pick::PipelineReview(id));
            buttons.push(("Resolve review comments", true, review));
            let id = detail.card.id.clone();
            let watched = detail.card.pull.is_some_and(|phase| phase != Phase::Ended);
            let name = if watched {
                "Stop watching"
            } else {
                "Watch it for me"
            };
            buttons.push((name, false, Hit::Pick(Pick::PullWatch(id, !watched))));
        }
        Status::Done | Status::Rejected => {}
    }
    if let Some(url) = &detail.url {
        buttons.push(("Open pull request", false, Hit::Open(url.clone())));
    }
    buttons
}

fn tab_row(c: &mut Page<'_>, detail: &Detail, open: &str, x: f32, y: f32, width: f32) -> f32 {
    let u = c.unit;
    let row = c.button_height();
    let mut at = x;
    let mut y = y;
    for tab in &detail.tabs {
        let active = tab.name == open;
        let ink = c.ink(if active { TEXT } else { MUTED }, 1.0, active);
        let w = c.text_width(&tab.name, ink) + 24.0 * u;
        if at + w > x + width && at > x {
            at = x;
            y += row;
        }
        let area = Area {
            x: at,
            y,
            w,
            h: row,
        };
        if c.hit(area, Hit::Tab(tab.name.clone())) {
            c.rect(area, RAISED, 7.0);
        }
        let top = y + (row - c.line_height(ink)) / 2.0;
        c.line(at + 12.0 * u, top, w, &tab.name, ink);
        if active {
            let line = Area {
                x: at + 12.0 * u,
                y: y + row - 2.0 * u,
                w: w - 24.0 * u,
                h: 2.0 * u,
            };
            c.rect(line, ACCENT, 1.0);
        }
        at += w;
    }
    let run = detail.tabs.iter().find(|tab| tab.name == open);
    if let Some(run) = run.and_then(|tab| tab.run.clone()) {
        let ink = c.ink(ACCENT, 0.93, false);
        let text = "See every step";
        let w = c.text_width(text, ink) + 16.0 * u;
        let area = Area {
            x: x + width - w,
            y,
            w,
            h: row,
        };
        if at < area.x {
            if c.hit(area, Hit::Pick(Pick::Run(run))) {
                c.rect(area, RAISED, 7.0);
            }
            let top = y + (row - c.line_height(ink)) / 2.0;
            c.line(area.x + 8.0 * u, top, w, text, ink);
        }
    }
    y + row
}

fn prose(
    c: &mut Page<'_>,
    blocks: &[crate::markdown::Block],
    (x, y, width): (f32, f32, f32),
) -> f32 {
    let width = width.min(COLUMN * c.unit);
    let mut at = y;
    for (index, block) in blocks.iter().enumerate() {
        if index > 0 {
            at += block.gap * c.body;
        }
        let indent = block.indent * c.body * 1.2;
        let size = (c.body * block.scale).round();
        at += c.paragraph(x + indent, at, width - indent, size, block.spans.clone());
    }
    at
}

fn gallery(c: &mut Page<'_>, rows: &[pages::Row], (x, mut y, width): (f32, f32, f32)) -> f32 {
    let u = c.unit;
    let small = c.ink(MUTED, 0.93, false);
    let gap = 16.0 * u;
    for row in rows {
        let count = row.len().max(1) as f32;
        let column = (width - gap * (count - 1.0)) / count;
        let top = y + c.line_height(small) + 6.0 * u;
        let mut tallest: f32 = 0.0;
        for (index, (name, picture)) in row.iter().enumerate() {
            let x = x + index as f32 * (column + gap);
            c.line(x, y, column, name, small);
            let scale = (column / picture.width as f32).min(1.0);
            let (w, h) = (picture.width as f32 * scale, picture.height as f32 * scale);
            let clip = c.clip;
            if top + h > clip.y && top < clip.y + clip.h {
                c.images.push(Image {
                    picture: picture.clone(),
                    area: [x, top, w, h],
                    clip: [clip.x, clip.y, clip.w, clip.h],
                });
            }
            tallest = tallest.max(h);
        }
        y = top + tallest + 20.0 * u;
    }
    y
}

fn mono(
    lines: &[(String, LineKind)],
    area: Area,
    scroll: f32,
    m: Metrics,
    tones: Tones,
    frame: &mut FrameData,
) -> f32 {
    let (cols, rows) = view::grid_size(area, m.cell);
    let first = (scroll / m.cell.height).round() as usize;
    let blank = view::cell(' ', MUTED, frame.background, false);
    let start = frame.cells.len();
    let mut total = 0;
    for (text, kind) in lines {
        let color = match kind {
            LineKind::Plain => TEXT,
            LineKind::Added => GOOD,
            LineKind::Removed => BAD,
            LineKind::Header => ACCENT,
        };
        let color = tones.of(color);
        let length = text.chars().count();
        let folds = length.div_ceil(cols).max(1);
        if total + folds > first && total < first + rows {
            let mut chars = text.chars();
            for fold in 0..folds {
                let part: Vec<char> = chars.by_ref().take(cols).collect();
                if (first..first + rows).contains(&(total + fold)) {
                    let from = frame.cells.len();
                    let cells = part
                        .iter()
                        .map(|ch| view::cell(*ch, color, frame.background, false));
                    frame.cells.extend(cells);
                    frame.cells.resize(from + cols, blank);
                }
            }
        }
        total += folds;
    }
    frame.cells.resize(start + cols * rows, blank);
    frame.grids.push(GridPlacement {
        x: area.x.round(),
        y: area.y.round(),
        cols,
        rows,
    });
    total as f32 * m.cell.height
}

// The part of a run page above the content of its tab.
fn run_header(
    c: &mut Page<'_>,
    factory: &mut Factory,
    (x, mut y, width): (f32, f32, f32),
    preedit: Option<&str>,
    now: u64,
) -> (f32, Option<Area>) {
    let u = c.unit;
    let small = c.ink(MUTED, 0.93, false);
    let top = y;
    y = back_link(c, (x, y), "Home", Screen::Home);
    y = notice(c, factory, x, y, width);
    let mut form = factory.form.take();
    let Some(detail) = factory.detail() else {
        if factory.notice.is_none() {
            c.line(x, y, width, "Reading the run…", small);
        }
        factory.form = form;
        return (y + c.line_height(small), None);
    };
    let title = vec![Span {
        text: pages::title(&detail.card.instruction),
        color: TEXT,
        bold: true,
        mono: false,
    }];
    let size = (c.body * 1.2).round();
    y += c.paragraph(x, y, width.min(COLUMN * u), size, title) + 6.0 * u;
    let (word, color) = look_of(&detail.card);
    let status = c.ink(color, 0.93, true);
    let w = c.line(x, y, width, word, status);
    let mut about = format!("{} · {}", detail.card.pipeline, detail.card.id);
    let when = ago(now, detail.card.at);
    if !when.is_empty() {
        about.push_str(&format!(" · {when}"));
    }
    c.line(x + w + 14.0 * u, y, width - w, &about, small);
    y += c.line_height(small) + 10.0 * u;
    y = stage_row(c, detail, x, y, width) + 14.0 * u;
    let mut caret = None;
    if let Some(form) = &mut form {
        (y, caret) = form::draw(c, form, preedit, (x, y, width));
        y += 14.0 * u;
    } else {
        y = decision(c, detail, (x, y, width), color);
    }
    if !detail.tabs.is_empty() {
        y = tab_row(c, detail, &factory.tab, x, y, width);
        let line = Area {
            x,
            y,
            w: width,
            h: u.max(1.0).round(),
        };
        c.rect(line, BORDER, 0.0);
        y += 14.0 * u;
    }
    if factory.detail().is_some_and(|detail| detail.documented)
        && let Screen::Run(id) = &factory.screen
    {
        let text = "See its documents";
        let ink = c.ink(ACCENT, 0.93, false);
        let w = c.text_width(text, ink) + 16.0 * u;
        let area = Area {
            x: x + width - w,
            y: top - 4.0 * u,
            w,
            h: c.line_height(ink) + 8.0 * u,
        };
        if c.hit(area, Hit::Show(Screen::Route(id.clone()))) {
            c.rect(area, RAISED, 7.0);
        }
        c.line(area.x + 8.0 * u, top, w, text, ink);
    }
    factory.form = form;
    (y, caret)
}

fn decision(
    c: &mut Page<'_>,
    detail: &Detail,
    (x, y, width): (f32, f32, f32),
    color: [u8; 3],
) -> f32 {
    let u = c.unit;
    let buttons = run_buttons(detail);
    let reason = match detail.card.status {
        Status::Done if detail.url.is_none() => None,
        _ => Some(detail.card.detail.as_str()),
    };
    if buttons.is_empty() && reason.is_none() {
        return y;
    }
    let ink = c.ink(TEXT, 1.0, true);
    let row = if buttons.is_empty() {
        0.0
    } else {
        c.button_height()
    };
    let inner = 14.0 * u;
    let gap = if buttons.is_empty() { 0.0 } else { 10.0 * u };
    let lines = reason.map_or(0.0, |_| c.line_height(ink) + gap);
    let banner = Area {
        x,
        y,
        w: width,
        h: 2.0 * inner + lines + row,
    };
    c.card(banner, SURFACE, color);
    if let Some(reason) = reason {
        c.line(x + inner, y + inner, width - 2.0 * inner, reason, ink);
    }
    let mut at = x + inner;
    for (text, primary, hit) in buttons {
        at += c.button(at, y + inner + lines, text, primary, hit) + 10.0 * u;
    }
    y + banner.h + 14.0 * u
}

pub(crate) fn back_link(c: &mut Page<'_>, (x, y): (f32, f32), name: &str, screen: Screen) -> f32 {
    let u = c.unit;
    let small = c.ink(MUTED, 0.93, false);
    let text = format!("‹ {name}");
    let area = Area {
        x: x - 8.0 * u,
        y: y - 4.0 * u,
        w: c.text_width(&text, small) + 16.0 * u,
        h: c.line_height(small) + 8.0 * u,
    };
    if c.hit(area, Hit::Show(screen)) {
        c.rect(area, RAISED, 7.0);
    }
    c.line(x, y, area.w, &text, small);
    y + c.line_height(small) + 12.0 * u
}

struct Drawn {
    bottom: f32,
    caret: Option<Area>,
    lines: Option<(Area, f32)>,
}

fn tab_body(factory: &Factory) -> Option<&Body> {
    match &factory.page {
        Some(pages::Page::Run(detail)) => {
            let tab = detail.tabs.iter().find(|tab| tab.name == factory.tab)?;
            Some(&tab.body)
        }
        Some(pages::Page::Doc(_, body, _)) => Some(body),
        _ => None,
    }
}

fn page(
    c: &mut Page<'_>,
    factory: &mut Factory,
    area: Area,
    (preedit, team, now): (Option<&str>, Option<&str>, u64),
) -> Drawn {
    let u = c.unit;
    let pad = (32.0 * u).min(area.w * 0.05);
    let x = area.x + pad;
    let full = area.w - 2.0 * pad;
    let width = full.min(COLUMN * u);
    let start = area.y + 22.0 * u;
    let top = start - factory.scroll;
    let mut drawn = Drawn {
        bottom: top,
        caret: None,
        lines: None,
    };
    let Some(team) = team else {
        drawn.bottom = no_team(c, x, top, width);
        return drawn;
    };
    let mut form = factory.form.take();
    if let (Screen::Form, Some(form)) = (&factory.screen, &mut form) {
        let y = heading(c, (x, top, width), form.title, "", None) - c.body * 1.45;
        (drawn.bottom, drawn.caret) = form::draw(c, form, preedit, (x, y, width));
    }
    factory.form = form;
    let at = (x, top, width);
    match &factory.screen {
        Screen::Home => drawn.bottom = home(c, factory, at, team, now),
        Screen::Work => drawn.bottom = sections::work(c, factory, at),
        Screen::Pipelines => drawn.bottom = sections::pipelines(c, factory, at, now),
        Screen::Agents => drawn.bottom = sections::agents(c, factory, at, now),
        Screen::Docs => drawn.bottom = sections::docs(c, factory, at, now),
        Screen::Route(_) => drawn.bottom = route::route(c, factory, at, now),
        Screen::File(..) | Screen::Task(_) => {
            drawn.bottom = route::shared(c, factory, at, now);
        }
        Screen::Run(_) | Screen::Doc(_) => {
            let sticky = factory.header <= area.h * STICKY;
            let y = if sticky { start } else { top };
            let first = c.spots.len();
            let (y, caret) = if matches!(factory.screen, Screen::Run(_)) {
                run_header(c, factory, (x, y, full), preedit, now)
            } else {
                (sections::doc_header(c, factory, (x, y, full)), None)
            };
            drawn.caret = caret;
            factory.header = y - if sticky { start } else { top };
            let shift = if sticky { factory.scroll } else { 0.0 };
            let visible = Area {
                x,
                y: y.max(area.y),
                w: full,
                h: (area.y + area.h - y.max(area.y)).max(0.0),
            };
            c.clip = visible;
            let content = (x, y - shift, full);
            drawn.bottom = match tab_body(factory) {
                Some(Body::Prose(blocks)) => prose(c, blocks, content),
                Some(Body::Pictures(pictures)) => gallery(c, pictures, content),
                Some(Body::Lines(_)) => {
                    drawn.lines = Some((visible, visible.y - content.1));
                    content.1
                }
                None => y,
            };
            c.clip = area;
            if sticky && factory.reveal {
                factory.reveal = factory.focus.as_ref().is_none_or(|(i, _)| *i < first);
            }
        }
        Screen::Form | Screen::Terminal => {}
    }
    drawn
}

// Scrolls so that `area` can be seen; true when it had to.
fn reveal(factory: &mut Factory, area: Area, view: Area, margin: f32) -> bool {
    let before = factory.scroll;
    if area.y < view.y + margin {
        factory.scroll -= view.y + margin - area.y;
    } else if area.y + area.h > view.y + view.h - margin {
        factory.scroll += area.y + area.h - (view.y + view.h - margin);
    }
    factory.scroll = factory.scroll.clamp(0.0, factory.overflow);
    (factory.scroll - before).abs() > 0.5
}

fn draw_once(factory: &mut Factory, scene: &mut Scene<'_>) -> (bool, Option<Area>) {
    let size = scene.renderer.size();
    let area = content(factory.sidebar, size, scene.scale);
    let mut spots = std::mem::take(&mut factory.spots);
    spots.clear();
    let frame = &mut *scene.frame;
    let mut c = Canvas {
        renderer: &mut *scene.renderer,
        quads: &mut frame.quads,
        labels: &mut frame.labels,
        images: &mut frame.images,
        spots: &mut spots,
        pointer: scene.pointer.unwrap_or((-1.0, -1.0)),
        focus: factory.focus.as_ref().map(|(index, _)| *index),
        clip: area,
        unit: scene.scale,
        body: scene.body,
        tones: scene.tones,
    };
    let shown = (scene.preedit, scene.team.as_deref(), scene.now);
    let header = factory.header;
    let mut drawn = page(&mut c, factory, area, shown);
    let pages = c.spots.len();
    let bar = |w, h| Area {
        x: 0.0,
        y: 0.0,
        w,
        h,
    };
    if area.x > 0.0 {
        let team = scene.team.as_deref();
        sidebar(&mut c, factory, bar(area.x, size.1 as f32), team);
    } else if area.y > 0.0 {
        topbar(&mut c, factory, bar(size.0 as f32, area.y));
    }
    if let (Some((area, scroll)), Some(Body::Lines(lines))) = (drawn.lines, tab_body(factory)) {
        drawn.bottom += mono(lines, area, scroll, scene.metrics, scene.tones, frame);
    }
    let bottom = drawn.bottom + 24.0 * scene.scale + factory.scroll;
    factory.overflow = (bottom - area.y - area.h).max(0.0);
    let scroll = factory.scroll.clamp(0.0, factory.overflow);
    let mut again = scroll != factory.scroll || (header - factory.header).abs() > 0.5;
    factory.scroll = scroll;
    if let Some((index, hit)) = &factory.focus {
        let same = spots.get(*index).is_some_and(|spot| &spot.hit == hit);
        if !same {
            let found = spots.iter().position(|spot| &spot.hit == hit);
            factory.focus = found.map(|index| (index, hit.clone()));
            again = true;
        }
    }
    let focused = factory.focus.as_ref().filter(|(i, _)| *i < pages);
    let focused = focused.and_then(|(i, _)| spots.get(*i)).map(|s| s.bounds);
    let margin = 24.0 * scene.scale;
    if std::mem::take(&mut factory.reveal)
        && let Some(bounds) = focused
    {
        again |= reveal(factory, bounds, area, margin);
    }
    let follow = factory.form.as_mut().map(|f| &mut f.follow_caret);
    if follow.is_some_and(std::mem::take)
        && let Some(caret) = drawn.caret
    {
        again |= reveal(factory, caret, area, margin);
    }
    factory.spots = spots;
    (again, drawn.caret)
}

pub(crate) fn draw(factory: &mut Factory, mut scene: Scene<'_>) -> Option<Area> {
    let marks = scene.frame.marks();
    for _ in 0..3 {
        let (again, caret) = draw_once(factory, &mut scene);
        if !again {
            return caret;
        }
        scene.frame.rewind(marks);
    }
    draw_once(factory, &mut scene).1
}

impl App {
    fn spot_at_pointer(&self) -> Option<usize> {
        let (x, y) = self.pointer_xy();
        let spots = &self.factory.spots;
        spots.iter().position(|spot| spot.visible.contains(x, y))
    }

    pub(crate) fn over_spot(&self) -> bool {
        self.spot_at_pointer().is_some()
    }

    pub(crate) fn press_spot(&mut self) -> bool {
        let Some(index) = self.spot_at_pointer() else {
            return false;
        };
        self.factory.focus = None;
        let hit = self.factory.spots[index].hit.clone();
        self.activate(hit);
        true
    }

    fn activate(&mut self, hit: Hit) {
        self.panel = None;
        if !matches!(hit, Hit::Field(_) | Hit::Choice(..)) {
            self.factory.notice = None;
        }
        match hit {
            Hit::Show(screen) => {
                if let Some(view) = &mut self.agent {
                    view.open = false;
                }
                self.show_screen(screen);
            }
            Hit::Do(action) => self.perform(action),
            Hit::Pick(pick) => self.page_pick(pick),
            Hit::Tab(name) => {
                self.factory.tab = name;
                self.factory.scroll = 0.0;
            }
            Hit::Open(url) => match &mut self.script {
                Some(script) => script.opened.push(url),
                None => crate::links::open(&url),
            },
            Hit::NewWork(pipeline, workdir) => self.new_work(pipeline, workdir),
            Hit::NewTask => self.new_task(),
            Hit::AddPipeline => self.add_pipeline(),
            Hit::Find => self.find_document(),
            Hit::Field(index) => {
                let at = self.pointer_xy();
                self.press_field(index, at);
            }
            Hit::Choice(index, value) => self.choose(index, &value),
            Hit::Submit => self.submit_form(),
            Hit::Discard(id) => self.approve_pipeline(&id, Some(String::new())),
            Hit::Cancel => self.cancel_form(),
        }
        self.pacer.mark_dirty();
    }

    // Copies what the open tab or document says.
    pub(crate) fn copy_page(&mut self) {
        let text = tab_body(&self.factory).map(Body::text).unwrap_or_default();
        if !text.is_empty() {
            self.clipboard.set(text);
        }
    }

    pub(crate) fn scroll_page(&mut self, amount: f32) {
        let factory = &mut self.factory;
        factory.scroll = (factory.scroll + amount).clamp(0.0, factory.overflow);
        self.pacer.mark_dirty();
    }

    fn step_tab(&mut self, step: isize) {
        let factory = &mut self.factory;
        let Some(detail) = factory.detail() else {
            return;
        };
        let count = detail.tabs.len() as isize;
        let Some(at) = detail.tabs.iter().position(|t| t.name == factory.tab) else {
            return;
        };
        let next = (at as isize + step).rem_euclid(count) as usize;
        factory.tab = detail.tabs[next].name.clone();
        factory.scroll = 0.0;
    }

    fn step_focus(&mut self, back: bool) {
        let factory = &mut self.factory;
        let count = factory.spots.len();
        if count == 0 {
            return;
        }
        // Leaving a field continues with the control after it.
        let field = factory.form.as_ref().and_then(|form| {
            let at = Hit::Field(form.at);
            factory.spots.iter().position(|spot| spot.hit == at)
        });
        let next = match factory.focus.as_ref().map(|(at, _)| *at).or(field) {
            Some(at) if back => (at + count - 1) % count,
            Some(at) => (at + 1) % count,
            None => 0,
        };
        let hit = factory.spots[next].hit.clone();
        if let (Hit::Field(index), Some(form)) = (&hit, &mut factory.form) {
            form.at = *index;
            form.follow_caret = true;
            factory.focus = None;
            return;
        }
        factory.focus = Some((next, hit));
        factory.reveal = true;
    }

    pub(crate) fn page_key(&mut self, key: &Key<'_>) {
        if self.form_active() && self.form_key(key) {
            return;
        }
        if let Some(action) = self.settings.keymap.action(key, self.mods, self.logo) {
            self.perform(action);
            return;
        }
        let line = self.settings.font.size * self.scale * 3.0;
        let inside = *section(&self.factory) != self.factory.screen;
        let plain = !self.mods.ctrl && !self.mods.alt && !self.logo;
        match key {
            Key::Named(NamedKey::Escape) if self.factory.focus.is_some() => {
                self.factory.focus = None;
            }
            Key::Named(NamedKey::Escape) if inside => {
                self.show_screen(section(&self.factory).clone());
            }
            Key::Named(NamedKey::Enter | NamedKey::Space) => {
                if let Some((_, hit)) = self.factory.focus.clone() {
                    self.activate(hit);
                }
            }
            Key::Named(NamedKey::Tab) => self.step_focus(self.mods.shift),
            Key::Named(NamedKey::Left) => self.step_tab(-1),
            Key::Named(NamedKey::Right) => self.step_tab(1),
            Key::Named(NamedKey::Up) => self.scroll_page(-line),
            Key::Named(NamedKey::Down) => self.scroll_page(line),
            Key::Named(NamedKey::PageUp) => self.scroll_page(-10.0 * line),
            Key::Named(NamedKey::PageDown) => self.scroll_page(10.0 * line),
            Key::Named(NamedKey::Home) => self.scroll_page(f32::MIN),
            Key::Named(NamedKey::End) => self.scroll_page(f32::MAX),
            Key::Char { base, .. } if plain && self.factory.form.is_none() => {
                let number = base.parse::<usize>().ok();
                if let Some((_, screen)) = number.and_then(|n| NAV.get(n.wrapping_sub(1))) {
                    self.show_screen(screen.clone());
                }
            }
            _ => {}
        }
        self.pacer.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_and_texts_are_short() {
        assert_eq!(ago(100, None), "");
        assert_eq!(ago(59_000, Some(0)), "just now");
        assert_eq!(ago(3_600_000 * 5, Some(0)), "5 h ago");
        assert_eq!(ago(86_400_000 * 3, Some(0)), "3 d ago");
        assert_eq!(shorten("a\n b", 10), "a b");
        assert_eq!(shorten("abcdef", 4), "abc…");
    }

    #[test]
    fn a_narrow_window_has_a_bar_at_the_top() {
        let at = |shown, scale| {
            let area = content(shown, (1200, 700), scale);
            (area.x, area.y, area.w, area.h)
        };
        assert_eq!(at(true, 1.0), (SIDEBAR, 0.0, 1200.0 - SIDEBAR, 700.0));
        assert_eq!(at(true, 2.0), (0.0, 88.0, 1200.0, 612.0));
        assert_eq!(at(false, 1.0), (0.0, 0.0, 1200.0, 700.0));
    }

    #[test]
    fn long_lines_fold_and_only_the_visible_part_is_drawn() {
        let m = Metrics::new(
            render::CellSize {
                width: 10.0,
                height: 20.0,
            },
            1.0,
        );
        let area = Area {
            x: 0.0,
            y: 0.0,
            w: 40.0,
            h: 40.0,
        };
        let lines: Vec<(String, LineKind)> = ["one", "abcdefgh", "two"]
            .iter()
            .map(|t| (t.to_string(), LineKind::Plain))
            .collect();
        let mut frame = FrameData::default();
        assert_eq!(
            mono(&lines, area, 40.0, m, Tones::new([0; 3], TEXT), &mut frame),
            80.0
        );
        let text: String = frame.cells.iter().map(|c| c.ch).collect();
        assert_eq!(text, "efghtwo ");
    }
}
