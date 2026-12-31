use std::collections::BTreeMap;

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
    Copy,
    Paste,
    Search,
    Teams,
    Work,
    PreviousBlock,
    NextBlock,
    CopyCommand,
    Agent,
    Runs,
    Actions,
    Pipelines,
    Home,
    Sidebar,
}

const ACTIONS: &[(&str, Action)] = &[
    ("new_tab", Action::NewTab),
    ("close_pane", Action::ClosePane),
    ("next_tab", Action::NextTab),
    ("previous_tab", Action::PreviousTab),
    ("select_tab", Action::SelectTab(0)),
    ("split_right", Action::Split(Axis::Horizontal)),
    ("split_down", Action::Split(Axis::Vertical)),
    ("focus_left", Action::Focus(Direction::Left)),
    ("focus_right", Action::Focus(Direction::Right)),
    ("focus_up", Action::Focus(Direction::Up)),
    ("focus_down", Action::Focus(Direction::Down)),
    ("copy", Action::Copy),
    ("paste", Action::Paste),
    ("search", Action::Search),
    ("teams", Action::Teams),
    ("work", Action::Work),
    ("previous_block", Action::PreviousBlock),
    ("next_block", Action::NextBlock),
    ("copy_command", Action::CopyCommand),
    ("agent", Action::Agent),
    ("runs", Action::Runs),
    ("actions", Action::Actions),
    ("pipelines", Action::Pipelines),
    ("home", Action::Home),
    ("sidebar", Action::Sidebar),
];

#[cfg(not(target_os = "macos"))]
const DEFAULTS: &[(&str, &str)] = &[
    ("new_tab", "ctrl+shift+t"),
    ("close_pane", "ctrl+shift+w"),
    ("next_tab", "ctrl+tab"),
    ("previous_tab", "ctrl+shift+tab"),
    ("select_tab", "ctrl+digit"),
    ("split_right", "ctrl+shift+d"),
    ("split_down", "ctrl+shift+e"),
    ("focus_left", "alt+left"),
    ("focus_right", "alt+right"),
    ("focus_up", "alt+up"),
    ("focus_down", "alt+down"),
    ("copy", "ctrl+shift+c"),
    ("paste", "ctrl+shift+v"),
    ("search", "ctrl+shift+f"),
    ("teams", "ctrl+shift+o"),
    ("work", "ctrl+shift+k"),
    ("previous_block", "ctrl+shift+up"),
    ("next_block", "ctrl+shift+down"),
    ("copy_command", "ctrl+alt+shift+c"),
    ("agent", "ctrl+space"),
    ("runs", "ctrl+shift+r"),
    ("actions", "ctrl+shift+a"),
    ("pipelines", "ctrl+shift+p"),
    ("home", "ctrl+shift+h"),
    ("sidebar", "ctrl+shift+b"),
];

#[cfg(target_os = "macos")]
const DEFAULTS: &[(&str, &str)] = &[
    ("new_tab", "cmd+t"),
    ("close_pane", "cmd+w"),
    ("next_tab", "ctrl+tab"),
    ("previous_tab", "ctrl+shift+tab"),
    ("select_tab", "cmd+digit"),
    ("split_right", "cmd+d"),
    ("split_down", "cmd+shift+d"),
    ("focus_left", "cmd+alt+left"),
    ("focus_right", "cmd+alt+right"),
    ("focus_up", "cmd+alt+up"),
    ("focus_down", "cmd+alt+down"),
    ("copy", "cmd+c"),
    ("paste", "cmd+v"),
    ("search", "cmd+f"),
    ("teams", "cmd+shift+o"),
    ("work", "cmd+shift+k"),
    ("previous_block", "cmd+up"),
    ("next_block", "cmd+down"),
    ("copy_command", "cmd+alt+c"),
    ("agent", "ctrl+space"),
    ("runs", "cmd+shift+r"),
    ("actions", "cmd+shift+a"),
    ("pipelines", "cmd+shift+p"),
    ("home", "cmd+shift+h"),
    ("sidebar", "cmd+shift+b"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Trigger {
    Char(String),
    Named(NamedKey),
    Digit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Binding {
    mods: Mods,
    logo: bool,
    trigger: Trigger,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Keymap {
    bindings: Vec<(Binding, Action)>,
}

impl Default for Keymap {
    fn default() -> Self {
        let bindings = DEFAULTS
            .iter()
            .map(|(name, spec)| {
                let action = action_named(name).expect("known default action");
                let binding = parse(spec).expect("valid default binding");
                (binding, action)
            })
            .collect();
        Self { bindings }
    }
}

impl Keymap {
    pub(crate) fn with_overrides(
        overrides: &BTreeMap<String, Vec<String>>,
    ) -> Result<Self, String> {
        let mut keymap = Self::default();
        for (name, specs) in overrides {
            let action = action_named(name).ok_or_else(|| format!("unknown action `{name}`"))?;
            keymap.bindings.retain(|(_, a)| *a != action);
            for spec in specs {
                if spec.trim().eq_ignore_ascii_case("none") || spec.trim().is_empty() {
                    continue;
                }
                let binding = parse(spec).map_err(|e| format!("{name} = \"{spec}\": {e}"))?;
                if (binding.trigger == Trigger::Digit) != (action == Action::SelectTab(0)) {
                    return Err(format!(
                        "{name} = \"{spec}\": `digit` is only for select_tab, which needs it"
                    ));
                }
                keymap.bindings.retain(|(b, _)| *b != binding);
                keymap.bindings.push((binding, action));
            }
        }
        Ok(keymap)
    }

    pub(crate) fn action(&self, key: &Key<'_>, mods: Mods, logo: bool) -> Option<Action> {
        self.bindings
            .iter()
            .filter(|(b, _)| b.mods == mods && b.logo == logo)
            .find_map(|(b, action)| match (&b.trigger, key) {
                (Trigger::Named(n), Key::Named(k)) if n == k => Some(*action),
                (Trigger::Char(c), Key::Char { base, .. })
                    if base.chars().flat_map(char::to_lowercase).eq(c.chars()) =>
                {
                    Some(*action)
                }
                (Trigger::Digit, Key::Char { base, .. }) => base
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=9).contains(n))
                    .map(|n| Action::SelectTab(n - 1)),
                _ => None,
            })
    }
}

fn action_named(name: &str) -> Option<Action> {
    ACTIONS.iter().find(|(n, _)| *n == name).map(|(_, a)| *a)
}

fn parse(spec: &str) -> Result<Binding, String> {
    let spec = spec.trim().to_lowercase();
    let mut parts: Vec<&str> = spec.split('+').map(str::trim).collect();
    let key = parts.pop().filter(|k| !k.is_empty()).ok_or("missing key")?;
    let (mut mods, mut logo) = (Mods::default(), false);
    for part in parts {
        match part {
            "ctrl" | "control" => mods.ctrl = true,
            "shift" => mods.shift = true,
            "alt" | "option" => mods.alt = true,
            "cmd" | "command" | "super" | "win" | "logo" => logo = true,
            other => return Err(format!("unknown modifier `{other}`")),
        }
    }
    let trigger = match key {
        "digit" => Trigger::Digit,
        _ => match named(key) {
            Some(named) => Trigger::Named(named),
            None if key.chars().count() == 1 => Trigger::Char(key.to_owned()),
            None => return Err(format!("unknown key `{key}`")),
        },
    };
    Ok(Binding {
        mods,
        logo,
        trigger,
    })
}

fn named(key: &str) -> Option<NamedKey> {
    Some(match key {
        "tab" => NamedKey::Tab,
        "enter" | "return" => NamedKey::Enter,
        "escape" | "esc" => NamedKey::Escape,
        "space" => NamedKey::Space,
        "backspace" => NamedKey::Backspace,
        "up" => NamedKey::Up,
        "down" => NamedKey::Down,
        "left" => NamedKey::Left,
        "right" => NamedKey::Right,
        "home" => NamedKey::Home,
        "end" => NamedKey::End,
        "pageup" => NamedKey::PageUp,
        "pagedown" => NamedKey::PageDown,
        "insert" => NamedKey::Insert,
        "delete" => NamedKey::Delete,
        f => {
            let n: u8 = f.strip_prefix('f')?.parse().ok()?;
            return (1..=12).contains(&n).then_some(NamedKey::F(n));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL_SHIFT: Mods = Mods {
        shift: true,
        ctrl: true,
        alt: false,
    };
    #[cfg(not(target_os = "macos"))]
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

    fn overrides(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.iter().map(|s| s.to_string()).collect()))
            .collect()
    }

    #[test]
    fn every_action_has_a_default() {
        let keymap = Keymap::default();
        for (_, action) in ACTIONS {
            assert!(
                keymap.bindings.iter().any(|(_, a)| a == action),
                "{action:?}"
            );
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn default_keys() {
        let keymap = Keymap::default();
        let left = Key::Named(NamedKey::Left);
        let tab = Key::Named(NamedKey::Tab);
        assert_eq!(
            keymap.action(&char("T"), CTRL_SHIFT, false),
            Some(Action::NewTab)
        );
        assert_eq!(keymap.action(&char("t"), CTRL, false), None);
        assert_eq!(
            keymap.action(&char("E"), CTRL_SHIFT, false),
            Some(Action::Split(Axis::Vertical))
        );
        assert_eq!(
            keymap.action(&tab, CTRL_SHIFT, false),
            Some(Action::PreviousTab)
        );
        assert_eq!(
            keymap.action(&char("3"), CTRL, false),
            Some(Action::SelectTab(2))
        );
        assert_eq!(keymap.action(&char("0"), CTRL, false), None);
        assert_eq!(
            keymap.action(&left, ALT, false),
            Some(Action::Focus(Direction::Left))
        );
        let altgr = Mods { ctrl: true, ..ALT };
        assert_eq!(keymap.action(&left, altgr, false), None);
        assert_eq!(
            keymap.action(&char("V"), CTRL_SHIFT, false),
            Some(Action::Paste)
        );
    }

    #[test]
    fn overrides_replace_and_unbind() {
        let keymap = Keymap::with_overrides(&overrides(&[
            ("new_tab", &["alt+n", "F5"]),
            ("close_pane", &["none"]),
            ("select_tab", &["alt+digit"]),
        ]))
        .unwrap();
        let f5 = Key::Named(NamedKey::F(5));
        assert_eq!(keymap.action(&char("N"), ALT, false), Some(Action::NewTab));
        assert_eq!(
            keymap.action(&f5, Mods::default(), false),
            Some(Action::NewTab)
        );
        assert_eq!(
            keymap.action(&char("1"), ALT, false),
            Some(Action::SelectTab(0))
        );
        assert!(!keymap.bindings.iter().any(|(_, a)| *a == Action::ClosePane));
    }

    #[test]
    fn an_override_takes_the_key_from_another_action() {
        let keymap = Keymap::with_overrides(&overrides(&[("paste", &["ctrl+shift+t"])])).unwrap();
        assert_eq!(
            keymap.action(&char("t"), CTRL_SHIFT, false),
            Some(Action::Paste)
        );
    }

    #[test]
    fn bad_entries_are_errors() {
        for (name, spec) in [
            ("open_window", "ctrl+n"),
            ("new_tab", "hyper+t"),
            ("new_tab", "ctrl+"),
            ("new_tab", "ctrl+banana"),
            ("new_tab", "ctrl+digit"),
            ("select_tab", "ctrl+t"),
        ] {
            let result = Keymap::with_overrides(&overrides(&[(name, &[spec])]));
            assert!(result.is_err(), "{name} = {spec}");
        }
    }
}
