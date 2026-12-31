use render::{Label, Span};
use teams_domain::TaskStatus;
use terminal_infra::{Key, NamedKey};

use crate::App;
use crate::canvas::{ACCENT, BAD, BORDER, MUTED, RAISED, SURFACE, TEXT};
use crate::factory::{Hit, Screen};
use crate::layout::Area;
use crate::panel::Pick;
use crate::screens::Page;
use crate::shortcuts::Action;

const REJECT: &str = "Reject";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FormKind {
    Work(String),
    Task,
    Feedback(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Field {
    pub name: String,
    pub title: String,
    pub help: String,
    pub text: String,
    pub caret: usize,
    pub rows: usize,
    pub typed: bool,
    pub choices: Vec<(String, String)>,
    pub label: Option<Label>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Form {
    pub kind: FormKind,
    pub title: &'static str,
    pub submit: &'static str,
    pub fields: Vec<Field>,
    pub at: usize,
    pub error: Option<String>,
    pub busy: Option<String>,
    pub follow_caret: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
}

impl Field {
    fn new(name: &str, title: &str, help: &str, rows: usize) -> Self {
        Self {
            name: name.into(),
            title: title.into(),
            help: help.into(),
            rows,
            typed: true,
            ..Self::default()
        }
    }

    pub(crate) fn set(&mut self, text: &str) {
        self.text = text.to_owned();
        self.caret = self.text.len();
    }

    fn insert(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let kept: String = text
            .chars()
            .map(|c| if c == '\t' { ' ' } else { c })
            .map(|c| if c == '\n' && self.rows == 1 { ' ' } else { c })
            .filter(|c| *c == '\n' || !c.is_control())
            .collect();
        self.text.insert_str(self.caret, &kept);
        self.caret += kept.len();
    }

    fn target(&self, step: Move) -> usize {
        let (before, after) = self.text.split_at(self.caret);
        let word = |c: char| c.is_alphanumeric() || c == '_';
        match step {
            Move::Left => before.char_indices().next_back().map_or(0, |(i, _)| i),
            Move::Right => self.caret + after.chars().next().map_or(0, char::len_utf8),
            Move::WordLeft => {
                let trimmed = before.trim_end_matches(|c| !word(c));
                trimmed.trim_end_matches(word).len()
            }
            Move::WordRight => {
                let rest = after.trim_start_matches(|c| !word(c));
                self.text.len() - rest.trim_start_matches(word).len()
            }
            Move::LineStart => before.rfind('\n').map_or(0, |i| i + 1),
            Move::LineEnd => self.caret + after.find('\n').unwrap_or(after.len()),
        }
    }

    fn erase(&mut self, step: Move) {
        let to = self.target(step);
        let (from, to) = (self.caret.min(to), self.caret.max(to));
        self.text.replace_range(from..to, "");
        self.caret = from;
    }
}

fn label(c: &Page<'_>, field: &Field, preedit: Option<&str>, area: Area) -> Label {
    let clip = c.clip;
    let mut text = field.text.clone();
    if let Some(preedit) = preedit {
        text.insert_str(field.caret, preedit);
    }
    // The last, empty line needs a glyph to have a position.
    text.push(' ');
    Label {
        x: area.x.round(),
        y: area.y.round(),
        width: area.w,
        size: c.body,
        wrap: true,
        spans: vec![Span {
            text,
            color: c.tones.of(TEXT),
            bold: false,
            mono: false,
        }],
        clip: [clip.x, clip.y, clip.w, clip.h],
        height: 0.0,
    }
}

fn choices(c: &mut Page<'_>, index: usize, field: &Field, x: f32, y: f32, width: f32) -> f32 {
    let u = c.unit;
    let ink = c.ink(TEXT, 0.93, false);
    let height = c.line_height(ink) + 10.0 * u;
    let (mut at, mut y) = (x, y);
    for (name, value) in &field.choices {
        let w = (c.text_width(name, ink) + 24.0 * u).min(width);
        if at + w > x + width && at > x {
            at = x;
            y += height + 6.0 * u;
        }
        let area = Area {
            x: at,
            y,
            w,
            h: height,
        };
        let hot = c.hit(area, Hit::Choice(index, value.clone()));
        let chosen = field.text == *value;
        let fill = if chosen || hot { RAISED } else { SURFACE };
        c.card(area, fill, if chosen { ACCENT } else { BORDER });
        c.line(at + 12.0 * u, y + 5.0 * u, w - 24.0 * u, name, ink);
        at += w + 8.0 * u;
    }
    y + height
}

// Draws the form and returns the y below it and the caret.
pub(crate) fn draw(
    c: &mut Page<'_>,
    form: &mut Form,
    preedit: Option<&str>,
    (x, mut y, width): (f32, f32, f32),
) -> (f32, Option<Area>) {
    let u = c.unit;
    let mut caret = None;
    let name = c.ink(TEXT, 1.0, true);
    let small = c.ink(MUTED, 0.93, false);
    let at = form.at;
    for (index, field) in form.fields.iter_mut().enumerate() {
        c.line(x, y, width, &field.title, name);
        y += c.line_height(name);
        if !field.help.is_empty() {
            c.line(x, y, width, &field.help, small);
            y += c.line_height(small);
        }
        y += 6.0 * u;
        if field.typed {
            let pad = 10.0 * u;
            let inner = Area {
                x: x + pad,
                y: y + pad * 0.7,
                w: width - 2.0 * pad,
                h: 0.0,
            };
            let active = index == at;
            let composing = preedit.filter(|_| active);
            let shown = label(c, field, composing, inner);
            let line = c.line_height(c.ink(TEXT, 1.0, false));
            let (_, height) = c.renderer.measure(&shown);
            let area = Area {
                x,
                y,
                w: width,
                h: height.max(line * field.rows as f32) + 1.4 * pad,
            };
            let hot = c.hit(area, Hit::Field(index));
            let border = if active {
                ACCENT
            } else if hot {
                MUTED
            } else {
                BORDER
            };
            c.card(area, SURFACE, border);
            if active {
                let offset = field.caret + composing.map_or(0, str::len);
                let (cx, cy) = c.renderer.caret(&shown, offset);
                let bar = Area {
                    x: shown.x + cx,
                    y: shown.y + cy + 1.0,
                    w: (1.5 * u).max(1.0).round(),
                    h: line - 2.0,
                };
                c.rect(bar, TEXT, 0.0);
                caret = Some(bar);
            }
            field.label = Some(shown.clone());
            c.push(shown, height);
            y += area.h + 8.0 * u;
        }
        if !field.choices.is_empty() {
            y = choices(c, index, field, x, y, width) + 8.0 * u;
        }
        y += 10.0 * u;
    }
    if let Some(error) = &form.error {
        let ink = c.ink(BAD, 1.0, false);
        let spans = vec![Span {
            text: error.clone(),
            color: BAD,
            bold: false,
            mono: false,
        }];
        y += c.paragraph(x, y, width, ink.size, spans) + 10.0 * u;
    }
    if let Some(busy) = &form.busy {
        c.line(x, y, width, busy, small);
        y += c.line_height(small) + 10.0 * u;
    } else {
        let mut right = x + c.button(x, y, form.submit, true, Hit::Submit) + 10.0 * u;
        if let FormKind::Feedback(id) = &form.kind
            && form.submit != REJECT
        {
            let discard = Hit::Discard(id.clone());
            right += c.button(right, y, "End the run", false, discard) + 10.0 * u;
        }
        right += c.button(right, y, "Cancel", false, Hit::Cancel) + 14.0 * u;
        let key = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl"
        };
        let top = y + (c.button_height() - c.line_height(small)) / 2.0;
        let hint = format!("{key}+Enter sends, Esc cancels");
        c.line(right, top, x + width - right, &hint, small);
        y += c.button_height();
    }
    (y, caret)
}

impl App {
    pub(crate) fn form_active(&self) -> bool {
        self.on_page() && self.factory.form.is_some()
    }

    fn open_form(&mut self, form: Form) {
        if self.factory.screen != Screen::Form {
            self.factory.back = self.factory.screen.clone();
            if !self.on_page() {
                self.factory.back = Screen::Home;
            }
        }
        self.show_screen(Screen::Form);
        self.factory.scroll = 0.0;
        self.factory.form = Some(form);
    }

    pub(crate) fn new_work(&mut self, pipeline: Option<String>, workdir: Option<String>) {
        let Some(Ok((root, team))) = self.teams.as_ref().map(|t| t.active_team()) else {
            return self.panel_error("No team is active".into());
        };
        let (found, _) = pipelines::discover(&root);
        let chosen = match &pipeline {
            Some(name) => found.iter().find(|p| &p.name == name),
            None => found.first(),
        };
        let Some(chosen) = chosen else {
            return self.show_screen(Screen::Pipelines);
        };
        let mut fields = Vec::new();
        if found.len() > 1 {
            let mut field = Field::new("pipeline", "Pipeline", &chosen.description, 1);
            field.typed = false;
            field.choices = found
                .iter()
                .map(|p| (p.name.clone(), p.name.clone()))
                .collect();
            field.set(&chosen.name);
            fields.push(field);
        }
        let mut instruction = Field::new(
            "instruction",
            "What should be done?",
            "One instruction, as detailed as you need. You approve before anything is delivered.",
            6,
        );
        if let Some(old) = &self.factory.form
            && let Some(old) = old.fields.iter().find(|f| f.name == "instruction")
        {
            instruction.set(&old.text);
        }
        fields.push(instruction);
        for input in &chosen.inputs {
            let mut help = input.description.clone();
            if !input.required && input.default.is_none() {
                help.push_str(" (optional)");
            }
            let mut field = Field::new(&input.name, &input.name, &help, 1);
            field.set(input.default.as_deref().unwrap_or_default());
            if chosen.is_folder(input) {
                field.title = "Where?".into();
                let open = team.tasks().iter().filter(|t| t.status == TaskStatus::Open);
                field.choices = open
                    .flat_map(|task| team.worktrees().iter().filter(|w| w.task == task.id))
                    .map(|w| {
                        let same = team.worktrees().iter().filter(|o| o.task == w.task);
                        let value = if same.count() == 1 {
                            w.task.to_string()
                        } else {
                            let dir = teams_application::worktree_dir(&root, &w.path);
                            dir.to_string_lossy().into_owned()
                        };
                        (format!("{} · {}", w.task, w.repo), value)
                    })
                    .collect();
                if let Some(workdir) = &workdir {
                    field.set(workdir);
                }
            }
            fields.push(field);
        }
        let at = fields.iter().position(|f| f.typed).unwrap_or(0);
        self.open_form(Form {
            kind: FormKind::Work(chosen.name.clone()),
            title: "New work",
            submit: "Start",
            fields,
            at,
            error: None,
            busy: None,
            follow_caret: false,
        });
    }

    pub(crate) fn new_task(&mut self) {
        let Some(Ok((_, team))) = self.teams.as_ref().map(|t| t.active_team()) else {
            return self.panel_error("No team is active".into());
        };
        let mut kind = Field::new("kind", "Type", "", 1);
        kind.typed = false;
        kind.choices = ["feature", "fix", "chore"]
            .map(|k| (k.to_owned(), k.to_owned()))
            .to_vec();
        kind.set("feature");
        let mut fields = vec![
            Field::new("id", "Task id", "Such as TSK-12", 1),
            Field::new("title", "Title", "", 1),
            kind,
        ];
        if !team.repositories().is_empty() {
            let help = "Argus creates a worktree for the task there";
            let mut repo = Field::new("repo", "Repository", help, 1);
            repo.typed = false;
            repo.choices = team
                .repositories()
                .iter()
                .map(|r| (r.name.to_string(), r.name.to_string()))
                .collect();
            repo.set(&repo.choices[0].1.clone());
            fields.push(repo);
        }
        self.open_form(Form {
            kind: FormKind::Task,
            title: "New task",
            submit: "Create",
            fields,
            at: 0,
            error: None,
            busy: None,
            follow_caret: false,
        });
    }

    pub(crate) fn send_back(&mut self, id: String) {
        let redo = self.factory.detail().is_some_and(|d| d.can_redo);
        let (title, help) = if redo {
            let help = "What must change? The agent gets this text and does the work again.";
            ("Send back", help)
        } else {
            let help = "Why? No agent can redo this stage, so the run ends here.";
            (REJECT, help)
        };
        self.factory.scroll = 0.0;
        self.factory.focus = None;
        self.factory.form = Some(Form {
            kind: FormKind::Feedback(id),
            title,
            submit: title,
            fields: vec![Field::new("feedback", title, help, 4)],
            at: 0,
            error: None,
            busy: None,
            follow_caret: true,
        });
    }

    pub(crate) fn cancel_form(&mut self) {
        self.factory.form = None;
        if self.factory.screen == Screen::Form {
            let back = self.factory.back.clone();
            self.show_screen(back);
        }
        self.pacer.mark_dirty();
    }

    pub(crate) fn choose(&mut self, index: usize, value: &str) {
        let Some(form) = &mut self.factory.form else {
            return;
        };
        let Some(field) = form.fields.get_mut(index) else {
            return;
        };
        if field.name == "pipeline" {
            return self.new_work(Some(value.to_owned()), None);
        }
        field.set(value);
    }

    pub(crate) fn press_field(&mut self, index: usize, (x, y): (f32, f32)) {
        let (Some(form), Some(renderer)) = (&mut self.factory.form, &mut self.renderer) else {
            return;
        };
        form.at = index;
        if let Some(field) = form.fields.get_mut(index)
            && let Some(label) = &field.label
        {
            let at = renderer.offset_at(label, x - label.x, y - label.y);
            field.caret = at.min(field.text.len());
            while !field.text.is_char_boundary(field.caret) {
                field.caret -= 1;
            }
        }
    }

    pub(crate) fn submit_form(&mut self) {
        let Some(form) = &mut self.factory.form else {
            return;
        };
        if form.busy.is_some() {
            return;
        }
        form.error = None;
        let value = |name: &str| {
            let field = form.fields.iter().find(|f| f.name == name);
            field.map(|f| f.text.trim().to_owned()).unwrap_or_default()
        };
        match form.kind.clone() {
            FormKind::Work(pipeline) => {
                let instruction = value("instruction");
                if instruction.is_empty() {
                    form.error = Some("Write what should be done".into());
                    return;
                }
                let given = form
                    .fields
                    .iter()
                    .filter(|f| f.name != "instruction" && f.name != "pipeline")
                    .map(|f| (f.name.clone(), f.text.trim().to_owned()))
                    .filter(|(_, text)| !text.is_empty())
                    .collect();
                self.start_pipeline(&pipeline, &instruction, given);
            }
            FormKind::Feedback(id) => {
                let feedback = value("feedback");
                if feedback.is_empty() {
                    form.error = Some("Write the reason first".into());
                    return;
                }
                self.approve_pipeline(&id, Some(feedback));
            }
            FormKind::Task => {
                let (id, repo) = (value("id"), value("repo"));
                let (title, kind) = (value("title"), value("kind"));
                if title.is_empty() {
                    form.error = Some("Write a short title".into());
                    return;
                }
                if let Err(error) = self.open_new_task(&id, &title, &kind) {
                    return self.panel_error(error);
                }
                if repo.is_empty() {
                    return self.show_screen(Screen::Work);
                }
                if let Some(form) = &mut self.factory.form {
                    form.busy = Some(format!("Creating the worktree of {id} in {repo}…"));
                }
                self.start_worktree(id, repo);
            }
        }
    }

    // The worktree of a task created with the form is ready, or it failed.
    pub(crate) fn task_ready(&mut self, result: Result<crate::work_ui::NewWorktree, String>) {
        let form = self.factory.form.as_ref();
        let id = form
            .filter(|form| form.kind == FormKind::Task && form.busy.is_some())
            .and_then(|form| form.fields.iter().find(|f| f.name == "id"))
            .map(|field| field.text.trim().to_owned());
        let Some(id) = id else {
            return self.refresh_factory();
        };
        let notice = match result {
            Ok(created) => {
                self.factory.form = None;
                let has_pipeline = self
                    .team_cwd()
                    .is_some_and(|root| !pipelines::discover(&root).0.is_empty());
                if has_pipeline {
                    self.new_work(None, Some(id));
                } else {
                    self.show_screen(Screen::Work);
                }
                (!created.warnings.is_empty()).then(|| created.warnings.join("; "))
            }
            Err(error) => {
                self.show_screen(Screen::Work);
                Some(error)
            }
        };
        self.factory.notice = notice;
        self.pacer.mark_dirty();
    }

    pub(crate) fn form_type(&mut self, text: &str) {
        let Some(form) = &mut self.factory.form else {
            return;
        };
        if form.busy.is_some() {
            return;
        }
        if let Some(field) = form.fields.get_mut(form.at).filter(|f| f.typed) {
            field.insert(text);
            form.follow_caret = true;
            form.error = None;
        }
        self.factory.focus = None;
        self.pacer.mark_dirty();
    }

    fn move_line(&mut self, down: bool) {
        let (Some(form), Some(renderer)) = (&mut self.factory.form, &mut self.renderer) else {
            return;
        };
        let Some(field) = form.fields.get_mut(form.at) else {
            return;
        };
        let Some(label) = &field.label else {
            return;
        };
        let line = label.size * 1.45;
        let (x, y) = renderer.caret(label, field.caret);
        let target = if down { y + line * 1.5 } else { y - line * 0.5 };
        if target >= 0.0 {
            let at = renderer.offset_at(label, x, target);
            field.caret = at.min(field.text.len());
        }
    }

    // Keys of the open form; false leaves the key to the page.
    pub(crate) fn form_key(&mut self, key: &Key<'_>) -> bool {
        let action = self.settings.keymap.action(key, self.mods, self.logo);
        let paste = action == Some(Action::Paste)
            || matches!(key, Key::Char { base: "v" | "V", .. }
                if self.mods.ctrl && !self.mods.shift && !self.mods.alt && !self.logo);
        if paste {
            if let Some(text) = self.clipboard.get() {
                self.form_type(&text);
            }
            return true;
        }
        if action.is_some() {
            return false;
        }
        let mods = self.mods;
        let send = if cfg!(target_os = "macos") {
            self.logo
        } else {
            mods.ctrl
        };
        let word = mods.ctrl || mods.alt;
        let plain = !mods.ctrl && !mods.alt && !self.logo;
        let focused = self.factory.focus.is_some();
        let Some(form) = &mut self.factory.form else {
            return false;
        };
        let count = form.fields.len();
        let at = form.at;
        let Some(field) = form.fields.get_mut(at) else {
            return false;
        };
        form.follow_caret = true;
        match key {
            Key::Named(NamedKey::Escape) => self.cancel_form(),
            Key::Named(NamedKey::Enter) if send => self.submit_form(),
            Key::Named(NamedKey::Tab) => {
                form.follow_caret = false;
                return false;
            }
            _ if focused => {
                form.follow_caret = false;
                match key {
                    Key::Char {
                        text: Some(text), ..
                    } if plain => self.form_type(text),
                    _ => return false,
                }
            }
            Key::Named(NamedKey::Enter) if field.rows > 1 => self.form_type("\n"),
            Key::Named(NamedKey::Enter) => {
                let next = (at + 1..count).find(|i| form.fields[*i].typed);
                match next {
                    Some(next) => form.at = next,
                    None => self.submit_form(),
                }
            }
            Key::Named(NamedKey::Backspace) => {
                field.erase(if word { Move::WordLeft } else { Move::Left });
            }
            Key::Named(NamedKey::Delete) => {
                field.erase(if word { Move::WordRight } else { Move::Right });
            }
            Key::Named(NamedKey::Left) => {
                field.caret = field.target(if word { Move::WordLeft } else { Move::Left });
            }
            Key::Named(NamedKey::Right) => {
                field.caret = field.target(if word { Move::WordRight } else { Move::Right });
            }
            Key::Named(NamedKey::Home) => field.caret = field.target(Move::LineStart),
            Key::Named(NamedKey::End) => field.caret = field.target(Move::LineEnd),
            Key::Named(NamedKey::Up) => self.move_line(false),
            Key::Named(NamedKey::Down) => self.move_line(true),
            Key::Named(NamedKey::Space) if plain => self.form_type(" "),
            Key::Char {
                text: Some(text), ..
            } if plain => self.form_type(text),
            _ => {
                form.follow_caret = false;
                return false;
            }
        }
        self.pacer.mark_dirty();
        true
    }

    pub(crate) fn add_pipeline(&mut self) {
        let Some(root) = self.team_cwd() else {
            return self.panel_error("No team is active".into());
        };
        if let Err(error) = crate::pipeline::init(&root, "generic") {
            self.panel_error(format!("{error:#}"));
        }
        self.refresh_factory();
    }

    pub(crate) fn page_pick(&mut self, pick: Pick) {
        match pick {
            Pick::PipelineReject(id) => self.send_back(id),
            pick => self.pick(pick),
        }
        self.refresh_factory();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_edits_by_character_word_and_line() {
        let mut field = Field::new("a", "A", "", 4);
        field.insert("first line\r\nseñal dos");
        assert_eq!(field.text, "first line\nseñal dos");
        field.erase(Move::WordLeft);
        field.erase(Move::Left);
        assert_eq!(field.text, "first line\nseñal");
        field.caret = field.target(Move::LineStart);
        assert_eq!(field.caret, 11);
        field.caret = field.target(Move::Right);
        field.caret = field.target(Move::Right);
        field.erase(Move::Right);
        assert_eq!(field.text, "first line\nseal");
        assert_eq!(field.target(Move::LineEnd), field.text.len());
        field.caret = 0;
        assert_eq!(field.target(Move::WordRight), 5);
        assert_eq!(field.target(Move::Left), 0);
        field.erase(Move::WordRight);
        assert_eq!(field.text, " line\nseal");
    }

    #[test]
    fn a_single_line_field_has_no_line_breaks() {
        let mut field = Field::new("a", "A", "", 1);
        field.insert("one\ntwo\u{1b}");
        assert_eq!(field.text, "one two");
    }
}
