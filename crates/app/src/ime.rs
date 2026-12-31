use render::GridCell;
use unicode_width::UnicodeWidthChar;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::Ime;

use crate::App;
use crate::view::cell;

pub(crate) struct Preedit {
    text: String,
    cursor: Option<usize>,
}

impl Preedit {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn new(text: impl Into<String>, cursor: Option<usize>) -> Self {
        let text = text.into();
        Self { text, cursor }
    }

    pub(crate) fn width(&self) -> usize {
        self.text.chars().filter_map(|c| c.width()).sum()
    }

    pub(crate) fn draw(&self, row: &mut [GridCell], col: usize, fg: [u8; 3], bg: [u8; 3]) {
        let mut at = col;
        let mut cursor_cell = None;
        for (offset, ch) in self.text.char_indices() {
            let width = ch.width().unwrap_or(0);
            if width == 0 {
                continue;
            }
            if at + width > row.len() {
                break;
            }
            if self.cursor == Some(offset) {
                cursor_cell = Some(at);
            }
            row[at] = GridCell {
                underline: true,
                ..cell(ch, fg, bg, false)
            };
            if width == 2 {
                row[at + 1] = GridCell {
                    spacer: true,
                    ..cell(' ', fg, bg, false)
                };
            }
            at += width;
        }
        if self.cursor == Some(self.text.len()) {
            cursor_cell = Some(at);
        }
        if let Some(c) = cursor_cell.and_then(|i| row.get_mut(i)) {
            c.fg = bg;
            c.bg = fg;
        }
    }
}

impl App {
    pub(crate) fn on_ime(&mut self, ime: Ime) {
        match ime {
            Ime::Preedit(text, cursor) => {
                self.preedit =
                    (!text.is_empty()).then(|| Preedit::new(text, cursor.map(|(start, _)| start)));
            }
            Ime::Commit(text) => {
                self.preedit = None;
                self.type_text(&text);
            }
            Ime::Disabled => self.preedit = None,
            Ime::Enabled => return,
        }
        self.pacer.mark_dirty();
    }

    fn type_text(&mut self, text: &str) {
        if self.panel.is_some() {
            self.panel_type(text);
            return;
        }
        if self.on_page() {
            self.form_type(text);
            return;
        }
        if self.search.is_some() {
            self.search_type(text);
            return;
        }
        let Some(pane) = self.workspace.focused_pane_mut() else {
            return;
        };
        if pane.emulator.display_offset() > 0 || pane.emulator.has_selection() {
            pane.emulator.scroll_to_bottom();
            pane.emulator.clear_selection();
        }
        pane.write(text.as_bytes());
    }

    pub(crate) fn set_ime_area(&mut self, area: Option<[u32; 4]>) {
        let (Some(window), Some(area)) = (&self.window, area) else {
            return;
        };
        if self.ime_area == Some(area) {
            return;
        }
        self.ime_area = Some(area);
        let [x, y, w, h] = area;
        window.set_ime_cursor_area(PhysicalPosition::new(x, y), PhysicalSize::new(w, h));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FG: [u8; 3] = [1, 1, 1];
    const BG: [u8; 3] = [2, 2, 2];

    fn row(cols: usize) -> Vec<GridCell> {
        vec![cell('x', [9; 3], [0; 3], false); cols]
    }

    fn text(row: &[GridCell]) -> String {
        row.iter().map(|c| c.ch).collect()
    }

    #[test]
    fn composition_is_underlined_with_the_cursor_after_it() {
        let mut cells = row(6);
        let preedit = Preedit {
            text: "ab".into(),
            cursor: Some(2),
        };
        preedit.draw(&mut cells, 1, FG, BG);
        assert_eq!(text(&cells), "xabxxx");
        assert!(cells[1].underline && cells[2].underline);
        assert_eq!((cells[3].fg, cells[3].bg), (BG, FG));
        assert_eq!(cells[4].ch, 'x');
    }

    #[test]
    fn wide_characters_take_two_cells_and_clip_at_the_edge() {
        let mut cells = row(5);
        let preedit = Preedit {
            text: "日本語".into(),
            cursor: Some(0),
        };
        preedit.draw(&mut cells, 0, FG, BG);
        assert_eq!(text(&cells), "日 本 x");
        assert!(cells[1].spacer && cells[3].spacer);
        assert_eq!(cells[0].bg, FG);
    }
}
