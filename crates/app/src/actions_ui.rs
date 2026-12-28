use std::path::PathBuf;

use crate::App;
use crate::panel::{Ask, Entry, Panel, Pick};
use crate::remotes::Job;
use crate::trace::ActionRun;

const OUTPUT_ROWS: usize = 12;

impl App {
    fn team_root(&self) -> Result<PathBuf, String> {
        match self.teams.as_ref().map(|teams| teams.active_team()) {
            Some(Ok((root, _))) => Ok(root),
            Some(Err(e)) => Err(format!("{e:#}")),
            None => Err("No team is active: actions belong to a team".into()),
        }
    }

    pub(crate) fn action_catalog(
        &self,
    ) -> Result<(PathBuf, Vec<actions::Action>, Vec<String>), String> {
        let root = self.team_root()?;
        let team = match self.teams.as_ref().map(|teams| teams.active_name()) {
            Some(Ok(name)) => name.to_string(),
            Some(Err(e)) => return Err(format!("{e:#}")),
            None => return Err("No team is active".into()),
        };
        let home = self
            .team_env
            .as_ref()
            .map(|env| env.home.clone())
            .ok_or("teams are unavailable")?;
        let (found, errors) = crate::builtins::catalog(&root, &home, &team);
        Ok((root, found, errors))
    }

    fn find_action(&self, name: &str) -> Result<(PathBuf, actions::Action), String> {
        let (root, found, errors) = self.action_catalog()?;
        match found.into_iter().find(|a| a.name == name) {
            Some(action) => Ok((root, action)),
            None => Err(errors
                .into_iter()
                .find(|e| e.contains(&format!("{name}.toml")))
                .unwrap_or_else(|| format!("no action named {name:?}"))),
        }
    }

    pub(crate) fn open_actions_panel(&mut self) {
        let mut panel = Panel::new("Actions", "");
        match self.action_catalog() {
            Ok((root, found, errors)) => {
                panel.empty = format!(
                    "No actions yet: add <name>.toml and its script to {}",
                    actions::actions_dir(&root).display()
                );
                panel.entries = found
                    .into_iter()
                    .map(|action| {
                        let inputs: Vec<&str> =
                            action.inputs.iter().map(|i| i.name.as_str()).collect();
                        Entry {
                            label: format!(
                                " {:<18} {:<16} {}",
                                action.name,
                                inputs.join(" "),
                                action.description
                            ),
                            search: format!("{} {}", action.name, action.description),
                            pick: Pick::Action(action.name),
                        }
                    })
                    .collect();
                if let Some(error) = errors.first() {
                    panel.error = Some(format!("invalid action: {error}"));
                }
            }
            Err(error) => panel.empty = error,
        }
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn pick_action(&mut self, name: &str) {
        self.next_action_input(name.to_string(), Vec::new());
    }

    pub(crate) fn submit_action_input(
        &mut self,
        name: String,
        mut values: Vec<(String, String)>,
        text: String,
    ) {
        let action = match self.find_action(&name) {
            Ok((_, action)) => action,
            Err(error) => return self.panel_error(error),
        };
        let Some(input) = action.inputs.get(values.len()) else {
            return self.run_action_job(name, values);
        };
        if text.is_empty() && input.required && input.default.is_none() {
            return self.panel_error(format!("{} is required", input.name));
        }
        if !text.is_empty() {
            values.push((input.name.clone(), text));
        } else {
            values.push((input.name.clone(), String::new()));
        }
        self.next_action_input(name, values);
    }

    fn next_action_input(&mut self, name: String, values: Vec<(String, String)>) {
        let action = match self.find_action(&name) {
            Ok((_, action)) => action,
            Err(error) => return self.panel_error(error),
        };
        match action.inputs.get(values.len()) {
            Some(input) => {
                let mut hint = format!("{}: {}", input.name, input.description);
                if let Some(default) = &input.default {
                    hint.push_str(&format!(" (Enter keeps {default})"));
                } else if !input.required {
                    hint.push_str(" (optional; Enter skips)");
                }
                self.panel = Some(Panel::prompt(
                    "Input",
                    Ask::ActionInput(name, values),
                    hint,
                    false,
                ));
                self.pacer.mark_dirty();
            }
            None => self.run_action_job(name, values),
        }
    }

    fn run_action_job(&mut self, name: String, values: Vec<(String, String)>) {
        let (root, action) = match self.find_action(&name) {
            Ok(found) => found,
            Err(error) => return self.panel_error(error),
        };
        let mut panel = Panel::new("Action", "");
        panel.note = Some(format!("running {name}…"));
        self.panel = Some(panel);
        let given = values.into_iter().filter(|(_, v)| !v.is_empty()).collect();
        self.spawn_job(move |_, _| {
            let result =
                crate::trace::run_action(&root, &action, &given, &llm::Cancel::default(), None)
                    .map_err(|e| format!("{e:#}"));
            Job::Action(name, result)
        });
    }

    pub(crate) fn action_done(&mut self, name: &str, result: Result<ActionRun, String>) {
        let Some(panel) = &mut self.panel else {
            return;
        };
        match result {
            Ok(run) => {
                let lines: Vec<&str> = run.output.lines().collect();
                panel.entries = lines[lines.len().saturating_sub(OUTPUT_ROWS)..]
                    .iter()
                    .map(|line| Entry {
                        label: format!(" {line}"),
                        search: line.to_string(),
                        pick: Pick::Run(run.run.clone()),
                    })
                    .collect();
                let mark = if run.ok { "✓" } else { "✗" };
                let verdict = if run.ok { "passed" } else { "failed" };
                let text = format!("{mark} {name} {verdict} · run {} · Enter opens it", run.run);
                if run.ok {
                    panel.note = Some(text);
                } else {
                    panel.note = None;
                    panel.error = Some(text);
                }
            }
            Err(error) => {
                panel.note = None;
                panel.error = Some(error);
            }
        }
    }
}
