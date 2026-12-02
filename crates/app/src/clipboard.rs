//! Copy and paste between the terminal and the OS clipboard.

use terminal_infra::{Mods, encode_paste};

use crate::App;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardAction {
    Copy,
    Paste,
}

/// Ctrl+Shift+C/V everywhere and Cmd+C/V on macOS. Ctrl+C copies only while something is
/// selected (otherwise it stays an interrupt); Ctrl+V pastes on Windows unless the shell
/// handles it.
pub(crate) fn shortcut(
    base: &str,
    mods: Mods,
    logo: bool,
    has_selection: bool,
    shell_pastes: bool,
) -> Option<ClipboardAction> {
    let action = match base {
        "c" | "C" => ClipboardAction::Copy,
        "v" | "V" => ClipboardAction::Paste,
        _ => return None,
    };
    if mods.alt {
        return None;
    }
    let primary = (mods.ctrl && mods.shift) || (cfg!(target_os = "macos") && logo && !mods.ctrl);
    if primary {
        return Some(action);
    }
    let plain_ctrl = mods.ctrl && !mods.shift && !logo;
    match action {
        ClipboardAction::Copy if plain_ctrl && has_selection => Some(action),
        ClipboardAction::Paste if plain_ctrl && cfg!(windows) && !shell_pastes => Some(action),
        _ => None,
    }
}

impl App {
    pub(crate) fn clipboard_action(&mut self, action: ClipboardAction) {
        match action {
            ClipboardAction::Copy => self.copy_selection(),
            ClipboardAction::Paste => self.paste(),
        }
    }

    fn copy_selection(&mut self) {
        let Some(pane) = self.workspace.focused_pane_mut() else {
            return;
        };
        let Some(text) = pane.emulator.selection_text() else {
            return;
        };
        pane.emulator.clear_selection();
        self.pacer.mark_dirty();
        log::debug!("copy {} chars", text.chars().count());
        if let Some(clipboard) = self.clipboard()
            && let Err(e) = clipboard.set_text(text)
        {
            log::warn!("copy to clipboard: {e}");
        }
    }

    fn paste(&mut self) {
        let text = match self.clipboard().map(arboard::Clipboard::get_text) {
            Some(Ok(text)) if !text.is_empty() => text,
            Some(Err(e)) => {
                log::debug!("paste from clipboard: {e}");
                return;
            }
            _ => return,
        };
        let Some(pane) = self.workspace.focused_pane_mut() else {
            return;
        };
        let bracketed = pane.emulator.input_modes().bracketed_paste;
        log::debug!(
            "paste {} chars, bracketed: {bracketed}",
            text.chars().count()
        );
        pane.emulator.scroll_to_bottom();
        pane.emulator.clear_selection();
        pane.write(&encode_paste(&text, bracketed));
        self.pacer.mark_dirty();
    }

    /// Created on first use so it does not cost startup time.
    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            match arboard::Clipboard::new() {
                Ok(clipboard) => self.clipboard = Some(clipboard),
                Err(e) => {
                    log::warn!("open clipboard: {e}");
                    return None;
                }
            }
        }
        self.clipboard.as_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Mods = Mods {
        shift: false,
        ctrl: true,
        alt: false,
    };
    const CTRL_SHIFT: Mods = Mods {
        shift: true,
        ctrl: true,
        alt: false,
    };

    #[test]
    fn ctrl_shift_copies_and_pastes() {
        assert_eq!(
            shortcut("C", CTRL_SHIFT, false, false, false),
            Some(ClipboardAction::Copy)
        );
        assert_eq!(
            shortcut("v", CTRL_SHIFT, false, false, false),
            Some(ClipboardAction::Paste)
        );
    }

    #[test]
    fn ctrl_c_copies_only_with_a_selection() {
        assert_eq!(
            shortcut("c", CTRL, false, true, false),
            Some(ClipboardAction::Copy)
        );
        assert_eq!(shortcut("c", CTRL, false, false, false), None);
    }

    #[test]
    fn altgr_and_other_keys_are_ignored() {
        let altgr = Mods { alt: true, ..CTRL };
        assert_eq!(shortcut("c", altgr, false, true, false), None);
        assert_eq!(shortcut("x", CTRL_SHIFT, false, true, false), None);
        assert_eq!(shortcut("v", Mods::default(), false, false, false), None);
    }

    #[cfg(windows)]
    #[test]
    fn ctrl_v_pastes_on_windows_unless_the_shell_does() {
        assert_eq!(
            shortcut("v", CTRL, false, false, false),
            Some(ClipboardAction::Paste)
        );
        assert_eq!(shortcut("v", CTRL, false, false, true), None);
        assert_eq!(
            shortcut("v", CTRL_SHIFT, false, false, true),
            Some(ClipboardAction::Paste)
        );
    }
}
