use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use teams_application::TeamStore;
use teams_domain::{Team, TeamName};

use crate::{Registry, file, load_team, save_team, team_file};

const FOLDERS: [&str; 7] = [
    "rules",
    "repositories",
    "worktrees",
    "tasks",
    "secrets",
    "specials",
    "actions",
];
const ENTRY: &str = "ARGUS.md";

pub struct FsTeamStore {
    home: PathBuf,
}

impl FsTeamStore {
    pub fn open(home: &Path) -> Result<Self> {
        Registry::load(home)?;
        Ok(Self {
            home: home.to_owned(),
        })
    }

    fn registry(&self) -> Result<Registry> {
        Registry::load(&self.home)
    }
}

impl TeamStore for FsTeamStore {
    fn names(&self) -> Result<Vec<TeamName>> {
        Ok(self.registry()?.names().cloned().collect())
    }

    fn root(&self, name: &TeamName) -> Result<Option<PathBuf>> {
        Ok(self.registry()?.root(name))
    }

    fn active(&self) -> Result<Option<TeamName>> {
        Ok(self.registry()?.active().cloned())
    }

    fn set_active(&mut self, name: &TeamName) -> Result<()> {
        let mut registry = self.registry()?;
        registry.set_active(name)?;
        registry.save()?;
        Ok(())
    }

    fn create(&mut self, team: &Team, root: Option<&Path>) -> Result<PathBuf> {
        let mut registry = self.registry()?;
        registry.insert(team.name().clone(), root)?;
        let root = registry
            .root(team.name())
            .context("registered team has no root")?;
        if team_file(&root).exists() {
            bail!("{} already holds a team", root.display());
        }
        scaffold(&root, team.name())?;
        save_team(&root, team)?;
        registry.save()?;
        Ok(root)
    }

    fn save(&mut self, team: &Team) -> Result<()> {
        let root = self
            .registry()?
            .root(team.name())
            .with_context(|| format!("no team {}", team.name()))?;
        save_team(&root, team)
    }

    fn load(&self, name: &TeamName) -> Result<Team> {
        let root = self
            .registry()?
            .root(name)
            .with_context(|| format!("no team {name}"))?;
        let team = load_team(&root)?;
        if team.name() != name {
            bail!(
                "{} is team {}, but teams.toml registers it as {name}",
                team_file(&root).display(),
                team.name()
            );
        }
        Ok(team)
    }
}

fn scaffold(root: &Path, name: &TeamName) -> Result<()> {
    for folder in FOLDERS {
        let dir = root.join(folder);
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let entry = root.join(ENTRY);
    if !entry.exists() {
        file::write_atomic(
            &entry,
            &format!(
                "# {name}\n\nEntry point for the agent in this team. Team rules live in `rules/`.\n"
            ),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use teams_application::{CreateTeam, create_team, list_teams, switch_team};

    use super::*;

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("argus-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn create(store: &mut FsTeamStore, name: &str, root: Option<&Path>) -> Result<PathBuf> {
        create_team(
            store,
            CreateTeam {
                name,
                root,
                template: None,
            },
        )
        .map(|c| c.team.root)
    }

    #[test]
    fn creating_a_team_scaffolds_its_layout_and_registers_it() {
        let home = home("create");
        let mut store = FsTeamStore::open(&home).unwrap();
        let root = create(&mut store, "tekus", None).unwrap();
        assert_eq!(root, home.join("teams").join("tekus"));
        for folder in FOLDERS {
            assert!(root.join(folder).is_dir(), "{folder}");
        }
        assert!(root.join(ENTRY).is_file());
        assert!(team_file(&root).is_file());

        let reopened = FsTeamStore::open(&home).unwrap();
        let teams = list_teams(&reopened).unwrap();
        assert_eq!(teams.len(), 1);
        assert!(teams[0].active);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn existing_entry_files_and_teams_are_not_overwritten() {
        let home = home("existing");
        let elsewhere = home.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join(ENTRY), "mine").unwrap();
        let mut store = FsTeamStore::open(&home).unwrap();
        create(&mut store, "work", Some(&elsewhere)).unwrap();
        assert_eq!(
            std::fs::read_to_string(elsewhere.join(ENTRY)).unwrap(),
            "mine"
        );
        assert!(create(&mut store, "copy", Some(&elsewhere)).is_err());
        assert_eq!(store.names().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn switching_persists_and_checks_the_team_file() {
        let home = home("switch");
        let mut store = FsTeamStore::open(&home).unwrap();
        create(&mut store, "tekus", None).unwrap();
        let personal = create(&mut store, "personal", None).unwrap();
        switch_team(&mut store, "personal").unwrap();
        let reopened = FsTeamStore::open(&home).unwrap();
        assert_eq!(
            reopened.active().unwrap().map(|n| n.to_string()),
            Some("personal".into())
        );

        std::fs::write(team_file(&personal), "name = \"other\"\n").unwrap();
        let mut store = FsTeamStore::open(&home).unwrap();
        assert!(switch_team(&mut store, "personal").is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_long_lived_store_keeps_teams_another_process_created() {
        let home = home("shared");
        let mut window = FsTeamStore::open(&home).unwrap();
        create(&mut window, "first", None).unwrap();
        let mut cli = FsTeamStore::open(&home).unwrap();
        create(&mut cli, "demo", None).unwrap();
        assert_eq!(window.names().unwrap().len(), 2);
        switch_team(&mut window, "first").unwrap();
        assert_eq!(FsTeamStore::open(&home).unwrap().names().unwrap().len(), 2);
        let _ = std::fs::remove_dir_all(home);
    }
}
