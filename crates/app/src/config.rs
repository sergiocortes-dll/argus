use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use render::FontConfig;
use serde::Deserialize;
use terminal_infra::{Palette, PaletteSlot, ShellCommand};

use crate::shortcuts::Keymap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Start {
    #[default]
    Home,
    Terminal,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AppSection {
    start: Start,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Settings {
    pub start: Start,
    pub font: FontConfig,
    pub palette: Palette,
    pub shell: ShellCommand,
    pub shell_integration: bool,
    pub keymap: Keymap,
    pub vulkan_drivers: Option<String>,
    pub agent: AgentSettings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderKind {
    Anthropic,
    OpenAi,
    Cli(engines::Dialect),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Profile {
    pub name: String,
    pub provider: ProviderKind,
    pub model: String,
    pub effort: llm_infra::Effort,
    pub base_url: Option<String>,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub timeout_secs: u64,
}

impl Profile {
    pub(crate) fn engine(&self) -> Option<engines::CliEngine> {
        let ProviderKind::Cli(dialect) = self.provider else {
            return None;
        };
        Some(engines::CliEngine {
            dialect,
            program: self
                .command
                .clone()
                .unwrap_or_else(|| dialect.program().to_string()),
            model: (!self.model.is_empty()).then(|| self.model.clone()),
            args: self.args.clone(),
            timeout: std::time::Duration::from_secs(self.timeout_secs),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentSettings {
    pub profile: Profile,
    pub profiles: BTreeMap<String, Profile>,
    pub max_steps: usize,
}

impl Default for Settings {
    fn default() -> Self {
        File::default().resolve().expect("defaults are valid")
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    app: AppSection,
    font: FontSection,
    theme: ThemeSection,
    shell: ShellSection,
    keybindings: BTreeMap<String, Keys>,
    gpu: GpuSection,
    agent: AgentSection,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct AgentSection {
    profile: Option<String>,
    max_steps: Option<usize>,
    profiles: BTreeMap<String, ProfileSection>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProfileSection {
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    base_url: Option<String>,
    command: Option<String>,
    args: Vec<String>,
    timeout_secs: Option<u64>,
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
    ansi: Option<Vec<Hex>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ShellSection {
    program: Option<String>,
    args: Option<Vec<String>>,
    integration: Option<bool>,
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

        let agent = self.agent.resolve()?;

        Ok(Settings {
            start: self.app.start,
            agent,
            font,
            palette,
            shell,
            shell_integration: self.shell.integration.unwrap_or(true),
            keymap,
            vulkan_drivers: self.gpu.vulkan_drivers.filter(|d| !d.trim().is_empty()),
        })
    }
}

impl AgentSection {
    fn resolve(mut self) -> Result<AgentSettings, String> {
        let name = self
            .profile
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "claude".to_string());
        if !self.profiles.contains_key(&name) {
            if name != "claude" {
                return Err(format!(
                    "agent.profile `{name}` has no [agent.profiles.{name}]"
                ));
            }
            self.profiles
                .insert(name.clone(), ProfileSection::default());
        }
        let max_steps = self.max_steps.unwrap_or(50);
        if !(1..=500).contains(&max_steps) {
            return Err(format!("agent.max_steps {max_steps} is outside 1..=500"));
        }
        let mut profiles = BTreeMap::new();
        for (key, section) in self.profiles {
            profiles.insert(key.clone(), resolve_profile(key, section)?);
        }
        Ok(AgentSettings {
            profile: profiles[&name].clone(),
            profiles,
            max_steps,
        })
    }
}

fn resolve_profile(name: String, section: ProfileSection) -> Result<Profile, String> {
    let provider = match section.provider.as_deref().unwrap_or("anthropic") {
        "anthropic" => ProviderKind::Anthropic,
        "openai" => ProviderKind::OpenAi,
        other => match engines::Dialect::parse(other) {
            Some(dialect) => ProviderKind::Cli(dialect),
            None => {
                return Err(format!(
                    "agent.profiles.{name}.provider `{other}` is not anthropic, openai, claude-code, codex or cli"
                ));
            }
        },
    };
    let command = section.command.filter(|c| !c.trim().is_empty());
    if provider == ProviderKind::Cli(engines::Dialect::Text) && command.is_none() {
        return Err(format!("agent.profiles.{name}.command is required for cli"));
    }
    let timeout_secs = section.timeout_secs.unwrap_or(3600);
    if !(10..=86_400).contains(&timeout_secs) {
        return Err(format!(
            "agent.profiles.{name}.timeout_secs {timeout_secs} is outside 10..=86400"
        ));
    }
    let model = match (section.model.filter(|m| !m.trim().is_empty()), provider) {
        (Some(model), _) => model,
        (None, ProviderKind::Anthropic) => llm_infra::DEFAULT_MODEL.to_string(),
        (None, ProviderKind::OpenAi) => {
            return Err(format!(
                "agent.profiles.{name}.model is required for openai"
            ));
        }
        (None, ProviderKind::Cli(_)) => String::new(),
    };
    let effort = match section.effort.as_deref() {
        None => llm_infra::Effort::High,
        Some(text) => llm_infra::Effort::parse(text).ok_or_else(|| {
            format!("agent.profiles.{name}.effort `{text}` is not low, medium, high, xhigh or max")
        })?,
    };
    let base_url = section.base_url.filter(|url| !url.trim().is_empty());
    if provider == ProviderKind::OpenAi && base_url.is_none() {
        return Err(format!(
            "agent.profiles.{name}.base_url is required for openai"
        ));
    }
    Ok(Profile {
        name,
        provider,
        model,
        effort,
        base_url,
        command,
        args: section.args,
        timeout_secs,
    })
}

pub(crate) fn dir() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("ARGUS_HOME").filter(|h| !h.is_empty()) {
        return Some(PathBuf::from(home));
    }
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
            && event.paths.iter().any(|p| {
                p.file_name() == Some(&name)
                    || p.file_name() == Some(std::ffi::OsStr::new(teams_infra::REGISTRY_FILE))
            })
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
