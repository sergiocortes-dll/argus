//! Mouse: local scrollback and selection, or reports to the program when it tracks the mouse.
//! Holding Shift always selects locally.

use std::time::{Duration, Instant};

use render::CellHit;
use terminal_infra::{
    GridPos, Key, Mods, MouseAction, MouseButton, NamedKey, SelectionKind, encode_key, encode_mouse,
};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton as WinitButton, MouseScrollDelta};

use crate::App;
use crate::clipboard::ClipboardAction;

const MULTI_CLICK: Duration = Duration::from_millis(400);
const WHEEL_LINES: f32 = 3.0;

#[derive(Default)]
pub(crate) struct Pointer {
    position: PhysicalPosition<f64>,
    /// Button held while reporting to the program, for drag reports.
    held: Option<MouseButton>,
    drag: Option<Drag>,
    last_cell: Option<(usize, usize)>,
    clicks: Clicks,
    wheel_pixels: f64,
}

/// Left button held for a local selection.
struct Drag {
    origin: CellHit,
    /// A single click selects nothing until the pointer leaves the pressed cell, so a click
    /// to focus the window cannot leave a one-cell selection that turns Ctrl+C into copy.
    started: bool,
}

#[derive(Default)]
struct Clicks {
    last: Option<(Instant, usize, usize)>,
    count: u8,
}

impl Clicks {
    /// Single, double and triple clicks on the same cell select a range, a word and a line.
    fn register(&mut self, now: Instant, col: usize, row: usize) -> SelectionKind {
        let repeat = self.last.is_some_and(|(at, c, r)| {
            now.duration_since(at) <= MULTI_CLICK && (c, r) == (col, row)
        });
        self.count = if repeat { self.count % 3 + 1 } else { 1 };
        self.last = Some((now, col, row));
        match self.count {
            1 => SelectionKind::Simple,
            2 => SelectionKind::Word,
            _ => SelectionKind::Line,
        }
    }
}

impl App {
    pub(crate) fn on_cursor_moved(&mut self, position: PhysicalPosition<f64>) {
        self.pointer.position = position;
        let Some(hit) = self.hit() else {
            return;
        };
        if self.reports_mouse() {
            let cell = Some((hit.col, hit.row));
            if self.pointer.last_cell != cell {
                self.pointer.last_cell = cell;
                self.send_mouse(self.pointer.held, MouseAction::Motion, hit);
            }
            return;
        }
        let Some(drag) = &mut self.pointer.drag else {
            return;
        };
        if !drag.started {
            if (hit.col, hit.row) == (drag.origin.col, drag.origin.row) {
                return;
            }
            drag.started = true;
            self.emulator
                .start_selection(SelectionKind::Simple, grid_pos(drag.origin));
        }
        self.emulator.extend_selection(grid_pos(hit));
        self.pacer.mark_dirty();
    }

    pub(crate) fn on_mouse_button(&mut self, state: ElementState, button: WinitButton) {
        let Some(button) = map_button(button) else {
            return;
        };
        let Some(hit) = self.hit() else {
            return;
        };
        let pressed = state == ElementState::Pressed;
        if self.reports_mouse() {
            self.pointer.held = pressed.then_some(button);
            let action = if pressed {
                MouseAction::Press
            } else {
                MouseAction::Release
            };
            self.send_mouse(Some(button), action, hit);
            return;
        }
        if button == MouseButton::Right && pressed {
            let action = if self.emulator.has_selection() {
                ClipboardAction::Copy
            } else {
                ClipboardAction::Paste
            };
            self.clipboard_action(action);
            return;
        }
        if button != MouseButton::Left {
            return;
        }
        if pressed {
            let kind = self
                .pointer
                .clicks
                .register(Instant::now(), hit.col, hit.row);
            let started = kind != SelectionKind::Simple;
            if started {
                self.emulator.start_selection(kind, grid_pos(hit));
            } else {
                self.emulator.clear_selection();
            }
            self.pointer.drag = Some(Drag {
                origin: hit,
                started,
            });
        } else {
            self.pointer.drag = None;
        }
        self.pacer.mark_dirty();
    }

    pub(crate) fn on_wheel(&mut self, delta: MouseScrollDelta) {
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => (y * WHEEL_LINES).round() as i32,
            MouseScrollDelta::PixelDelta(p) => {
                let height = self
                    .renderer
                    .as_ref()
                    .map_or(16.0, |r| f64::from(r.cell_size().height));
                self.pointer.wheel_pixels += p.y;
                let lines = (self.pointer.wheel_pixels / height).trunc();
                self.pointer.wheel_pixels -= lines * height;
                lines as i32
            }
        };
        if lines == 0 {
            return;
        }
        let count = lines.unsigned_abs() as usize;
        if self.reports_mouse() {
            let Some(hit) = self.hit() else {
                return;
            };
            let button = if lines > 0 {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            };
            for _ in 0..count {
                self.send_mouse(Some(button), MouseAction::Press, hit);
            }
        } else if self.emulator.wheel_as_arrows() {
            let arrow = Key::Named(if lines > 0 {
                NamedKey::Up
            } else {
                NamedKey::Down
            });
            if let Some(bytes) = encode_key(&arrow, Mods::default(), self.emulator.input_modes()) {
                self.write_pty(&bytes.repeat(count));
            }
        } else {
            self.emulator.scroll(lines);
            self.pacer.mark_dirty();
        }
    }

    fn hit(&self) -> Option<CellHit> {
        let position = self.pointer.position;
        self.renderer
            .as_ref()
            .map(|r| r.cell_at(position.x, position.y))
    }

    fn reports_mouse(&self) -> bool {
        self.emulator.mouse_modes().reporting() && !self.mods.shift
    }

    fn send_mouse(&mut self, button: Option<MouseButton>, action: MouseAction, hit: CellHit) {
        let modes = self.emulator.mouse_modes();
        if let Some(bytes) = encode_mouse(button, action, hit.col, hit.row, self.mods, modes) {
            self.write_pty(&bytes);
        }
    }
}

fn grid_pos(hit: CellHit) -> GridPos {
    GridPos {
        col: hit.col,
        row: hit.row,
        right_half: hit.right_half,
    }
}

fn map_button(button: WinitButton) -> Option<MouseButton> {
    match button {
        WinitButton::Left => Some(MouseButton::Left),
        WinitButton::Middle => Some(MouseButton::Middle),
        WinitButton::Right => Some(MouseButton::Right),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_clicks_cycle_simple_word_line() {
        let mut clicks = Clicks::default();
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(clicks.register(t, 3, 1), SelectionKind::Simple);
        assert_eq!(clicks.register(t + ms(100), 3, 1), SelectionKind::Word);
        assert_eq!(clicks.register(t + ms(200), 3, 1), SelectionKind::Line);
        assert_eq!(clicks.register(t + ms(300), 3, 1), SelectionKind::Simple);
    }

    #[test]
    fn slow_or_moved_clicks_start_over() {
        let mut clicks = Clicks::default();
        let t = Instant::now();
        clicks.register(t, 0, 0);
        assert_eq!(
            clicks.register(t + Duration::from_secs(1), 0, 0),
            SelectionKind::Simple
        );
        clicks.register(t + Duration::from_secs(2), 0, 0);
        assert_eq!(
            clicks.register(t + Duration::from_millis(2100), 1, 0),
            SelectionKind::Simple
        );
    }
}
