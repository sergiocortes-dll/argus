//! `~/.argus/config.toml`: font, theme, shell, keybindings and GPU options.
//! Every field is optional; a missing file means the defaults.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use render::FontConfig;
use serde::Deserialize;
use terminal_infra::{Palette, PaletteSlot, ShellCommand};

use crate::shortcuts::Keymap;

/// The config resolved into what the app uses.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Settings {
    pub font: FontConfig,
    pub palette: Palette,
    pub shell: ShellCommand,
    pub keymap: Keymap,
    pub vulkan_drivers: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        File::default().resolve().expect("defaults are valid")
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    font: FontSection,
    theme: ThemeSection,
    shell: ShellSection,
    keybindings: BTreeMap<String, Keys>,
    gpu: GpuSection,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct FontSection {
    family: Option<String>,
    size: Option<f32>,
    line_height: Option<f32>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ThemeSection {
    foreground: Option<Hex>,
    background: Option<Hex>,
    cursor: Option<Hex>,
    selection: Option<Hex>,
    search_match: Option<Hex>,
    search_focus: Option<Hex>,
    /// The 16 ANSI colors: black, red, green, yellow, blue, magenta, cyan, white, then bright.
    ansi: Option<Vec<Hex>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ShellSection {
    program: Option<String>,
    args: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct GpuSection {
    vulkan_drivers: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(try_from = "String")]
struct Hex([u8; 3]);

impl TryFrom<String> for Hex {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let digits = s.strip_prefix('#').unwrap_or(&s);
        let bad = || format!("`{s}` is not a #rrggbb color");
        if digits.len() != 6 || !digits.is_ascii() {
            return Err(bad());
        }
        let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).map_err(|_| bad());
        Ok(Self([byte(0)?, byte(2)?, byte(4)?]))
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum Keys {
    One(String),
    Many(Vec<String>),
}

impl File {
    fn resolve(self) -> Result<Settings, String> {
        let defaults = FontConfig::default();
        let size = self.font.size.unwrap_or(defaults.size);
        if !(4.0..=96.0).contains(&size) {
            return Err(format!("font.size {size} is outside 4..=96"));
        }
        let line_height = self.font.line_height.unwrap_or(defaults.line_height);
        if !(0.8..=3.0).contains(&line_height) {
            return Err(format!("font.line_height {line_height} is outside 0.8..=3"));
        }
        let font = FontConfig {
            family: self.font.family.filter(|f| !f.trim().is_empty()),
            size,
            line_height,
        };

        let theme = self.theme;
        let mut palette = Palette::default();
        let named = [
            (PaletteSlot::Foreground, theme.foreground),
            (PaletteSlot::Background, theme.background),
            (PaletteSlot::Cursor, theme.cursor),
            (PaletteSlot::Selection, theme.selection),
            (PaletteSlot::SearchMatch, theme.search_match),
            (PaletteSlot::SearchFocus, theme.search_focus),
        ];
        for (slot, color) in named {
            if let Some(Hex(rgb)) = color {
                palette.set(slot, rgb);
            }
        }
        if let Some(ansi) = theme.ansi {
            if ansi.len() != 16 {
                return Err(format!("theme.ansi has {} colors, needs 16", ansi.len()));
            }
            for (i, Hex(rgb)) in ansi.into_iter().enumerate() {
                palette.set(PaletteSlot::Ansi(i), rgb);
            }
        }

        let mut shell = match self.shell.program.filter(|p| !p.trim().is_empty()) {
            Some(program) => ShellCommand::new(program),
            None => ShellCommand::default_shell(),
        };
        if let Some(args) = self.shell.args {
            shell.args = args;
        }

        let overrides = self
            .keybindings
            .into_iter()
            .map(|(action, keys)| {
                let keys = match keys {
                    Keys::One(key) => vec![key],
                    Keys::Many(keys) => keys,
                };
                (action, keys)
            })
            .collect();
        let keymap = Keymap::with_overrides(&overrides).map_err(|e| format!("keybindings: {e}"))?;

        Ok(Settings {
            font,
            palette,
            shell,
            keymap,
            vulkan_drivers: self.gpu.vulkan_drivers.filter(|d| !d.trim().is_empty()),
        })
    }
}

/// `~/.argus/config.toml`.
pub(crate) fn dir() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(Path::new(&home).join(".argus"))
}

pub(crate) fn path() -> Option<PathBuf> {
    Some(dir()?.join("config.toml"))
}

pub(crate) fn load(path: &Path) -> Result<Settings, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e.to_string()),
    }
}

fn parse(text: &str) -> Result<Settings, String> {
    let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
    file.resolve()
}

/// Calls `on_change` after the file is written, removed or replaced. Editors write in
/// bursts, so events are coalesced. Watching stops when the watcher is dropped.
pub(crate) fn watch(
    path: &Path,
    on_change: impl Fn() + Send + 'static,
) -> Option<RecommendedWatcher> {
    let dir = path.parent()?;
    if !dir.is_dir() {
        log::info!(
            "{} does not exist, config changes are not watched",
            dir.display()
        );
        return None;
    }
    let name = path.file_name()?.to_owned();
    let (tx, rx) = mpsc::channel();
    let handler = move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !event.kind.is_access()
            && event.paths.iter().any(|p| p.file_name() == Some(&name))
        {
            let _ = tx.send(());
        }
    };
    let mut watcher = match notify::recommended_watcher(handler) {
        Ok(watcher) => watcher,
        Err(e) => {
            log::warn!("watch config: {e}");
            return None;
        }
    };
    if let Err(e) = watcher.watch(dir, RecursiveMode::NonRecursive) {
        log::warn!("watch {}: {e}", dir.display());
        return None;
    }
    let spawned = std::thread::Builder::new()
        .name("config-watch".into())
        .spawn(move || {
            while rx.recv().is_ok() {
                std::thread::sleep(Duration::from_millis(100));
                while rx.try_recv().is_ok() {}
                on_change();
            }
        });
    if let Err(e) = spawned {
        log::warn!("watch config: {e}");
        return None;
    }
    Some(watcher)
}

#[cfg(test)]
mod tests {
    use terminal_infra::{Key, Mods};

    use super::*;
    use crate::shortcuts::Action;

    #[test]
    fn empty_file_is_the_defaults() {
        assert_eq!(parse("").unwrap(), Settings::default());
    }

    #[test]
    fn example_file_shows_the_defaults() {
        let example = parse(include_str!("../../../config.example.toml")).unwrap();
        assert_eq!(example, Settings::default());
    }

    #[test]
    fn sections_override_the_defaults() {
        let settings = parse(
            r##"
            [font]
            family = "JetBrains Mono"
            size = 13

            [theme]
            background = "#101010"

            [shell]
            program = "cmd.exe"

            [keybindings]
            new_tab = ["alt+t", "f2"]
            close_pane = "none"

            [gpu]
            vulkan_drivers = "*amd*"
            "##,
        )
        .unwrap();
        assert_eq!(settings.font.family.as_deref(), Some("JetBrains Mono"));
        assert_eq!(settings.font.size, 13.0);
        let mut palette = Palette::default();
        palette.set(PaletteSlot::Background, [0x10, 0x10, 0x10]);
        assert_eq!(settings.palette, palette);
        assert_eq!(settings.shell, ShellCommand::new("cmd.exe"));
        let ctrl_shift = Mods {
            shift: true,
            ctrl: true,
            alt: false,
        };
        let n = Key::Char {
            base: "N",
            text: None,
        };
        let keymap = parse("[keybindings]\nnew_tab = \"ctrl+shift+n\"")
            .unwrap()
            .keymap;
        assert_eq!(keymap.action(&n, ctrl_shift, false), Some(Action::NewTab));
        assert_ne!(settings.keymap, Keymap::default());
        assert_eq!(settings.vulkan_drivers.as_deref(), Some("*amd*"));
    }

    #[test]
    fn mistakes_are_reported() {
        for text in [
            "[font]\nsize = 200",
            "[font]\nfamliy = \"x\"",
            "[theme]\nbackground = \"#12345\"",
            "[theme]\nansi = [\"#000000\"]",
            "[keybindings]\nnew_tab = \"ctrl+banana\"",
            "[colors]",
            "font = ",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn hex_colors() {
        assert_eq!(
            Hex::try_from("#0a0D12".to_owned()).unwrap().0,
            [0x0a, 0x0d, 0x12]
        );
        assert_eq!(Hex::try_from("ffffff".to_owned()).unwrap().0, [255; 3]);
        assert!(Hex::try_from("#ééé".to_owned()).is_err());
    }
}
