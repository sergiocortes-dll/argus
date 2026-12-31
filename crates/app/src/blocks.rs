use std::time::Duration;

use render::Quad;
use terminal_infra::{Block, BlockPart, BlockSpan};

use crate::App;
use crate::layout::Area;
use crate::view::Metrics;

const SEPARATOR: [u8; 3] = [0x2c, 0x33, 0x3d];
const FAILED: [u8; 3] = [0xe0, 0x6c, 0x75];
const RUNNING: [u8; 3] = [0x3a, 0x4a, 0x60];
const SELECTED: [u8; 3] = [0x5c, 0x9c, 0xe6];

pub(crate) fn block_quads(
    spans: &[BlockSpan],
    selected: Option<u64>,
    area: Area,
    rows: usize,
    m: Metrics,
    out: &mut Vec<Quad>,
) {
    let rows = rows as isize;
    let bar = (m.pad / 3.0).round().max(2.0);
    for span in spans {
        if span.first > 0 && span.first < rows {
            out.push(Quad {
                x: area.x,
                y: area.y + span.first as f32 * m.cell.height,
                w: area.w,
                h: m.divider,
                color: SEPARATOR,
                radius: 0.0,
            });
        }
        let color = if selected == Some(span.id) {
            SELECTED
        } else if span.failed {
            FAILED
        } else if span.running {
            RUNNING
        } else {
            continue;
        };
        let (first, last) = (span.first.max(0), span.last.min(rows - 1));
        if first > last {
            continue;
        }
        out.push(Quad {
            x: (area.x - (m.pad + bar) / 2.0).max(0.0),
            y: area.y + first as f32 * m.cell.height,
            w: bar,
            h: (last - first + 1) as f32 * m.cell.height,
            color,
            radius: 0.0,
        });
    }
}

fn seconds(duration: Duration) -> String {
    let secs = duration.as_secs_f64();
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        format!(
            "{}m {:02}s",
            duration.as_secs() / 60,
            duration.as_secs() % 60
        )
    }
}

pub(crate) fn describe(block: &Block) -> String {
    let mut text = block.command.clone();
    match block.exit {
        Some(0) => text.push_str("  ✓"),
        Some(code) => text.push_str(&format!("  exit {code}")),
        None if !block.finished() => text.push_str("  running"),
        None => {}
    }
    if let Some(duration) = block.duration {
        text.push_str(&format!("  {}", seconds(duration)));
    }
    if let Some(cwd) = &block.cwd {
        text.push_str(&format!("  {cwd}"));
    }
    text
}

impl App {
    pub(crate) fn step_block(&mut self, older: bool) {
        let Some(pane) = self.workspace.focused_pane_mut() else {
            return;
        };
        let ids: Vec<u64> = pane
            .emulator
            .blocks()
            .filter(|b| b.finished())
            .map(|b| b.id)
            .collect();
        let mut candidates: Vec<u64> = match (pane.block, older) {
            (None, true) => ids.into_iter().rev().collect(),
            (None, false) => return,
            (Some(current), true) => ids.into_iter().rev().filter(|&id| id < current).collect(),
            (Some(current), false) => ids.into_iter().filter(|&id| id > current).collect(),
        };
        let found = candidates
            .drain(..)
            .find(|&id| pane.emulator.scroll_to_block(id));
        match found {
            Some(id) => pane.block = Some(id),
            None if !older => {
                pane.block = None;
                pane.emulator.scroll_to_bottom();
            }
            None => {}
        }
        self.pacer.mark_dirty();
    }

    pub(crate) fn copy_block(&mut self, part: BlockPart) -> bool {
        let Some(pane) = self.workspace.focused_pane_mut() else {
            return false;
        };
        let Some(text) = pane
            .block
            .and_then(|id| pane.emulator.block_text(id, part))
            .filter(|t| !t.is_empty())
        else {
            return false;
        };
        self.clipboard.set(text);
        true
    }

    pub(crate) fn selected_block(&self) -> Option<String> {
        let pane = self
            .workspace
            .focused()
            .and_then(|id| self.workspace.pane(id))?;
        let id = pane.block?;
        pane.emulator.blocks().find(|b| b.id == id).map(describe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use render::CellSize;

    fn span(id: u64, first: isize, last: isize, failed: bool) -> BlockSpan {
        BlockSpan {
            id,
            first,
            last,
            failed,
            running: false,
        }
    }

    #[test]
    fn separators_sit_between_blocks_and_bars_mark_failed_or_selected_ones() {
        let m = Metrics {
            cell: CellSize {
                width: 8.0,
                height: 10.0,
            },
            pad: 9.0,
            divider: 1.0,
        };
        let area = Area {
            x: 9.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        let spans = [
            span(1, -3, 2, true),
            span(2, 3, 5, false),
            span(3, 6, 20, false),
        ];
        let mut quads = Vec::new();
        block_quads(&spans, Some(3), area, 10, m, &mut quads);
        let seps: Vec<f32> = quads.iter().filter(|q| q.h == 1.0).map(|q| q.y).collect();
        assert_eq!(seps, [30.0, 60.0]);
        let bars: Vec<_> = quads
            .iter()
            .filter(|q| q.h > 1.0)
            .map(|q| (q.y, q.h, q.color))
            .collect();
        assert_eq!(bars, [(0.0, 30.0, FAILED), (60.0, 40.0, SELECTED)]);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(seconds(Duration::from_millis(1234)), "1.2s");
        assert_eq!(seconds(Duration::from_secs(125)), "2m 05s");
    }
}
