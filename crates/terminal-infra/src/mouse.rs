//! Mouse events to VT reports (normal, UTF-8 and SGR encodings).

use crate::keys::Mods;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

/// Mouse tracking requested by the running program.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MouseModes {
    pub click: bool,
    pub drag: bool,
    pub motion: bool,
    pub sgr: bool,
    pub utf8: bool,
}

impl MouseModes {
    pub fn reporting(self) -> bool {
        self.click || self.drag || self.motion
    }
}

/// `button` is `None` for motion with no button held. Coordinates are 0-based viewport cells.
pub fn encode_mouse(
    button: Option<MouseButton>,
    action: MouseAction,
    col: usize,
    row: usize,
    mods: Mods,
    modes: MouseModes,
) -> Option<Vec<u8>> {
    if !modes.reporting() {
        return None;
    }
    let wheel = matches!(button, Some(MouseButton::WheelUp | MouseButton::WheelDown));
    match action {
        MouseAction::Motion if !(modes.motion || modes.drag && button.is_some()) => return None,
        MouseAction::Release if wheel => return None,
        _ => {}
    }
    let base: usize = match button {
        Some(MouseButton::Left) => 0,
        Some(MouseButton::Middle) => 1,
        Some(MouseButton::Right) => 2,
        Some(MouseButton::WheelUp) => 64,
        Some(MouseButton::WheelDown) => 65,
        None => 3,
    };
    let modifiers =
        4 * usize::from(mods.shift) + 8 * usize::from(mods.alt) + 16 * usize::from(mods.ctrl);
    let motion = if action == MouseAction::Motion { 32 } else { 0 };

    if modes.sgr {
        let suffix = if action == MouseAction::Release {
            'm'
        } else {
            'M'
        };
        let code = base + modifiers + motion;
        return Some(format!("\x1b[<{code};{};{}{suffix}", col + 1, row + 1).into_bytes());
    }

    // Legacy encodings cannot say which button was released.
    let base = if action == MouseAction::Release {
        3
    } else {
        base
    };
    let mut out = b"\x1b[M".to_vec();
    push_value(&mut out, base + modifiers + motion, modes.utf8)?;
    push_value(&mut out, col + 1, modes.utf8)?;
    push_value(&mut out, row + 1, modes.utf8)?;
    Some(out)
}

fn push_value(out: &mut Vec<u8>, value: usize, utf8: bool) -> Option<()> {
    let value = u32::try_from(value + 32).ok()?;
    if utf8 {
        if value > 0x7ff {
            return None;
        }
        let mut buf = [0; 4];
        out.extend_from_slice(char::from_u32(value)?.encode_utf8(&mut buf).as_bytes());
    } else {
        out.push(u8::try_from(value).ok()?);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods {
        shift: false,
        ctrl: false,
        alt: false,
    };
    const CLICK: MouseModes = MouseModes {
        click: true,
        drag: false,
        motion: false,
        sgr: false,
        utf8: false,
    };

    fn sgr(modes: MouseModes) -> MouseModes {
        MouseModes { sgr: true, ..modes }
    }

    #[test]
    fn nothing_is_reported_without_tracking() {
        let off = MouseModes::default();
        assert_eq!(
            encode_mouse(Some(MouseButton::Left), MouseAction::Press, 0, 0, NONE, off),
            None
        );
    }

    #[test]
    fn sgr_press_and_release() {
        let press = encode_mouse(
            Some(MouseButton::Left),
            MouseAction::Press,
            4,
            9,
            NONE,
            sgr(CLICK),
        );
        assert_eq!(press.unwrap(), b"\x1b[<0;5;10M");
        let release = encode_mouse(
            Some(MouseButton::Right),
            MouseAction::Release,
            0,
            0,
            NONE,
            sgr(CLICK),
        );
        assert_eq!(release.unwrap(), b"\x1b[<2;1;1m");
    }

    #[test]
    fn legacy_encoding_offsets_by_32_and_hides_released_button() {
        let press = encode_mouse(
            Some(MouseButton::Left),
            MouseAction::Press,
            0,
            0,
            NONE,
            CLICK,
        );
        assert_eq!(press.unwrap(), [0x1b, b'[', b'M', 32, 33, 33]);
        let release = encode_mouse(
            Some(MouseButton::Left),
            MouseAction::Release,
            0,
            0,
            NONE,
            CLICK,
        );
        assert_eq!(release.unwrap(), [0x1b, b'[', b'M', 35, 33, 33]);
        assert_eq!(
            encode_mouse(
                Some(MouseButton::Left),
                MouseAction::Press,
                300,
                0,
                NONE,
                CLICK
            ),
            None
        );
    }

    #[test]
    fn motion_needs_drag_or_motion_mode() {
        let drag = MouseModes {
            drag: true,
            ..sgr(CLICK)
        };
        let held = encode_mouse(
            Some(MouseButton::Left),
            MouseAction::Motion,
            1,
            1,
            NONE,
            drag,
        );
        assert_eq!(held.unwrap(), b"\x1b[<32;2;2M");
        assert_eq!(
            encode_mouse(None, MouseAction::Motion, 1, 1, NONE, drag),
            None
        );
        assert_eq!(
            encode_mouse(
                Some(MouseButton::Left),
                MouseAction::Motion,
                1,
                1,
                NONE,
                sgr(CLICK)
            ),
            None
        );
    }

    #[test]
    fn wheel_and_modifiers() {
        let ctrl = Mods { ctrl: true, ..NONE };
        let up = encode_mouse(
            Some(MouseButton::WheelUp),
            MouseAction::Press,
            0,
            0,
            ctrl,
            sgr(CLICK),
        );
        assert_eq!(up.unwrap(), b"\x1b[<80;1;1M");
        assert_eq!(
            encode_mouse(
                Some(MouseButton::WheelDown),
                MouseAction::Release,
                0,
                0,
                NONE,
                sgr(CLICK)
            ),
            None
        );
    }
}
