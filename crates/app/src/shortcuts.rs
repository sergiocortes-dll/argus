//! Keys that act on tabs and panes instead of reaching the shell.
//! Ctrl+Shift+letter elsewhere, Cmd+letter on macOS.

use terminal_infra::{Key, Mods, NamedKey};

use crate::layout::{Axis, Direction};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    NewTab,
    ClosePane,
    NextTab,
    PreviousTab,
    SelectTab(usize),
    Split(Axis),
    Focus(Direction),
}

pub(crate) fn action(key: &Key<'_>, mods: Mods, logo: bool) -> Option<Action> {
    let mac = cfg!(target_os = "macos");
    let primary = if mac {
        logo && !mods.ctrl && !mods.alt
    } else {
        mods.ctrl && mods.shift && !mods.alt && !logo
    };
    match key {
        Key::Named(NamedKey::Tab) if mods.ctrl && !mods.alt => Some(if mods.shift {
            Action::PreviousTab
        } else {
            Action::NextTab
        }),
        Key::Named(arrow) if focus_mods(mods, logo, mac) => direction(*arrow).map(Action::Focus),
        Key::Char { base, .. } if primary => letter(base, mods.shift && mac),
        Key::Char { base, .. } if tab_digit_mods(mods, logo, mac) => base
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=9).contains(n))
            .map(|n| Action::SelectTab(n - 1)),
        _ => None,
    }
}

/// On macOS Shift is free, so Cmd+Shift+D splits down like iTerm.
fn letter(base: &str, mac_shift: bool) -> Option<Action> {
    let lower = base.to_ascii_lowercase();
    Some(match (lower.as_str(), mac_shift) {
        ("t", false) => Action::NewTab,
        ("w", false) => Action::ClosePane,
        ("d", false) => Action::Split(Axis::Horizontal),
        ("d", true) | ("e", false) => Action::Split(Axis::Vertical),
        _ => return None,
    })
}

/// Alt+arrows (Cmd+Alt+arrows on macOS), like Windows Terminal and iTerm.
fn focus_mods(mods: Mods, logo: bool, mac: bool) -> bool {
    mods.alt && !mods.ctrl && !mods.shift && logo == mac
}

/// Ctrl+1..9 (Cmd+1..9 on macOS).
fn tab_digit_mods(mods: Mods, logo: bool, mac: bool) -> bool {
    if mac {
        logo && !mods.ctrl && !mods.alt && !mods.shift
    } else {
        mods.ctrl && !mods.alt && !mods.shift && !logo
    }
}

fn direction(key: NamedKey) -> Option<Direction> {
    Some(match key {
        NamedKey::Left => Direction::Left,
        NamedKey::Right => Direction::Right,
        NamedKey::Up => Direction::Up,
        NamedKey::Down => Direction::Down,
        _ => return None,
    })
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    const CTRL_SHIFT: Mods = Mods {
        shift: true,
        ctrl: true,
        alt: false,
    };
    const CTRL: Mods = Mods {
        shift: false,
        ctrl: true,
        alt: false,
    };
    const ALT: Mods = Mods {
        shift: false,
        ctrl: false,
        alt: true,
    };

    fn char(base: &str) -> Key<'_> {
        Key::Char { base, text: None }
    }

    #[test]
    fn ctrl_shift_letters_manage_tabs_and_splits() {
        assert_eq!(action(&char("T"), CTRL_SHIFT, false), Some(Action::NewTab));
        assert_eq!(
            action(&char("w"), CTRL_SHIFT, false),
            Some(Action::ClosePane)
        );
        assert_eq!(
            action(&char("D"), CTRL_SHIFT, false),
            Some(Action::Split(Axis::Horizontal))
        );
        assert_eq!(
            action(&char("E"), CTRL_SHIFT, false),
            Some(Action::Split(Axis::Vertical))
        );
        assert_eq!(action(&char("t"), CTRL, false), None);
    }

    #[test]
    fn ctrl_tab_and_digits_switch_tabs() {
        let tab = Key::Named(NamedKey::Tab);
        assert_eq!(action(&tab, CTRL, false), Some(Action::NextTab));
        assert_eq!(action(&tab, CTRL_SHIFT, false), Some(Action::PreviousTab));
        assert_eq!(action(&char("3"), CTRL, false), Some(Action::SelectTab(2)));
        assert_eq!(action(&char("0"), CTRL, false), None);
    }

    #[test]
    fn alt_arrows_move_focus_but_altgr_does_not() {
        let left = Key::Named(NamedKey::Left);
        assert_eq!(
            action(&left, ALT, false),
            Some(Action::Focus(Direction::Left))
        );
        let altgr = Mods { ctrl: true, ..ALT };
        assert_eq!(action(&left, altgr, false), None);
        assert_eq!(action(&char("t"), altgr, false), None);
    }
}
