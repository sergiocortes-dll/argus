use std::time::{Duration, Instant};

use render::GridCell;
use terminal_infra::{Emulator, Key, NamedKey, Screen, SearchStatus};
use unicode_width::UnicodeWidthChar;

use crate::App;
use crate::ime::Preedit;
use crate::layout::PaneId;
use crate::view::{ACTIVE_BG, ACTIVE_FG, TAB_FG, cell};

const WIDTH: usize = 40;
const NO_MATCH_FG: [u8; 3] = [0xe0, 0x6c, 0x75];

const REFRESH: Duration = Duration::from_millis(100);

pub(crate) struct SearchBar {
    pub pane: PaneId,
    query: String,
    status: SearchStatus,
    refresh_at: Option<Instant>,
}

impl SearchBar {
    pub(crate) fn refresh(&mut self, emulator: &mut Emulator, now: Instant) {
        if !emulator.search_stale() || self.refresh_at.is_some_and(|at| now < at) {
            return;
        }
        self.status = emulator.refresh_search();
        let cost = now.elapsed();
        self.refresh_at = Some(now + cost + REFRESH.max(cost * 10));
    }

    pub(crate) fn draw(
        &self,
        cells: &mut [GridCell],
        screen: &Screen,
        preedit: Option<&Preedit>,
    ) -> (usize, usize) {
        let width = screen.cols.min(WIDTH);
        let (row, start) = place(screen, width);
        let at = row * screen.cols + start;
        let bar = &mut cells[at..at + width];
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

        let composing = preedit.map_or(0, Preedit::width);
        let room = status_start.saturating_sub(3 + composing);
        let mut cursor = 1;
        for ch in tail(&self.query, room).chars() {
            let wide = ch.width().unwrap_or(0);
            if wide == 0 {
                continue;
            }
            bar[cursor] = cell(ch, ACTIVE_FG, ACTIVE_BG, false);
            if wide == 2 {
                bar[cursor + 1].spacer = true;
            }
            cursor += wide;
        }
        if let Some(preedit) = preedit {
            let end = status_start.max(cursor);
            preedit.draw(&mut bar[..end], cursor, ACTIVE_FG, ACTIVE_BG);
        } else if cursor < width {
            bar[cursor] = cell(' ', ACTIVE_BG, ACTIVE_FG, false);
            if self.query.is_empty() {
                for (c, ch) in bar[cursor + 1..].iter_mut().zip("search".chars()) {
                    *c = cell(ch, TAB_FG, ACTIVE_BG, false);
                }
            }
        }
        (row, start + cursor)
    }
}

fn tail(query: &str, room: usize) -> &str {
    let mut used = 0;
    let mut from = query.len();
    for (at, ch) in query.char_indices().rev() {
        used += ch.width().unwrap_or(0);
        if used > room {
            break;
        }
        from = at;
    }
    &query[from..]
}

fn place(screen: &Screen, width: usize) -> (usize, usize) {
    let rows = screen.rows.max(1);
    let from_the_edges = (0..rows).map(|i| if i % 2 == 0 { i / 2 } else { rows - 1 - i / 2 });
    let covers = |row: usize, start: usize| {
        let hidden = screen
            .matches
            .iter()
            .filter(|m| m.row == row && m.first < start + width && m.last >= start);
        let matches: usize = hidden.map(|m| if m.focused { 4 } else { 2 }).sum();
        let cursor = screen
            .cursor
            .is_some_and(|(r, c)| r == row && (start..start + width).contains(&c));
        matches + usize::from(cursor)
    };
    [screen.cols - width, 0]
        .into_iter()
        .flat_map(|start| from_the_edges.clone().map(move |row| (row, start)))
        .min_by_key(|&(row, start)| covers(row, start))
        .unwrap_or((0, 0))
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
            refresh_at: None,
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

    pub(crate) fn sync_search(&mut self) {
        let pane = self.search.as_ref().map(|b| b.pane);
        if pane.is_some() && pane != self.workspace.focused() {
            self.close_search();
        }
    }

    pub(crate) fn search_due(&self) -> Option<Instant> {
        let bar = self.search.as_ref()?;
        let stale = self.workspace.pane(bar.pane)?.emulator.search_stale();
        bar.refresh_at.filter(|_| stale)
    }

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
            // AltGr arrives as Ctrl+Alt.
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
    use terminal_infra::MatchSpan;

    use super::*;

    fn text(row: &[GridCell]) -> String {
        row.iter().map(|c| c.ch).collect()
    }

    fn bar(query: &str, current: usize, total: usize) -> SearchBar {
        SearchBar {
            pane: 1,
            query: query.to_owned(),
            status: SearchStatus { current, total },
            refresh_at: None,
        }
    }

    fn screen(cols: usize, rows: usize) -> Screen {
        Screen {
            cols,
            rows,
            ..Screen::default()
        }
    }

    fn drawn(bar: &SearchBar, cols: usize, preedit: Option<&Preedit>) -> Vec<GridCell> {
        let mut cells = vec![cell('x', TAB_FG, [0; 3], false); cols];
        bar.draw(&mut cells, &screen(cols, 1), preedit);
        cells
    }

    #[test]
    fn bar_sits_at_the_right_with_the_count() {
        let cells = drawn(&bar("foo", 3, 17), 50, None);
        assert_eq!(&text(&cells)[..10], "xxxxxxxxxx");
        let shown = text(&cells[10..]);
        assert!(shown.starts_with(" foo "), "{shown:?}");
        assert!(shown.ends_with(" 3/17 "), "{shown:?}");
        assert_eq!(cells[14].bg, ACTIVE_FG);
    }

    #[test]
    fn long_queries_show_their_end_and_no_match_is_red() {
        let cells = drawn(&bar("abcdefghijklmnopqrstuvwxyz", 0, 0), 20, None);
        let shown = text(&cells);
        assert!(shown.contains("xyz "), "{shown:?}");
        assert!(shown.ends_with(" 0/0 "), "{shown:?}");
        assert_eq!(cells[16].fg, NO_MATCH_FG);
    }

    #[test]
    fn empty_query_shows_a_hint() {
        assert_eq!(text(&drawn(&bar("", 0, 0), 12, None)), "  search    ");
    }

    #[test]
    fn composition_follows_the_query() {
        let preedit = Preedit::new("にほ", None);
        let cells = drawn(&bar("日", 1, 1), 40, Some(&preedit));
        assert_eq!(cells[1].ch, '日');
        assert!(cells[2].spacer && !cells[1].underline);
        assert_eq!((cells[3].ch, cells[5].ch), ('に', 'ほ'));
        assert!(cells[3].underline && cells[4].spacer);
        assert!(text(&cells).ends_with(" 1/1 "));
    }

    #[test]
    fn the_bar_avoids_matches_and_the_cursor() {
        let mut screen = screen(100, 4);
        assert_eq!(place(&screen, WIDTH), (0, 60));
        let span = |row, focused| MatchSpan {
            row,
            first: 58,
            last: 62,
            focused,
        };
        screen.matches = vec![span(0, false)];
        assert_eq!(place(&screen, WIDTH), (3, 60));
        screen.cursor = Some((3, 70));
        assert_eq!(place(&screen, WIDTH), (1, 60));
        screen.matches = (0..4).map(|row| span(row, false)).collect();
        assert_eq!(place(&screen, WIDTH), (0, 0));
        screen.cols = 63;
        screen.matches[0].focused = true;
        assert_eq!(place(&screen, 63), (3, 0));
    }
}
