use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use teams_domain::{Team, TeamEvent, TeamName, WorktreeTemplate};

pub trait TeamStore {
    fn names(&self) -> Result<Vec<TeamName>>;
    fn root(&self, name: &TeamName) -> Result<Option<PathBuf>>;
    fn active(&self) -> Result<Option<TeamName>>;
    fn set_active(&mut self, name: &TeamName) -> Result<()>;
    fn create(&mut self, team: &Team, root: Option<&Path>) -> Result<PathBuf>;
    fn load(&self, name: &TeamName) -> Result<Team>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamSummary {
    pub name: TeamName,
    pub root: PathBuf,
    pub active: bool,
}

pub struct CreateTeam<'a> {
    pub name: &'a str,
    pub root: Option<&'a Path>,
    pub template: Option<&'a str>,
}

pub struct Created {
    pub team: TeamSummary,
    pub events: Vec<TeamEvent>,
}

pub fn create_team(store: &mut impl TeamStore, cmd: CreateTeam<'_>) -> Result<Created> {
    let name = TeamName::new(cmd.name)?;
    if store.root(&name)?.is_some() {
        bail!("team {name} already exists");
    }
    let template = match cmd.template {
        Some(template) => WorktreeTemplate::new(template)?,
        None => WorktreeTemplate::default(),
    };
    let mut team = Team::create(name.clone(), template);
    let root = store.create(&team, cmd.root)?;
    let active = store.active()?.is_none();
    if active {
        store.set_active(&name)?;
    }
    Ok(Created {
        team: TeamSummary { name, root, active },
        events: team.take_events(),
    })
}

pub fn list_teams(store: &impl TeamStore) -> Result<Vec<TeamSummary>> {
    let active = store.active()?;
    let mut teams = Vec::new();
    for name in store.names()? {
        let Some(root) = store.root(&name)? else {
            continue;
        };
        teams.push(TeamSummary {
            active: active.as_ref() == Some(&name),
            name,
            root,
        });
    }
    Ok(teams)
}

pub fn switch_team(store: &mut impl TeamStore, name: &str) -> Result<TeamSummary> {
    let name = TeamName::new(name)?;
    let Some(root) = store.root(&name)? else {
        bail!("no team {name}");
    };
    store.load(&name)?;
    store.set_active(&name)?;
    Ok(TeamSummary {
        name,
        root,
        active: true,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct Memory {
        teams: BTreeMap<TeamName, (PathBuf, Team)>,
        active: Option<TeamName>,
    }

    impl TeamStore for Memory {
        fn names(&self) -> Result<Vec<TeamName>> {
            Ok(self.teams.keys().cloned().collect())
        }

        fn root(&self, name: &TeamName) -> Result<Option<PathBuf>> {
            Ok(self.teams.get(name).map(|(root, _)| root.clone()))
        }

        fn active(&self) -> Result<Option<TeamName>> {
            Ok(self.active.clone())
        }

        fn set_active(&mut self, name: &TeamName) -> Result<()> {
            self.active = Some(name.clone());
            Ok(())
        }

        fn create(&mut self, team: &Team, root: Option<&Path>) -> Result<PathBuf> {
            let root = root.map_or_else(
                || PathBuf::from(format!("/home/.argus/teams/{}", team.name())),
                Path::to_owned,
            );
            self.teams
                .insert(team.name().clone(), (root.clone(), team.clone()));
            Ok(root)
        }

        fn load(&self, name: &TeamName) -> Result<Team> {
            match self.teams.get(name) {
                Some((_, team)) => Ok(team.clone()),
                None => bail!("no team {name}"),
            }
        }
    }

    fn create(store: &mut Memory, name: &str) -> Result<Created> {
        create_team(
            store,
            CreateTeam {
                name,
                root: None,
                template: None,
            },
        )
    }

    #[test]
    fn the_first_team_becomes_active() {
        let mut store = Memory::default();
        let first = create(&mut store, "tekus").unwrap();
        assert!(first.team.active);
        assert!(matches!(first.events[..], [TeamEvent::TeamCreated { .. }]));
        let second = create(&mut store, "personal").unwrap();
        assert!(!second.team.active);
        assert_eq!(store.active.as_ref().map(TeamName::as_str), Some("tekus"));
    }

    #[test]
    fn names_and_templates_are_validated_and_unique() {
        let mut store = Memory::default();
        create(&mut store, "tekus").unwrap();
        assert!(create(&mut store, "tekus").is_err());
        assert!(create(&mut store, "Bad Name").is_err());
        let bad_template = create_team(
            &mut store,
            CreateTeam {
                name: "x",
                root: None,
                template: Some("worktrees/{repo}"),
            },
        );
        assert!(bad_template.is_err());
        assert_eq!(store.teams.len(), 1);
    }

    #[test]
    fn teams_list_with_their_root_and_the_active_one() {
        let mut store = Memory::default();
        create(&mut store, "tekus").unwrap();
        create_team(
            &mut store,
            CreateTeam {
                name: "personal",
                root: Some(Path::new("D:/personal")),
                template: None,
            },
        )
        .unwrap();
        let teams = list_teams(&store).unwrap();
        assert_eq!(teams.len(), 2);
        assert_eq!(teams[0].name.as_str(), "personal");
        assert_eq!(teams[0].root, PathBuf::from("D:/personal"));
        assert!(!teams[0].active && teams[1].active);
    }

    #[test]
    fn switching_needs_a_known_team() {
        let mut store = Memory::default();
        create(&mut store, "tekus").unwrap();
        create(&mut store, "personal").unwrap();
        let switched = switch_team(&mut store, "personal").unwrap();
        assert!(switched.active);
        assert_eq!(
            store.active.as_ref().map(TeamName::as_str),
            Some("personal")
        );
        assert!(switch_team(&mut store, "nope").is_err());
        assert_eq!(
            store.active.as_ref().map(TeamName::as_str),
            Some("personal")
        );
    }
}
