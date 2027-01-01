use std::path::PathBuf;

use render::GridCell;
use teams_application::RemoteRepo;
use teams_domain::GitProvider;
use terminal_infra::{Key, NamedKey};

use crate::App;
use crate::factory::Screen;
use crate::shortcuts::Action;
use crate::view::{ACTIVE_BG, ACTIVE_FG, TAB_BG, TAB_FG, cell};

const WIDTH: usize = 72;
const MAX_ROWS: usize = 10;
const ERROR_FG: [u8; 3] = [0xe0, 0x6c, 0x75];
const NOTE_FG: [u8; 3] = [0x98, 0xc3, 0x79];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    Workspace(GitProvider),
    User(GitProvider, String),
    Token(GitProvider, String, Option<String>),
    ActionInput(String, Vec<(String, String)>),
    PipelineInput(String, Vec<(String, String)>),
    PipelineFeedback(String),
    TaskId,
    TaskTitle(String),
    TaskKind(String, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pick {
    Team(String),
    CreateTeam(String),
    Open(PathBuf),
    Explain(String),
    Connect,
    GitHubLogin,
    Provider(GitProvider),
    Submit(Ask, String),
    Remotes,
    Clone(RemoteRepo),
    Run(String),
    Action(String),
    Pipeline(String),
    PipelineStart(String),
    PipelineWatch(String),
    PipelineApprove(String),
    PipelineReject(String),
    PipelineReview(String),
    PullWatch(String, bool),
    PipelineRetry(String),
    Work,
    Page(Screen),
    NewTask,
    WorktreeFor(String),
    CreateWorktree(String, String),
}

pub(crate) struct Prompt {
    pub ask: Ask,
    pub hint: String,
    pub secret: bool,
}

pub(crate) struct Entry {
    pub label: String,
    pub search: String,
    pub pick: Pick,
}

pub(crate) struct Panel {
    pub title: &'static str,
    pub empty: String,
    pub entries: Vec<Entry>,
    pub creates_teams: bool,
    pub filter: String,
    pub selected: usize,
    pub error: Option<String>,
    pub note: Option<String>,
    pub prompt: Option<Prompt>,
    pub job: Option<u64>,
}

fn placement(cols: usize, rows: usize, lines: usize) -> (usize, usize, usize) {
    let width = WIDTH.min(cols.saturating_sub(2)).max(1).min(cols);
    ((cols - width) / 2, rows.saturating_sub(lines) / 3, width)
}

impl Panel {
    pub(crate) fn new(title: &'static str, empty: impl Into<String>) -> Self {
        Self {
            title,
            empty: empty.into(),
            entries: Vec::new(),
            creates_teams: false,
            filter: String::new(),
            selected: 0,
            error: None,
            note: None,
            prompt: None,
            job: None,
        }
    }

    pub(crate) fn prompt(title: &'static str, ask: Ask, hint: String, secret: bool) -> Self {
        let mut panel = Self::new(title, "");
        panel.prompt = Some(Prompt { ask, hint, secret });
        panel
    }

    fn visible(&self) -> Vec<(String, Pick)> {
        if let Some(prompt) = &self.prompt {
            return vec![(
                format!(" {}", prompt.hint),
                Pick::Submit(prompt.ask.clone(), self.filter.clone()),
            )];
        }
        let filter = self.filter.trim().to_lowercase();
        let words = knowledge::fold(&filter);
        let mut visible: Vec<(String, Pick)> = self
            .entries
            .iter()
            .filter(|e| {
                let search = knowledge::fold(&e.search);
                words.split_whitespace().all(|word| search.contains(word))
            })
            .map(|e| (e.label.clone(), e.pick.clone()))
            .collect();
        let exact = self
            .entries
            .iter()
            .any(|e| e.pick == Pick::Team(filter.clone()));
        if self.creates_teams && !filter.is_empty() && !exact {
            visible.push((format!(" + create team {filter}"), Pick::CreateTeam(filter)));
        }
        visible
    }

    // What is at a cell: nothing, the panel, or one of its entries.
    pub(crate) fn at(
        &self,
        cols: usize,
        rows: usize,
        col: usize,
        row: usize,
    ) -> Option<Option<usize>> {
        let count = self.visible().len();
        let first = self.selected.saturating_sub(MAX_ROWS - 1);
        let shown = (count - first.min(count)).min(MAX_ROWS);
        let extra = usize::from(self.note.is_some()) + usize::from(self.error.is_some());
        let lines = 1 + shown.max(1) + extra;
        let (left, top, width) = placement(cols, rows, lines);
        if !(left..left + width).contains(&col) || !(top..top + lines).contains(&row) {
            return None;
        }
        let index = (row - top).checked_sub(1).filter(|i| *i < shown);
        Some(index.filter(|_| self.prompt.is_none()).map(|i| first + i))
    }

    pub(crate) fn draw(&self, cells: &mut [GridCell], cols: usize, rows: usize) {
        let visible = self.visible();
        let typed = match &self.prompt {
            Some(prompt) if prompt.secret => "•".repeat(self.filter.chars().count()),
            _ => self.filter.clone(),
        };
        let mut lines = vec![(
            format!(" {} › {typed}▏", self.title),
            ACTIVE_FG,
            TAB_BG,
            true,
        )];
        if visible.is_empty() {
            lines.push((format!(" {}", self.empty), TAB_FG, TAB_BG, false));
        }
        let first = self.selected.saturating_sub(MAX_ROWS - 1);
        for (index, (label, _)) in visible.iter().enumerate().skip(first).take(MAX_ROWS) {
            let (fg, bg) = if index == self.selected {
                (ACTIVE_FG, ACTIVE_BG)
            } else {
                (TAB_FG, TAB_BG)
            };
            lines.push((label.clone(), fg, bg, false));
        }
        if let Some(note) = &self.note {
            lines.push((format!(" {note}"), NOTE_FG, TAB_BG, false));
        }
        if let Some(error) = &self.error {
            lines.push((format!(" {error}"), ERROR_FG, TAB_BG, false));
        }
        let (left, top, width) = placement(cols, rows, lines.len());
        for (offset, (text, fg, bg, bold)) in lines.iter().enumerate() {
            let row = top + offset;
            if row >= rows {
                break;
            }
            let line = &mut cells[row * cols + left..row * cols + left + width];
            line.fill(cell(' ', *fg, *bg, *bold));
            for (slot, ch) in line.iter_mut().zip(text.chars()) {
                *slot = cell(ch, *fg, *bg, *bold);
            }
        }
    }
}

impl App {
    pub(crate) fn panel_key(&mut self, key: &Key<'_>) {
        let Some(panel) = &mut self.panel else {
            return;
        };
        let plain = !self.mods.ctrl && !self.mods.alt && !self.logo;
        let paste = self.settings.keymap.action(key, self.mods, self.logo) == Some(Action::Paste)
            || matches!(key, Key::Char { base: "v" | "V", .. }
                if self.mods.ctrl && !self.mods.shift && !self.mods.alt && !self.logo);
        let count = panel.visible().len();
        match key {
            _ if paste => {
                if let Some(text) = self.clipboard.get() {
                    self.panel_type(text.lines().next().unwrap_or_default());
                }
            }
            Key::Named(NamedKey::Escape) => self.panel = None,
            Key::Named(NamedKey::Enter) => {
                let busy = panel.job.is_some();
                if let Some((_, pick)) = panel.visible().into_iter().nth(panel.selected)
                    && (!busy || matches!(pick, Pick::PipelineWatch(_) | Pick::Run(_)))
                {
                    self.pick(pick);
                }
            }
            Key::Named(NamedKey::Up) => panel.selected = panel.selected.saturating_sub(1),
            Key::Named(NamedKey::Down) => {
                panel.selected = (panel.selected + 1).min(count.saturating_sub(1));
            }
            Key::Named(NamedKey::Backspace) => {
                panel.filter.pop();
                panel.selected = 0;
            }
            Key::Named(NamedKey::Space) if plain => self.panel_type(" "),
            Key::Char {
                text: Some(text), ..
            } if plain => self.panel_type(text),
            _ => {}
        }
        self.pacer.mark_dirty();
    }

    pub(crate) fn panel_type(&mut self, text: &str) {
        if let Some(panel) = &mut self.panel {
            panel
                .filter
                .extend(text.chars().filter(|c| !c.is_control()));
            panel.selected = 0;
            self.pacer.mark_dirty();
        }
    }

    pub(crate) fn panel_error(&mut self, error: String) {
        let on_page = self.on_page();
        if let Some(panel) = &mut self.panel {
            panel.error = Some(error);
        } else if let Some(form) = self.factory.form.as_mut().filter(|_| on_page) {
            form.busy = None;
            form.error = Some(error);
        } else if on_page {
            self.factory.notice = Some(error);
        }
        self.pacer.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: &str, pick: Pick) -> Entry {
        Entry {
            label: label.into(),
            search: label.into(),
            pick,
        }
    }

    #[test]
    fn filtering_is_case_insensitive_and_offers_a_new_team() {
        let mut panel = Panel::new("Teams", "none");
        panel.creates_teams = true;
        panel.entries = vec![
            entry("tekus", Pick::Team("tekus".into())),
            entry("personal", Pick::Team("personal".into())),
        ];
        assert_eq!(panel.at(100, 30, 50, 9), Some(None));
        assert_eq!(panel.at(100, 30, 50, 10), Some(Some(0)));
        assert_eq!(panel.at(100, 30, 50, 11), Some(Some(1)));
        assert_eq!(panel.at(100, 30, 50, 12), None);
        assert_eq!(panel.at(100, 30, 5, 10), None);
        panel.filter = "TEK".into();
        let visible = panel.visible();
        assert_eq!(visible[0].1, Pick::Team("tekus".into()));
        assert_eq!(visible[1].1, Pick::CreateTeam("tek".into()));
        panel.filter = "tekus".into();
        assert_eq!(panel.visible().len(), 1);
    }

    #[test]
    fn a_secret_prompt_masks_what_is_typed_and_submits_it() {
        let ask = Ask::Token(GitProvider::GitHub, "acme".into(), None);
        let mut panel = Panel::prompt("Token", ask.clone(), "paste it".into(), true);
        panel.filter = "ghp_secret".into();
        assert_eq!(
            panel.visible(),
            [(" paste it".into(), Pick::Submit(ask, "ghp_secret".into()))]
        );
        let mut cells = vec![cell(' ', TAB_FG, [0; 3], false); 80 * 6];
        panel.draw(&mut cells, 80, 6);
        let text: String = cells.iter().map(|c| c.ch).collect();
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("Token › ••••••••••"), "{text}");
    }

    #[test]
    fn the_panel_draws_centered_rows_and_clips_to_the_grid() {
        let mut panel = Panel::new("Work", "nothing here");
        let mut cells = vec![cell(' ', TAB_FG, [0; 3], false); 20 * 5];
        panel.draw(&mut cells, 20, 5);
        let row: String = cells[20..40].iter().map(|c| c.ch).collect();
        assert!(row.contains("Work ›"), "{row}");
        panel.entries = (0..30)
            .map(|i| entry(&i.to_string(), Pick::Explain(String::new())))
            .collect();
        panel.draw(&mut cells, 20, 5);
    }
}
