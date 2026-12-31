use render::{CellSize, GridCell, Quad};

use crate::layout::{Area, Axis};

pub(crate) const TAB_FG: [u8; 3] = [0x8a, 0x93, 0xa3];
pub(crate) const TAB_BG: [u8; 3] = [0x1a, 0x1f, 0x27];
pub(crate) const ACTIVE_FG: [u8; 3] = [0xea, 0xea, 0xea];
pub(crate) const ACTIVE_BG: [u8; 3] = [0x2a, 0x3f, 0x5c];
const DIVIDER: [u8; 3] = [0x2a, 0x2f, 0x38];
const MAX_LABEL: usize = 24;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Metrics {
    pub cell: CellSize,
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowLayout {
    pub bar: Option<Area>,
    pub status: Option<Area>,
    pub content: Area,
}

pub(crate) fn split_window(window: Area, tabs: usize, status: bool, m: Metrics) -> WindowLayout {
    let left = window.x;
    let inner_w = (window.w - 2.0 * m.pad).max(0.0);
    let row = |y| Area {
        x: left + m.pad,
        y,
        w: inner_w,
        h: m.cell.height,
    };
    let mut top = window.y + m.pad;
    let bar = (tabs >= 2).then(|| {
        let bar = row(top);
        top += m.cell.height + m.pad;
        bar
    });
    let mut bottom = window.y + window.h - m.pad;
    let status = status.then(|| {
        bottom -= m.cell.height;
        let status = row(bottom);
        bottom -= m.pad;
        status
    });
    WindowLayout {
        bar,
        status,
        content: Area {
            x: left + m.pad,
            y: top,
            w: inner_w,
            h: (bottom - top).max(0.0),
        },
    }
}

pub(crate) fn grid_size(area: Area, cell: CellSize) -> (usize, usize) {
    let cols = (area.w / cell.width).floor() as usize;
    let rows = (area.h / cell.height).floor() as usize;
    (cols.max(1), rows.max(1))
}

pub(crate) fn divider(axis: Axis, gap: Area, thickness: f32) -> Quad {
    match axis {
        Axis::Horizontal => Quad {
            x: (gap.x + (gap.w - thickness) / 2.0).round(),
            y: gap.y,
            w: thickness,
            h: gap.h,
            color: DIVIDER,
            radius: 0.0,
        },
        Axis::Vertical => Quad {
            x: gap.x,
            y: (gap.y + (gap.h - thickness) / 2.0).round(),
            w: gap.w,
            h: thickness,
            color: DIVIDER,
            radius: 0.0,
        },
    }
}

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

pub(crate) fn status_bar(
    team: &str,
    detail: &str,
    cols: usize,
    background: [u8; 3],
    out: &mut Vec<GridCell>,
) {
    let mut cells: Vec<GridCell> = format!(" {team} ")
        .chars()
        .map(|ch| cell(ch, ACTIVE_FG, ACTIVE_BG, true))
        .chain(
            format!("  {detail}")
                .chars()
                .map(|ch| cell(ch, TAB_FG, background, false)),
        )
        .collect();
    cells.resize(cols, cell(' ', TAB_FG, background, false));
    out.extend(cells);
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

    fn window(x: f32, y: f32) -> Area {
        Area {
            x,
            y,
            w: 400.0 - x,
            h: 300.0 - y,
        }
    }

    const CELL: CellSize = CellSize {
        width: 10.0,
        height: 20.0,
    };

    #[test]
    fn tab_bar_appears_with_a_second_tab() {
        let m = Metrics::new(CELL, 1.0);
        let layout = split_window(window(0.0, 0.0), 1, false, m);
        assert!(layout.bar.is_none() && layout.status.is_none());
        assert_eq!(
            layout.content,
            Area {
                x: 8.0,
                y: 8.0,
                w: 384.0,
                h: 284.0
            }
        );
        let layout = split_window(window(0.0, 0.0), 2, false, m);
        assert_eq!(layout.bar.unwrap().h, 20.0);
        assert_eq!(layout.content.y, 36.0);
        assert_eq!(layout.content.h, 256.0);
    }

    #[test]
    fn status_bar_takes_the_bottom_row() {
        let m = Metrics::new(CELL, 1.0);
        let beside = split_window(window(100.0, 40.0), 2, true, m);
        assert_eq!((beside.content.x, beside.content.w), (108.0, 284.0));
        assert_eq!(beside.bar.unwrap().y, 48.0);
        let layout = split_window(window(0.0, 0.0), 2, true, m);
        assert_eq!(layout.status.unwrap().y, 272.0);
        assert_eq!(layout.content.h, 228.0);
        let mut cells = Vec::new();
        status_bar("tekus", "C:/t", 14, [0; 3], &mut cells);
        let text: String = cells.iter().map(|c| c.ch).collect();
        assert_eq!(text, " tekus   C:/t ");
        assert_eq!(cells[1].bg, ACTIVE_BG);
        let mut cells = Vec::new();
        status_bar("tekus", "a long path", 5, [0; 3], &mut cells);
        assert_eq!(cells.len(), 5);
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
