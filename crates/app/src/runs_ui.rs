use crate::App;
use crate::agent_ui::AgentView;
use crate::follow::Target;
use crate::panel::{Entry, Panel, Pick};

impl App {
    pub(crate) fn open_runs_panel(&mut self) {
        let mut panel = Panel::new("Runs", "No runs yet: the agent records one per instruction");
        match self.teams.as_ref().map(|teams| teams.active_team()) {
            Some(Ok((root, _))) => {
                panel.entries = runs::RunStore::new(&root)
                    .list()
                    .into_iter()
                    .map(|run| {
                        let outcome = format!("{:?}", run.outcome).to_lowercase();
                        let instruction = run.instruction.lines().next().unwrap_or_default();
                        Entry {
                            label: format!(" {:<17}  {outcome:<11} {instruction}", run.id),
                            search: format!("{} {outcome} {instruction}", run.id),
                            pick: Pick::Run(run.id),
                        }
                    })
                    .collect();
            }
            _ => panel.empty = "No team is active: runs are kept per team".into(),
        }
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn open_run(&mut self, id: &str) {
        if self.agent.as_ref().is_some_and(AgentView::busy) {
            return self.panel_error("The agent is working: stop it with Esc first".into());
        }
        let Some(Ok((root, _))) = self.teams.as_ref().map(|teams| teams.active_team()) else {
            return self.panel_error("No team is active".into());
        };
        let store = runs::RunStore::new(&root);
        if store
            .summary(id)
            .is_ok_and(|run| run.outcome == runs::Outcome::Running)
        {
            return self.follow(Target::Run(id.into()));
        }
        match store.events(id) {
            Ok(entries) => {
                self.panel = None;
                self.agent = Some(AgentView::replay(id, &entries));
                self.pacer.mark_dirty();
            }
            Err(error) => self.panel_error(format!("{error:#}")),
        }
    }
}
