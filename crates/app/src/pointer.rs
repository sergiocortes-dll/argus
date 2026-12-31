use std::time::{Duration, Instant};

use render::CellSize;
use terminal_infra::{
    GridPos, Key, Mods, MouseAction, MouseButton, NamedKey, SelectionKind, encode_key, encode_mouse,
};
use winit::dpi::PhysicalPosition;
use winit::event::{ElementState, MouseButton as WinitButton, MouseScrollDelta};

use crate::App;
use crate::clipboard::ClipboardAction;
use crate::layout::{Area, PaneId};

const MULTI_CLICK: Duration = Duration::from_millis(400);
const WHEEL_LINES: f32 = 3.0;

#[derive(Default)]
pub(crate) struct Pointer {
    position: PhysicalPosition<f64>,
    held: Option<(PaneId, MouseButton)>,
    drag: Option<Drag>,
    last_cell: Option<(PaneId, usize, usize)>,
    clicks: Clicks,
    wheel_pixels: f64,
    swallow_release: bool,
    over_hit: bool,
}

impl Pointer {
    pub(crate) fn forget(&mut self, pane: PaneId) {
        if self.held.is_some_and(|(p, _)| p == pane) {
            self.held = None;
        }
        if self.drag.as_ref().is_some_and(|d| d.pane == pane) {
            self.drag = None;
        }
        self.last_cell = None;
    }

    fn captured(&self) -> Option<PaneId> {
        self.held
            .map(|(pane, _)| pane)
            .or(self.drag.as_ref().map(|d| d.pane))
    }
}

struct Drag {
    pane: PaneId,
    origin: CellHit,
    // A focusing click must not leave a one-cell selection that turns Ctrl+C into copy.
    started: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CellHit {
    pub col: usize,
    pub row: usize,
    pub right_half: bool,
}

#[derive(Default)]
struct Clicks {
    last: Option<(Instant, usize, usize)>,
    count: u8,
}

impl Clicks {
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
    // Presses on an open panel; over a page also on the agent and outside of the panel.
    fn press_overlay(&mut self, button: MouseButton) -> bool {
        let (x, y) = self.pointer_xy();
        let Some(m) = self.metrics() else {
            return false;
        };
        let page = self.on_page();
        let agent = page && self.agent_open();
        let Some(area) = self.overlay_area(m).filter(|area| area.contains(x, y)) else {
            return false;
        };
        let Some(panel) = &mut self.panel else {
            return agent;
        };
        let (cols, rows) = crate::view::grid_size(area, m.cell);
        let col = ((x - area.x) / m.cell.width) as usize;
        let row = ((y - area.y) / m.cell.height) as usize;
        match panel.at(cols, rows, col, row) {
            Some(Some(index)) if button == MouseButton::Left => {
                panel.selected = index;
                self.panel_key(&Key::Named(NamedKey::Enter));
            }
            Some(_) => {}
            None if page => self.panel = None,
            None => return false,
        }
        self.pacer.mark_dirty();
        true
    }

    fn wheel_overlay(&mut self, lines: i32) -> bool {
        let (up, down) = match (&self.panel, self.on_page() && self.agent_open()) {
            (Some(_), _) => (NamedKey::Up, NamedKey::Down),
            (None, true) => (NamedKey::PageUp, NamedKey::PageDown),
            (None, false) => return false,
        };
        let key = Key::Named(if lines > 0 { up } else { down });
        if self.panel.is_some() {
            self.panel_key(&key);
        } else {
            self.agent_key(&key);
        }
        true
    }

    pub(crate) fn on_cursor_moved(&mut self, position: PhysicalPosition<f64>) {
        self.pointer.position = position;
        let over = self.over_spot();
        if over || self.on_page() || std::mem::replace(&mut self.pointer.over_hit, over) {
            self.pointer.over_hit = over;
            self.pacer.mark_dirty();
        }
        self.refresh_link_hover();
        let Some(pane) = self.pointer.captured().or_else(|| self.pane_at_pointer()) else {
            return;
        };
        let Some(hit) = self.hit(pane) else {
            return;
        };
        if self.pointer.drag.is_none() && self.reports_mouse(pane) {
            let cell = Some((pane, hit.col, hit.row));
            if self.pointer.last_cell != cell {
                self.pointer.last_cell = cell;
                let button = self.pointer.held.map(|(_, b)| b);
                self.send_mouse(pane, button, MouseAction::Motion, hit);
            }
            return;
        }
        let Some(drag) = &mut self.pointer.drag else {
            return;
        };
        let Some(target) = self.workspace.pane_mut(drag.pane) else {
            return;
        };
        if !drag.started {
            if (hit.col, hit.row) == (drag.origin.col, drag.origin.row) {
                return;
            }
            drag.started = true;
            target
                .emulator
                .start_selection(SelectionKind::Simple, grid_pos(drag.origin));
        }
        target.emulator.extend_selection(grid_pos(hit));
        self.pacer.mark_dirty();
    }

    pub(crate) fn on_mouse_button(&mut self, state: ElementState, button: WinitButton) {
        let Some(button) = map_button(button) else {
            return;
        };
        if state == ElementState::Pressed {
            self.on_press(button);
        } else {
            self.on_release(button);
        }
    }

    fn on_press(&mut self, button: MouseButton) {
        if self.press_overlay(button) || button == MouseButton::Left && self.press_spot() {
            self.pointer.swallow_release = true;
            return;
        }
        if self.on_page() {
            return;
        }
        if let Some(index) = self.tab_at_pointer() {
            if button == MouseButton::Left && self.workspace.select(index) {
                self.relayout();
                self.update_title();
            }
            return;
        }
        if button == MouseButton::Left && self.link_modifier() && self.open_hovered_link() {
            self.pointer.swallow_release = true;
            return;
        }
        let Some(pane) = self.pane_at_pointer() else {
            return;
        };
        if self.workspace.focus(pane) {
            self.pointer.swallow_release = true;
            self.update_title();
            self.pacer.mark_dirty();
            return;
        }
        let Some(hit) = self.hit(pane) else {
            return;
        };
        if self.reports_mouse(pane) {
            self.pointer.held = Some((pane, button));
            self.send_mouse(pane, Some(button), MouseAction::Press, hit);
            return;
        }
        match button {
            MouseButton::Right => {
                let selected = self
                    .workspace
                    .pane(pane)
                    .is_some_and(|p| p.emulator.has_selection());
                self.clipboard_action(if selected {
                    ClipboardAction::Copy
                } else {
                    ClipboardAction::Paste
                });
            }
            MouseButton::Left => {
                let kind = self
                    .pointer
                    .clicks
                    .register(Instant::now(), hit.col, hit.row);
                let started = kind != SelectionKind::Simple;
                if let Some(target) = self.workspace.pane_mut(pane) {
                    if started {
                        target.emulator.start_selection(kind, grid_pos(hit));
                    } else {
                        target.emulator.clear_selection();
                    }
                }
                self.pointer.drag = Some(Drag {
                    pane,
                    origin: hit,
                    started,
                });
                self.pacer.mark_dirty();
            }
            _ => {}
        }
    }

    fn on_release(&mut self, button: MouseButton) {
        if std::mem::take(&mut self.pointer.swallow_release) {
            return;
        }
        if button == MouseButton::Left && self.pointer.drag.take().is_some() {
            return;
        }
        let Some(pane) = self.pointer.captured().or_else(|| self.pane_at_pointer()) else {
            return;
        };
        self.pointer.held = None;
        if self.reports_mouse(pane)
            && let Some(hit) = self.hit(pane)
        {
            self.send_mouse(pane, Some(button), MouseAction::Release, hit);
        }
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
        if self.wheel_overlay(lines) {
            return;
        }
        if self.on_page() {
            self.scroll_page(-lines as f32 * self.settings.font.size * self.scale * 1.5);
            return;
        }
        let Some(pane) = self.pane_at_pointer() else {
            return;
        };
        let count = lines.unsigned_abs() as usize;
        if self.reports_mouse(pane) {
            let Some(hit) = self.hit(pane) else {
                return;
            };
            let button = if lines > 0 {
                MouseButton::WheelUp
            } else {
                MouseButton::WheelDown
            };
            for _ in 0..count {
                self.send_mouse(pane, Some(button), MouseAction::Press, hit);
            }
            return;
        }
        let Some(target) = self.workspace.pane_mut(pane) else {
            return;
        };
        if target.emulator.wheel_as_arrows() {
            let arrow = Key::Named(if lines > 0 {
                NamedKey::Up
            } else {
                NamedKey::Down
            });
            let modes = target.emulator.input_modes();
            if let Some(bytes) = encode_key(&arrow, Mods::default(), modes) {
                target.write(&bytes.repeat(count));
            }
        } else {
            target.emulator.scroll(lines);
            self.pacer.mark_dirty();
        }
    }

    pub(crate) fn pointer_xy(&self) -> (f32, f32) {
        (
            self.pointer.position.x as f32,
            self.pointer.position.y as f32,
        )
    }

    pub(crate) fn pointer_busy(&self) -> bool {
        self.pointer.captured().is_some()
    }

    pub(crate) fn pointer_cell(&self, pane: PaneId) -> Option<GridPos> {
        self.hit(pane).map(grid_pos)
    }

    pub(crate) fn pane_at_pointer(&self) -> Option<PaneId> {
        if self.on_page() {
            return None;
        }
        let (x, y) = self.pointer_xy();
        self.view
            .panes
            .iter()
            .find(|(_, area)| area.contains(x, y))
            .map(|(id, _)| *id)
    }

    fn tab_at_pointer(&self) -> Option<usize> {
        if self.on_page() {
            return None;
        }
        let bar = self.view.bar?;
        let (x, y) = self.pointer_xy();
        if !bar.contains(x, y) {
            return None;
        }
        let cell = self.renderer.as_ref()?.cell_size();
        let col = ((x - bar.x) / cell.width) as usize;
        self.view
            .tab_spans
            .iter()
            .position(|&(start, end)| (start..end).contains(&col))
    }

    fn hit(&self, pane: PaneId) -> Option<CellHit> {
        let (_, area) = self.view.panes.iter().find(|(id, _)| *id == pane)?;
        let cell = self.renderer.as_ref()?.cell_size();
        let (cols, rows) = self.workspace.pane(pane)?.emulator.size();
        let (x, y) = self.pointer_xy();
        Some(locate(x, y, *area, cell, cols, rows))
    }

    fn reports_mouse(&self, pane: PaneId) -> bool {
        !self.mods.shift
            && self
                .workspace
                .pane(pane)
                .is_some_and(|p| p.emulator.mouse_modes().reporting())
    }

    fn send_mouse(
        &mut self,
        pane: PaneId,
        button: Option<MouseButton>,
        action: MouseAction,
        hit: CellHit,
    ) {
        let mods = self.mods;
        let Some(target) = self.workspace.pane_mut(pane) else {
            return;
        };
        let modes = target.emulator.mouse_modes();
        if let Some(bytes) = encode_mouse(button, action, hit.col, hit.row, mods, modes) {
            target.write(&bytes);
        }
    }
}

fn locate(x: f32, y: f32, area: Area, cell: CellSize, cols: usize, rows: usize) -> CellHit {
    let fx = ((x - area.x) / cell.width).max(0.0);
    let fy = ((y - area.y) / cell.height).max(0.0);
    let col = (fx as usize).min(cols.saturating_sub(1));
    let row = (fy as usize).min(rows.saturating_sub(1));
    CellHit {
        col,
        row,
        right_half: fx.fract() >= 0.5 || fx as usize > col,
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

    #[test]
    fn pixels_map_to_cells_of_the_pane_clamped_to_its_grid() {
        let cell = CellSize {
            width: 10.0,
            height: 20.0,
        };
        let area = Area {
            x: 100.0,
            y: 50.0,
            w: 200.0,
            h: 100.0,
        };
        let hit = locate(100.0 + 23.0, 50.0 + 45.0, area, cell, 20, 5);
        assert_eq!((hit.col, hit.row, hit.right_half), (2, 2, false));
        assert!(locate(100.0 + 27.0, 50.0, area, cell, 20, 5).right_half);
        let outside = locate(0.0, 10_000.0, area, cell, 20, 5);
        assert_eq!((outside.col, outside.row), (0, 4));
    }
}
