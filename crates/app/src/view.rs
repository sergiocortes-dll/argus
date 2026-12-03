//! Window geometry: tab bar, pane areas and the chrome drawn around them.

use render::{CellSize, GridCell, Quad};

use crate::layout::{Area, Axis};

pub(crate) const TAB_FG: [u8; 3] = [0x8a, 0x93, 0xa3];
const TAB_BG: [u8; 3] = [0x1a, 0x1f, 0x27];
pub(crate) const ACTIVE_FG: [u8; 3] = [0xea, 0xea, 0xea];
pub(crate) const ACTIVE_BG: [u8; 3] = [0x2a, 0x3f, 0x5c];
const DIVIDER: [u8; 3] = [0x2a, 0x2f, 0x38];
const MAX_LABEL: usize = 24;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Metrics {
    pub cell: CellSize,
    /// Window margin and space between panes.
    pub pad: f32,
    pub divider: f32,
}

impl Metrics {
    pub(crate) fn new(cell: CellSize, scale: f32) -> Self {
        Self {
            cell,
            pad: (8.0 * scale).round(),
            divider: scale.round().max(1.0),
        }
    }
}

/// The tab bar only shows with two or more tabs.
pub(crate) fn split_window(
    width: u32,
    height: u32,
    tabs: usize,
    m: Metrics,
) -> (Option<Area>, Area) {
    let (w, h) = (width as f32, height as f32);
    let inner_w = (w - 2.0 * m.pad).max(0.0);
    if tabs < 2 {
        let content = Area {
            x: m.pad,
            y: m.pad,
            w: inner_w,
            h: (h - 2.0 * m.pad).max(0.0),
        };
        return (None, content);
    }
    let bar = Area {
        x: m.pad,
        y: m.pad,
        w: inner_w,
        h: m.cell.height,
    };
    let top = bar.y + bar.h + m.pad;
    let content = Area {
        x: m.pad,
        y: top,
        w: inner_w,
        h: (h - top - m.pad).max(0.0),
    };
    (Some(bar), content)
}

pub(crate) fn grid_size(area: Area, cell: CellSize) -> (usize, usize) {
    let cols = (area.w / cell.width).floor() as usize;
    let rows = (area.h / cell.height).floor() as usize;
    (cols.max(1), rows.max(1))
}

/// A thin line centered in the gap between two panes.
pub(crate) fn divider(axis: Axis, gap: Area, thickness: f32) -> Quad {
    match axis {
        Axis::Horizontal => Quad {
            x: (gap.x + (gap.w - thickness) / 2.0).round(),
            y: gap.y,
            w: thickness,
            h: gap.h,
            color: DIVIDER,
        },
        Axis::Vertical => Quad {
            x: gap.x,
            y: (gap.y + (gap.h - thickness) / 2.0).round(),
            w: gap.w,
            h: thickness,
            color: DIVIDER,
        },
    }
}

/// One row of cells with a label per tab; returns each tab's column range for clicks.
pub(crate) fn tab_bar(
    labels: &[&str],
    active: usize,
    cols: usize,
    background: [u8; 3],
    out: &mut Vec<GridCell>,
) -> Vec<(usize, usize)> {
    let blank = cell(' ', TAB_FG, background, false);
    let start = out.len();
    let mut spans = Vec::new();
    for (index, label) in labels.iter().enumerate() {
        let (fg, bg) = if index == active {
            (ACTIVE_FG, ACTIVE_BG)
        } else {
            (TAB_FG, TAB_BG)
        };
        let text = format!(" {} {} ", index + 1, truncate(label));
        let from = out.len() - start;
        for ch in text.chars().take(cols.saturating_sub(from)) {
            out.push(cell(ch, fg, bg, index == active));
        }
        let to = out.len() - start;
        if to > from {
            spans.push((from, to));
        }
        if to < cols {
            out.push(blank);
        }
    }
    out.resize(start + cols, blank);
    spans
}

fn truncate(label: &str) -> String {
    let label = label.trim();
    if label.chars().count() <= MAX_LABEL {
        return label.to_owned();
    }
    let mut short: String = label.chars().take(MAX_LABEL - 1).collect();
    short.push('…');
    short
}

pub(crate) fn cell(ch: char, fg: [u8; 3], bg: [u8; 3], bold: bool) -> GridCell {
    GridCell {
        ch,
        fg,
        bg,
        bold,
        italic: false,
        underline: false,
        spacer: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: CellSize = CellSize {
        width: 10.0,
        height: 20.0,
    };

    #[test]
    fn tab_bar_appears_with_a_second_tab() {
        let m = Metrics::new(CELL, 1.0);
        let (bar, content) = split_window(400, 300, 1, m);
        assert!(bar.is_none());
        assert_eq!(
            content,
            Area {
                x: 8.0,
                y: 8.0,
                w: 384.0,
                h: 284.0
            }
        );
        let (bar, content) = split_window(400, 300, 2, m);
        assert_eq!(bar.unwrap().h, 20.0);
        assert_eq!(content.y, 36.0);
        assert_eq!(content.h, 256.0);
    }

    #[test]
    fn grid_fits_whole_cells() {
        let area = Area {
            x: 0.0,
            y: 0.0,
            w: 105.0,
            h: 59.0,
        };
        assert_eq!(grid_size(area, CELL), (10, 2));
        assert_eq!(grid_size(Area::default(), CELL), (1, 1));
    }

    #[test]
    fn tab_bar_labels_and_click_ranges() {
        let mut cells = Vec::new();
        let spans = tab_bar(&["pwsh", "vim"], 1, 20, [0, 0, 0], &mut cells);
        assert_eq!(cells.len(), 20);
        assert_eq!(spans, vec![(0, 8), (9, 16)]);
        let text: String = cells.iter().map(|c| c.ch).collect();
        assert_eq!(text, " 1 pwsh   2 vim     ");
        assert_eq!(cells[9].bg, ACTIVE_BG);
        assert_eq!(cells[0].bg, TAB_BG);
    }

    #[test]
    fn tab_bar_cuts_what_does_not_fit() {
        let mut cells = Vec::new();
        let spans = tab_bar(
            &["a-very-long-title-that-goes-on-forever"],
            0,
            10,
            [0; 3],
            &mut cells,
        );
        assert_eq!(cells.len(), 10);
        assert_eq!(spans, vec![(0, 10)]);
    }
}
