//! Scrollback search: a bar over the focused pane's top-right corner while it is open.

use render::GridCell;
use terminal_infra::{Key, NamedKey, SearchStatus};

use crate::App;
use crate::layout::PaneId;
use crate::view::{ACTIVE_BG, ACTIVE_FG, TAB_FG, cell};

const WIDTH: usize = 40;
const NO_MATCH_FG: [u8; 3] = [0xe0, 0x6c, 0x75];

pub(crate) struct SearchBar {
    pub pane: PaneId,
    query: String,
    status: SearchStatus,
}

impl SearchBar {
    /// Draws over the right end of `row`.
    pub(crate) fn draw(&self, row: &mut [GridCell]) {
        let width = row.len().min(WIDTH);
        let start = row.len() - width;
        let bar = &mut row[start..];
        bar.fill(cell(' ', ACTIVE_FG, ACTIVE_BG, false));

        let status = if self.query.is_empty() {
            String::new()
        } else {
            format!("{}/{}", self.status.current, self.status.total)
        };
        let status_fg = if !self.query.is_empty() && self.status.total == 0 {
            NO_MATCH_FG
        } else {
            TAB_FG
        };
        let status_len = status.chars().count();
        let status_start = width.saturating_sub(status_len + 1);
        for (i, ch) in status.chars().enumerate() {
            if let Some(c) = bar.get_mut(status_start + i) {
                *c = cell(ch, status_fg, ACTIVE_BG, false);
            }
        }

        // One leading blank, the query's tail if it is too long, the cursor.
        let room = status_start.saturating_sub(3);
        let chars: Vec<char> = self.query.chars().collect();
        let shown = &chars[chars.len().saturating_sub(room)..];
        for (i, ch) in shown.iter().enumerate() {
            bar[1 + i] = cell(*ch, ACTIVE_FG, ACTIVE_BG, false);
        }
        let cursor = 1 + shown.len();
        if cursor < width {
            bar[cursor] = cell(' ', ACTIVE_BG, ACTIVE_FG, false);
        }
        if self.query.is_empty() {
            for (i, ch) in "search".chars().enumerate() {
                if let Some(c) = bar
                    .get_mut(cursor + 1 + i)
                    .filter(|_| cursor + 1 + i < width)
                {
                    *c = cell(ch, TAB_FG, ACTIVE_BG, false);
                }
            }
        }
    }
}

impl App {
    pub(crate) fn open_search(&mut self) {
        let Some(pane) = self.workspace.focused() else {
            return;
        };
        if self.search.as_ref().is_some_and(|b| b.pane == pane) {
            return;
        }
        self.close_search();
        self.search = Some(SearchBar {
            pane,
            query: String::new(),
            status: SearchStatus::default(),
        });
        self.pacer.mark_dirty();
    }

    pub(crate) fn close_search(&mut self) {
        let Some(bar) = self.search.take() else {
            return;
        };
        if let Some(pane) = self.workspace.pane_mut(bar.pane) {
            pane.emulator.clear_search();
        }
        self.pacer.mark_dirty();
    }

    /// The search belongs to one pane; it closes when focus leaves it.
    pub(crate) fn sync_search(&mut self) {
        let pane = self.search.as_ref().map(|b| b.pane);
        if pane.is_some() && pane != self.workspace.focused() {
            self.close_search();
        }
    }

    /// Keys that edit or move the search; others fall through to the keymap and are then
    /// swallowed, so nothing reaches the shell while searching.
    pub(crate) fn search_key(&mut self, key: &Key<'_>) -> bool {
        let (mods, logo) = (self.mods, self.logo);
        let plain = !mods.ctrl && !mods.alt && !logo;
        match key {
            Key::Named(NamedKey::Escape) if plain => self.close_search(),
            Key::Named(NamedKey::Enter) if plain => self.search_step(!mods.shift),
            Key::Named(NamedKey::Backspace) if plain => self.search_edit(|q| {
                q.pop();
            }),
            Key::Named(NamedKey::Space) if plain => self.search_type(" "),
            Key::Char { base, .. }
                if mods.ctrl && !mods.alt && !logo && base.eq_ignore_ascii_case("v") =>
            {
                self.clipboard_action(crate::clipboard::ClipboardAction::Paste);
            }
            // AltGr arrives as Ctrl+Alt and still types text.
            Key::Char {
                text: Some(text), ..
            } if !logo && (!mods.ctrl || mods.alt) && !text.chars().any(char::is_control) => {
                self.search_type(text);
            }
            _ => return false,
        }
        true
    }

    pub(crate) fn search_type(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        self.search_edit(|q| q.push_str(&text));
    }

    fn search_edit(&mut self, edit: impl FnOnce(&mut String)) {
        let Some(bar) = &mut self.search else {
            return;
        };
        edit(&mut bar.query);
        if let Some(pane) = self.workspace.pane_mut(bar.pane) {
            bar.status = pane.emulator.search(&bar.query);
        }
        self.pacer.mark_dirty();
    }

    /// `older` moves up, towards the start of the scrollback.
    fn search_step(&mut self, older: bool) {
        let Some(bar) = &mut self.search else {
            return;
        };
        if let Some(pane) = self.workspace.pane_mut(bar.pane) {
            bar.status = pane.emulator.search_step(older);
        }
        self.pacer.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(row: &[GridCell]) -> String {
        row.iter().map(|c| c.ch).collect()
    }

    fn bar(query: &str, current: usize, total: usize) -> SearchBar {
        SearchBar {
            pane: 1,
            query: query.to_owned(),
            status: SearchStatus { current, total },
        }
    }

    fn row(cols: usize) -> Vec<GridCell> {
        vec![cell('x', TAB_FG, [0; 3], false); cols]
    }

    #[test]
    fn bar_sits_at_the_right_with_the_count() {
        let mut cells = row(50);
        bar("foo", 3, 17).draw(&mut cells);
        assert_eq!(&text(&cells)[..10], "xxxxxxxxxx");
        let drawn = text(&cells[10..]);
        assert!(drawn.starts_with(" foo "), "{drawn:?}");
        assert!(drawn.ends_with(" 3/17 "), "{drawn:?}");
        assert_eq!(cells[14].bg, ACTIVE_FG);
    }

    #[test]
    fn long_queries_show_their_end_and_no_match_is_red() {
        let mut cells = row(20);
        bar("abcdefghijklmnopqrstuvwxyz", 0, 0).draw(&mut cells);
        let drawn = text(&cells);
        assert!(drawn.contains("xyz "), "{drawn:?}");
        assert!(drawn.ends_with(" 0/0 "), "{drawn:?}");
        assert_eq!(cells[16].fg, NO_MATCH_FG);
    }

    #[test]
    fn empty_query_shows_a_hint() {
        let mut cells = row(12);
        bar("", 0, 0).draw(&mut cells);
        assert_eq!(text(&cells), "  search    ");
    }
}
