use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use render::GridCell;
use teams_application::{CreateTeam, TeamSummary, create_team, list_teams, switch_team};
use teams_infra::FsTeamStore;
use terminal_infra::{Key, NamedKey};

use crate::App;
use crate::view::{ACTIVE_BG, ACTIVE_FG, TAB_BG, TAB_FG, cell};

const WIDTH: usize = 64;
const MAX_ROWS: usize = 8;
const ERROR_FG: [u8; 3] = [0xe0, 0x6c, 0x75];

pub(crate) struct Teams {
    store: FsTeamStore,
    pub active: Option<TeamSummary>,
}

impl Teams {
    pub(crate) fn open(home: &Path) -> Result<Self> {
        let store = FsTeamStore::open(home)?;
        let active = list_teams(&store)?.into_iter().find(|t| t.active);
        Ok(Self { store, active })
    }

    pub(crate) fn create(&mut self, name: &str) -> Result<TeamSummary> {
        let created = create_team(
            &mut self.store,
            CreateTeam {
                name,
                root: None,
                template: None,
            },
        )?;
        self.switch(name)?;
        Ok(created.team)
    }

    fn switch(&mut self, name: &str) -> Result<()> {
        self.active = Some(switch_team(&mut self.store, name)?);
        Ok(())
    }
}

enum Choice {
    Team(String),
    Create(String),
}

pub(crate) struct Picker {
    teams: Vec<TeamSummary>,
    filter: String,
    selected: usize,
    error: Option<String>,
}

impl Picker {
    fn choices(&self) -> Vec<Choice> {
        let filter = self.filter.trim().to_lowercase();
        let mut choices: Vec<Choice> = self
            .teams
            .iter()
            .filter(|t| t.name.as_str().contains(&filter))
            .map(|t| Choice::Team(t.name.to_string()))
            .collect();
        if !filter.is_empty() && !self.teams.iter().any(|t| t.name.as_str() == filter) {
            choices.push(Choice::Create(filter));
        }
        choices
    }

    fn label(&self, choice: &Choice) -> String {
        match choice {
            Choice::Team(name) => {
                let team = self.teams.iter().find(|t| t.name.as_str() == name);
                let mark = if team.is_some_and(|t| t.active) {
                    '●'
                } else {
                    ' '
                };
                let root = team
                    .map(|t| t.root.display().to_string())
                    .unwrap_or_default();
                format!(" {mark} {name}  {root}")
            }
            Choice::Create(name) => format!(" + create team {name}"),
        }
    }

    pub(crate) fn draw(&self, cells: &mut [GridCell], cols: usize, rows: usize) {
        let choices = self.choices();
        let mut lines: Vec<(String, [u8; 3], [u8; 3], bool)> = vec![(
            format!(" Teams › {}▏", self.filter),
            ACTIVE_FG,
            TAB_BG,
            true,
        )];
        if choices.is_empty() {
            lines.push((
                " No teams yet: type a name and press Enter".into(),
                TAB_FG,
                TAB_BG,
                false,
            ));
        }
        let first = self.selected.saturating_sub(MAX_ROWS - 1);
        for (index, choice) in choices.iter().enumerate().skip(first).take(MAX_ROWS) {
            let (fg, bg) = if index == self.selected {
                (ACTIVE_FG, ACTIVE_BG)
            } else {
                (TAB_FG, TAB_BG)
            };
            lines.push((self.label(choice), fg, bg, false));
        }
        if let Some(error) = &self.error {
            lines.push((format!(" {error}"), ERROR_FG, TAB_BG, false));
        }
        let width = WIDTH.min(cols.saturating_sub(2)).max(1).min(cols);
        let left = (cols - width) / 2;
        let top = rows.saturating_sub(lines.len()) / 3;
        for (offset, (text, fg, bg, bold)) in lines.iter().enumerate() {
            let row = top + offset;
            if row >= rows {
                break;
            }
            let line = &mut cells[row * cols + left..row * cols + left + width];
            line.fill(cell(' ', *fg, *bg, *bold));
            for (slot, ch) in line.iter_mut().zip(text.chars()) {
                *slot = cell(ch, *fg, *bg, *bold);
            }
        }
    }
}

impl App {
    pub(crate) fn team_cwd(&self) -> Option<PathBuf> {
        let root = &self.teams.as_ref()?.active.as_ref()?.root;
        root.is_dir().then(|| root.clone())
    }

    pub(crate) fn open_picker(&mut self) {
        let mut picker = Picker {
            teams: Vec::new(),
            filter: String::new(),
            selected: 0,
            error: None,
        };
        match &self.teams {
            Some(teams) => match list_teams(&teams.store) {
                Ok(list) => {
                    picker.selected = list.iter().position(|t| t.active).unwrap_or(0);
                    picker.teams = list;
                }
                Err(e) => picker.error = Some(format!("{e:#}")),
            },
            None => picker.error = Some("teams are unavailable; see the log".into()),
        }
        self.picker = Some(picker);
        self.pacer.mark_dirty();
    }

    pub(crate) fn picker_key(&mut self, key: &Key<'_>) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let plain = !self.mods.ctrl && !self.mods.alt && !self.logo;
        let count = picker.choices().len();
        match key {
            Key::Named(NamedKey::Escape) => self.picker = None,
            Key::Named(NamedKey::Enter) => self.pick(),
            Key::Named(NamedKey::Up) => picker.selected = picker.selected.saturating_sub(1),
            Key::Named(NamedKey::Down) => {
                picker.selected = (picker.selected + 1).min(count.saturating_sub(1));
            }
            Key::Named(NamedKey::Backspace) => {
                picker.filter.pop();
                picker.selected = 0;
            }
            Key::Char {
                text: Some(text), ..
            } if plain => self.picker_type(text),
            _ => {}
        }
        self.pacer.mark_dirty();
    }

    pub(crate) fn picker_type(&mut self, text: &str) {
        if let Some(picker) = &mut self.picker {
            picker
                .filter
                .extend(text.chars().filter(|c| !c.is_control()));
            picker.selected = 0;
            self.pacer.mark_dirty();
        }
    }

    fn pick(&mut self) {
        let (Some(picker), Some(teams)) = (&mut self.picker, &mut self.teams) else {
            return;
        };
        let result = match picker.choices().into_iter().nth(picker.selected) {
            Some(Choice::Team(name)) => teams.switch(&name),
            Some(Choice::Create(name)) => teams.create(&name).map(|_| ()),
            None => return,
        };
        if let Err(e) = result {
            picker.error = Some(format!("{e:#}"));
            return;
        }
        self.picker = None;
        if self.new_tab() {
            self.relayout();
        }
        self.update_title();
    }
}

pub(crate) fn run_cli(home: &Path, args: &[String]) -> Result<()> {
    let mut store = FsTeamStore::open(home)?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["list"] => {
            let teams = list_teams(&store)?;
            if teams.is_empty() {
                println!("No teams yet. Create one with: argus team new <name>");
            }
            for team in teams {
                let mark = if team.active { '*' } else { ' ' };
                println!("{mark} {}  {}", team.name, team.root.display());
            }
        }
        ["use", name] => {
            let team = switch_team(&mut store, name)?;
            println!("Active team: {} ({})", team.name, team.root.display());
        }
        ["new", name, ref rest @ ..] => {
            let mut root = None;
            let mut template = None;
            let mut rest = rest.iter();
            while let Some(flag) = rest.next() {
                let value = rest
                    .next()
                    .with_context(|| format!("{flag} needs a value"))?;
                match *flag {
                    "--root" => root = Some(PathBuf::from(value)),
                    "--template" => template = Some(*value),
                    _ => bail!("unknown option {flag}"),
                }
            }
            let created = create_team(
                &mut store,
                CreateTeam {
                    name,
                    root: root.as_deref(),
                    template,
                },
            )?;
            println!(
                "Created team {} at {}{}",
                created.team.name,
                created.team.root.display(),
                if created.team.active { " (active)" } else { "" }
            );
        }
        _ => bail!(
            "usage: argus team list | argus team use <name> | argus team new <name> [--root <dir>] [--template <path template>]"
        ),
    }
    Ok(())
}
