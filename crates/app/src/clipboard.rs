//! Copy and paste between the terminal and the OS clipboard.

use terminal_infra::{Mods, encode_paste};

use crate::App;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardAction {
    Copy,
    Paste,
}

/// Plain Ctrl+C copies only while something is selected (otherwise it stays an interrupt);
/// plain Ctrl+V pastes on Windows unless the shell handles it. The configurable copy and
/// paste keys live in the keymap.
pub(crate) fn plain_ctrl(
    base: &str,
    mods: Mods,
    logo: bool,
    has_selection: bool,
    shell_pastes: bool,
) -> Option<ClipboardAction> {
    if !mods.ctrl || mods.shift || mods.alt || logo {
        return None;
    }
    match base {
        "c" | "C" if has_selection => Some(ClipboardAction::Copy),
        "v" | "V" if cfg!(windows) && !shell_pastes => Some(ClipboardAction::Paste),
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
        if self.search.is_some() {
            self.search_type(text.lines().next().unwrap_or_default());
            return;
        }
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

    #[test]
    fn ctrl_c_copies_only_with_a_selection() {
        assert_eq!(
            plain_ctrl("c", CTRL, false, true, false),
            Some(ClipboardAction::Copy)
        );
        assert_eq!(plain_ctrl("c", CTRL, false, false, false), None);
    }

    #[test]
    fn other_modifiers_and_keys_are_ignored() {
        let altgr = Mods { alt: true, ..CTRL };
        let shift = Mods {
            shift: true,
            ..CTRL
        };
        assert_eq!(plain_ctrl("c", altgr, false, true, false), None);
        assert_eq!(plain_ctrl("c", shift, false, true, false), None);
        assert_eq!(plain_ctrl("x", CTRL, false, true, false), None);
        assert_eq!(plain_ctrl("v", Mods::default(), false, false, false), None);
    }

    #[cfg(windows)]
    #[test]
    fn ctrl_v_pastes_on_windows_unless_the_shell_does() {
        assert_eq!(
            plain_ctrl("v", CTRL, false, false, false),
            Some(ClipboardAction::Paste)
        );
        assert_eq!(plain_ctrl("v", CTRL, false, false, true), None);
    }
}
