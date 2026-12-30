use terminal_infra::{Key, Mods, encode_paste};

use crate::App;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardAction {
    Copy,
    Paste,
}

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

pub(crate) fn is_ctrl_c(key: &Key<'_>, mods: Mods, logo: bool) -> bool {
    let plain = mods.ctrl && !mods.shift && !mods.alt && !logo;
    plain && matches!(key, Key::Char { base, .. } if base.eq_ignore_ascii_case("c"))
}

pub(crate) enum Clipboard {
    Closed,
    System(arboard::Clipboard),
    Memory(String),
}

impl Clipboard {
    fn system(&mut self) -> Option<&mut arboard::Clipboard> {
        if matches!(self, Self::Closed) {
            match arboard::Clipboard::new() {
                Ok(clipboard) => *self = Self::System(clipboard),
                Err(e) => {
                    log::warn!("open clipboard: {e}");
                    return None;
                }
            }
        }
        match self {
            Self::System(clipboard) => Some(clipboard),
            _ => None,
        }
    }

    pub(crate) fn set(&mut self, text: String) {
        if let Self::Memory(memory) = self {
            *memory = text;
        } else if let Some(clipboard) = self.system()
            && let Err(e) = clipboard.set_text(text)
        {
            log::warn!("copy to clipboard: {e}");
        }
    }

    pub(crate) fn get(&mut self) -> Option<String> {
        if let Self::Memory(memory) = self {
            return Some(memory.clone());
        }
        match self.system()?.get_text() {
            Ok(text) => Some(text),
            Err(e) => {
                log::debug!("paste from clipboard: {e}");
                None
            }
        }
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
            self.copy_block(terminal_infra::BlockPart::Output);
            return;
        };
        pane.emulator.clear_selection();
        self.pacer.mark_dirty();
        log::debug!("copy {} chars", text.chars().count());
        self.clipboard.set(text);
    }

    fn paste(&mut self) {
        let Some(text) = self.clipboard.get().filter(|t| !t.is_empty()) else {
            return;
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
