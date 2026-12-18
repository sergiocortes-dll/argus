use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use teams_domain::TeamName;

use crate::file;

pub const REGISTRY_FILE: &str = "teams.toml";
const MANAGED: [&str; 2] = ["active", "teams"];

#[derive(Debug, Default, Serialize, Deserialize)]
struct RegistryFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    active: Option<String>,
    #[serde(default)]
    teams: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registry {
    home: PathBuf,
    active: Option<TeamName>,
    teams: BTreeMap<TeamName, String>,
}

impl Registry {
    pub fn empty(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
            active: None,
            teams: BTreeMap::new(),
        }
    }

    pub fn load(home: &Path) -> Result<Self> {
        let path = home.join(REGISTRY_FILE);
        let Some(text) = file::read(&path)? else {
            return Ok(Self::empty(home));
        };
        let parsed: RegistryFile =
            toml::from_str(&text).with_context(|| path.display().to_string())?;
        let mut registry = Self::empty(home);
        for (name, root) in parsed.teams {
            let name = TeamName::new(&name).with_context(|| path.display().to_string())?;
            registry.teams.insert(name, root);
        }
        if let Some(active) = parsed.active {
            let active = TeamName::new(&active).with_context(|| path.display().to_string())?;
            registry
                .set_active(&active)
                .with_context(|| path.display().to_string())?;
        }
        Ok(registry)
    }

    pub fn save(&self) -> Result<()> {
        let path = self.home.join(REGISTRY_FILE);
        let managed = toml::to_string(&RegistryFile {
            active: self.active.as_ref().map(ToString::to_string),
            teams: self
                .teams
                .iter()
                .map(|(name, root)| (name.to_string(), root.clone()))
                .collect(),
        })?;
        let existing = file::read(&path)?;
        let text = file::merge(existing.as_deref(), &managed, &MANAGED)
            .with_context(|| path.display().to_string())?;
        file::write_atomic(&path, &text)
    }

    pub fn names(&self) -> impl Iterator<Item = &TeamName> {
        self.teams.keys()
    }

    pub fn contains(&self, name: &TeamName) -> bool {
        self.teams.contains_key(name)
    }

    pub fn root(&self, name: &TeamName) -> Option<PathBuf> {
        let root: PathBuf = Path::new(self.teams.get(name)?).components().collect();
        Some(if root.is_absolute() {
            root
        } else {
            self.home.join(root)
        })
    }

    pub fn default_root(name: &TeamName) -> String {
        format!("teams/{name}")
    }

    pub fn insert(&mut self, name: TeamName, root: Option<&Path>) -> Result<()> {
        if self.contains(&name) {
            bail!("team {name} is already registered");
        }
        let root = match root {
            Some(root) => root.to_string_lossy().replace('\\', "/"),
            None => Self::default_root(&name),
        };
        self.teams.insert(name, root);
        Ok(())
    }

    pub fn active(&self) -> Option<&TeamName> {
        self.active.as_ref()
    }

    pub fn set_active(&mut self, name: &TeamName) -> Result<()> {
        if !self.contains(name) {
            bail!("no team {name}");
        }
        self.active = Some(name.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("argus-registry-{name}-{}", std::process::id()))
    }

    fn team(name: &str) -> TeamName {
        TeamName::new(name).unwrap()
    }

    #[test]
    fn a_missing_registry_is_empty() {
        let registry = Registry::load(&home("missing")).unwrap();
        assert_eq!(registry.names().count(), 0);
        assert_eq!(registry.active(), None);
    }

    #[test]
    fn roots_default_under_home_and_may_live_elsewhere() {
        let dir = home("roots");
        let mut registry = Registry::empty(&dir);
        registry.insert(team("tekus"), None).unwrap();
        let elsewhere = std::env::temp_dir().join("work");
        registry.insert(team("work"), Some(&elsewhere)).unwrap();
        assert_eq!(
            registry.root(&team("tekus")).unwrap(),
            dir.join("teams").join("tekus")
        );
        assert_eq!(registry.root(&team("work")).unwrap(), elsewhere);
        assert!(registry.insert(team("tekus"), None).is_err());
    }

    #[test]
    fn active_must_be_registered_and_survives_a_round_trip() {
        let dir = home("active");
        let mut registry = Registry::empty(&dir);
        assert!(registry.set_active(&team("tekus")).is_err());
        registry.insert(team("tekus"), None).unwrap();
        registry.insert(team("personal"), None).unwrap();
        registry.set_active(&team("tekus")).unwrap();
        registry.save().unwrap();
        assert_eq!(Registry::load(&dir).unwrap(), registry);

        file::write_atomic(
            &dir.join(REGISTRY_FILE),
            "# mine\nactive = \"gone\"\n[teams]\ntekus = \"teams/tekus\"\n",
        )
        .unwrap();
        assert!(Registry::load(&dir).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
