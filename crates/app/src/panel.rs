use std::path::PathBuf;

use render::GridCell;
use terminal_infra::{Key, NamedKey};

use crate::App;
use crate::view::{ACTIVE_BG, ACTIVE_FG, TAB_BG, TAB_FG, cell};

const WIDTH: usize = 72;
const MAX_ROWS: usize = 10;
const ERROR_FG: [u8; 3] = [0xe0, 0x6c, 0x75];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pick {
    Team(String),
    CreateTeam(String),
    Open(PathBuf),
    Explain(String),
}

pub(crate) struct Entry {
    pub label: String,
    pub search: String,
    pub pick: Pick,
}

pub(crate) struct Panel {
    pub title: &'static str,
    pub empty: &'static str,
    pub entries: Vec<Entry>,
    pub creates_teams: bool,
    pub filter: String,
    pub selected: usize,
    pub error: Option<String>,
}

impl Panel {
    pub(crate) fn new(title: &'static str, empty: &'static str) -> Self {
        Self {
            title,
            empty,
            entries: Vec::new(),
            creates_teams: false,
            filter: String::new(),
            selected: 0,
            error: None,
        }
    }

    fn visible(&self) -> Vec<(String, Pick)> {
        let filter = self.filter.trim().to_lowercase();
        let mut visible: Vec<(String, Pick)> = self
            .entries
            .iter()
            .filter(|e| e.search.to_lowercase().contains(&filter))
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

    pub(crate) fn draw(&self, cells: &mut [GridCell], cols: usize, rows: usize) {
        let visible = self.visible();
        let mut lines = vec![(
            format!(" {} › {}▏", self.title, self.filter),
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
        if let Some(error) = &self.error {
            lines.push((format!(" {error}"), ERROR_FG, TAB_BG, false));
        }
        let width = WIDTH.min(cols.saturating_sub(2)).max(1).min(cols);
        let left = (cols - width) / 2;
        let top = rows.saturating_sub(lines.len()) / 3;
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
        let count = panel.visible().len();
        match key {
            Key::Named(NamedKey::Escape) => self.panel = None,
            Key::Named(NamedKey::Enter) => {
                if let Some((_, pick)) = panel.visible().into_iter().nth(panel.selected) {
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
        if let Some(panel) = &mut self.panel {
            panel.error = Some(error);
        }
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
        panel.filter = "TEK".into();
        let visible = panel.visible();
        assert_eq!(visible[0].1, Pick::Team("tekus".into()));
        assert_eq!(visible[1].1, Pick::CreateTeam("tek".into()));
        panel.filter = "tekus".into();
        assert_eq!(panel.visible().len(), 1);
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
