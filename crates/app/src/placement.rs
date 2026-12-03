//! The window's position, size and maximized state, kept across runs in `~/.argus/state.toml`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event_loop::ActiveEventLoop;
use winit::window::{Window, WindowAttributes};

/// Room the title bar needs on some monitor to be grabbed.
const GRAB: (i32, i32) = (100, 10);

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Placement {
    /// Outer top-left corner, in physical pixels.
    pub x: i32,
    pub y: i32,
    /// Logical pixels, so the size survives a monitor with another scale.
    pub width: f64,
    pub height: f64,
    pub maximized: bool,
}

#[derive(Serialize, Deserialize)]
struct File {
    window: Placement,
}

pub(crate) fn path() -> Option<PathBuf> {
    Some(crate::config::dir()?.join("state.toml"))
}

pub(crate) fn load(path: &Path) -> Option<Placement> {
    let text = std::fs::read_to_string(path).ok()?;
    match toml::from_str::<File>(&text) {
        Ok(file) => Some(file.window),
        Err(e) => {
            log::warn!("{}: {e}", path.display());
            None
        }
    }
}

pub(crate) fn save(path: &Path, placement: Placement) {
    let text = match toml::to_string(&File { window: placement }) {
        Ok(text) => text,
        Err(e) => return log::warn!("window state: {e}"),
    };
    let written = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, text));
    if let Err(e) = written {
        log::warn!("{}: {e}", path.display());
    }
}

/// The position is dropped when no connected monitor shows the title bar any more.
pub(crate) fn apply(
    attrs: WindowAttributes,
    placement: Placement,
    event_loop: &ActiveEventLoop,
) -> WindowAttributes {
    let size = LogicalSize::new(placement.width.max(200.0), placement.height.max(120.0));
    let attrs = attrs
        .with_inner_size(size)
        .with_maximized(placement.maximized);
    let monitors: Vec<[i32; 4]> = event_loop
        .available_monitors()
        .map(|m| {
            let (pos, size) = (m.position(), m.size());
            [pos.x, pos.y, size.width as i32, size.height as i32]
        })
        .collect();
    if on_screen(&monitors, placement.x, placement.y) {
        attrs.with_position(PhysicalPosition::new(placement.x, placement.y))
    } else {
        attrs
    }
}

fn on_screen(monitors: &[[i32; 4]], x: i32, y: i32) -> bool {
    let (x, y) = (x + GRAB.0, y + GRAB.1);
    monitors
        .iter()
        .any(|[mx, my, w, h]| x >= *mx && x < mx + w && y >= *my && y < my + h)
}

/// The current placement; while maximized or minimized the restored geometry of `last` is kept.
pub(crate) fn current(window: &Window, last: Option<Placement>) -> Option<Placement> {
    if window.is_minimized().unwrap_or(false) {
        return last;
    }
    let maximized = window.is_maximized();
    if maximized && let Some(last) = last {
        return Some(Placement { maximized, ..last });
    }
    let pos = window.outer_position().ok()?;
    let size: LogicalSize<f64> = window.inner_size().to_logical(window.scale_factor());
    Some(Placement {
        x: pos.x,
        y: pos.y,
        width: size.width,
        height: size.height,
        maximized,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_bar_must_be_on_a_monitor() {
        let monitors = [[0, 0, 1920, 1080], [1920, 0, 2560, 1440]];
        assert!(on_screen(&monitors, 100, 100));
        assert!(on_screen(&monitors, 3000, 200));
        assert!(on_screen(&monitors, -50, 0));
        assert!(!on_screen(&monitors, 5000, 100));
        assert!(!on_screen(&monitors, 100, 1500));
    }

    #[test]
    fn state_round_trips() {
        let dir = std::env::temp_dir().join(format!("argus-state-{}", std::process::id()));
        let path = dir.join("state.toml");
        let placement = Placement {
            x: -8,
            y: 40,
            width: 1024.5,
            height: 700.0,
            maximized: true,
        };
        save(&path, placement);
        assert_eq!(load(&path), Some(placement));
        let _ = std::fs::remove_dir_all(dir);
    }
}
