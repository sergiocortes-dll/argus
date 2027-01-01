use std::collections::BTreeMap;
use std::path::PathBuf;

use pipelines::{Claim, Pipeline, State, Status};

use crate::App;
use crate::factory::Screen;
use crate::panel::{Ask, Entry, Panel, Pick};
use crate::remotes::Job;

fn entry(label: String, pick: Pick) -> Entry {
    Entry {
        search: label.clone(),
        label,
        pick,
    }
}

impl App {
    fn pipeline_team(&self) -> Result<(PathBuf, String), String> {
        match self.teams.as_ref().map(|teams| teams.active_team()) {
            Some(Ok((root, team))) => Ok((root, team.name().to_string())),
            Some(Err(e)) => Err(format!("{e:#}")),
            None => Err("No team is active: pipelines belong to a team".into()),
        }
    }

    pub(crate) fn open_pipelines_panel(&mut self) {
        let mut panel = Panel::new("Pipelines", "");
        match self.pipeline_team() {
            Ok((root, _)) => {
                let (found, errors) = pipelines::discover(&root);
                panel.empty =
                    "No pipelines yet: run `argus pipeline init generic` or `argus pipeline init tekus`".into();
                for state in pipelines::RunStore::new(&root).list() {
                    let status = format!("{:?}", state.status).to_lowercase();
                    panel.entries.push(entry(
                        format!(
                            " {:<18} {status:<8} {:<10} {}",
                            state.id, state.pipeline, state.instruction
                        ),
                        Pick::Pipeline(state.id),
                    ));
                }
                for pipeline in found {
                    panel.entries.push(entry(
                        format!(" start {:<12} {}", pipeline.name, pipeline.description),
                        Pick::PipelineStart(pipeline.name),
                    ));
                }
                if let Some(error) = errors.first() {
                    panel.error = Some(format!("invalid pipeline: {error}"));
                }
            }
            Err(error) => panel.empty = error,
        }
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn open_pipeline(&mut self, id: &str) {
        if self.on_page() {
            self.panel = None;
            return self.show_screen(Screen::Run(id.to_owned()));
        }
        let (root, _) = match self.pipeline_team() {
            Ok(found) => found,
            Err(error) => return self.panel_error(error),
        };
        let loaded = pipelines::RunStore::new(&root)
            .load(id)
            .and_then(|state| Ok((pipelines::find(&root, &state.pipeline)?, state)));
        match loaded {
            Ok((pipeline, state)) => self.show_pipeline(&pipeline, &state, None),
            Err(error) => self.panel_error(format!("{error:#}")),
        }
    }

    fn show_pipeline(&mut self, pipeline: &Pipeline, state: &State, note: Option<String>) {
        if self.on_page() {
            self.panel = None;
            return self.show_screen(Screen::Run(state.id.clone()));
        }
        let mut panel = Panel::new("Pipeline", "");
        if state.waiting_on(pipeline).is_some() {
            let gate = state.gate(pipeline).unwrap_or_default();
            panel.entries.push(entry(
                format!(" ✓ approve: {gate}"),
                Pick::PipelineApprove(state.id.clone()),
            ));
            panel.entries.push(entry(
                " ✗ reject, with feedback to redo the work".into(),
                Pick::PipelineReject(state.id.clone()),
            ));
        }
        if state.status == Status::Running {
            panel.entries.push(entry(
                " ▶ watch it work".into(),
                Pick::PipelineWatch(state.id.clone()),
            ));
        }
        if state.status == Status::Failed {
            panel.entries.push(entry(
                " ↻ retry from the stage that stopped".into(),
                Pick::PipelineRetry(state.id.clone()),
            ));
        }
        if let (Status::Done, Some((url, _))) = (state.status, crate::pipeline::delivered_pr(state))
        {
            panel.entries.push(entry(
                format!(" ↻ bring review comments from {url}"),
                Pick::PipelineReview(state.id.clone()),
            ));
        }
        for record in &state.history {
            let mark = if record.ok { '✓' } else { '✗' };
            let label = format!(" {mark} {:<10} {}", record.stage, record.summary);
            let pick = match &record.run {
                Some(run) => Pick::Run(run.clone()),
                None => Pick::Explain(record.summary.clone()),
            };
            panel.entries.push(entry(label, pick));
        }
        let status = format!("{:?}", state.status).to_lowercase();
        let text = note.unwrap_or_else(|| format!("{} · {} · {status}", state.id, state.pipeline));
        match state.status {
            Status::Failed | Status::Rejected => {
                panel.error = Some(format!(
                    "{text}: {}",
                    state.reason.clone().unwrap_or_default()
                ));
            }
            _ => panel.note = Some(text),
        }
        self.panel = Some(panel);
        self.pacer.mark_dirty();
    }

    pub(crate) fn pick_pipeline_start(&mut self, name: &str) {
        self.next_pipeline_input(name.to_string(), Vec::new());
    }

    fn next_pipeline_input(&mut self, name: String, values: Vec<(String, String)>) {
        let (root, _) = match self.pipeline_team() {
            Ok(found) => found,
            Err(error) => return self.panel_error(error),
        };
        let pipeline = match pipelines::find(&root, &name) {
            Ok(pipeline) => pipeline,
            Err(error) => return self.panel_error(format!("{error:#}")),
        };
        let hint = match pipeline.inputs.get(values.len()) {
            Some(input) => {
                let mut hint = format!("{}: {}", input.name, input.description);
                if let Some(default) = &input.default {
                    hint.push_str(&format!(" (Enter keeps {default})"));
                } else if !input.required {
                    hint.push_str(" (optional; Enter skips)");
                }
                hint
            }
            None if values.len() == pipeline.inputs.len() => {
                format!(
                    "What should {} do? One instruction; you approve at each gate",
                    pipeline.name
                )
            }
            None => return,
        };
        self.panel = Some(Panel::prompt(
            "Input",
            Ask::PipelineInput(name, values),
            hint,
            false,
        ));
        self.pacer.mark_dirty();
    }

    pub(crate) fn submit_pipeline_input(
        &mut self,
        name: String,
        mut values: Vec<(String, String)>,
        text: String,
    ) {
        let (root, _) = match self.pipeline_team() {
            Ok(found) => found,
            Err(error) => return self.panel_error(error),
        };
        let pipeline = match pipelines::find(&root, &name) {
            Ok(pipeline) => pipeline,
            Err(error) => return self.panel_error(format!("{error:#}")),
        };
        match pipeline.inputs.get(values.len()) {
            Some(input) => {
                if text.is_empty() && input.required && input.default.is_none() {
                    return self.panel_error(format!("{} is required", input.name));
                }
                values.push((input.name.clone(), text));
                self.next_pipeline_input(name, values);
            }
            None => {
                if text.is_empty() {
                    return self.panel_error("type the instruction and press Enter".into());
                }
                let given = values.into_iter().filter(|(_, v)| !v.is_empty()).collect();
                self.start_pipeline(&name, &text, given);
            }
        }
    }

    pub(crate) fn start_pipeline(
        &mut self,
        name: &str,
        instruction: &str,
        mut given: BTreeMap<String, String>,
    ) {
        let (root, _) = match self.pipeline_team() {
            Ok(found) => found,
            Err(error) => return self.panel_error(error),
        };
        let started = pipelines::find(&root, name).and_then(|pipeline| {
            if let Some(Ok((_, team))) = self.teams.as_ref().map(|t| t.active_team()) {
                crate::pipeline::resolve_folders(&root, &team, &pipeline, &mut given);
            }
            let runs = pipelines::RunStore::new(&root);
            let (state, claim) = pipelines::start(&runs, &pipeline, &root, instruction, &given)?;
            Ok((pipeline, state, claim))
        });
        match started {
            Ok((pipeline, state, claim)) => self.advance_pipeline(pipeline, state, claim),
            Err(error) => self.panel_error(format!("{error:#}")),
        }
    }

    pub(crate) fn approve_pipeline(&mut self, id: &str, feedback: Option<String>) {
        self.decide_pipeline(id, |state, pipeline| match &feedback {
            None => pipelines::approve(state),
            Some(feedback) => pipelines::reject(state, pipeline, Some(feedback)),
        });
    }

    pub(crate) fn retry_pipeline(&mut self, id: &str) {
        self.decide_pipeline(id, |state, pipeline| {
            pipelines::retry(state, pipeline).map(|_| ())
        });
    }

    fn decide_pipeline(
        &mut self,
        id: &str,
        decide: impl FnOnce(&mut State, &Pipeline) -> anyhow::Result<()>,
    ) {
        let (root, _) = match self.pipeline_team() {
            Ok(found) => found,
            Err(error) => return self.panel_error(error),
        };
        let runs = pipelines::RunStore::new(&root);
        let decided = runs.take(id).and_then(|(mut state, claim)| {
            let pipeline = pipelines::find(&root, &state.pipeline)?;
            decide(&mut state, &pipeline)?;
            runs.save(&state)?;
            Ok((pipeline, state, claim))
        });
        match decided {
            Ok((pipeline, state, claim)) => self.advance_pipeline(pipeline, state, claim),
            Err(error) => self.panel_error(format!("{error:#}")),
        }
    }

    pub(crate) fn watch_pull(&mut self, id: &str, on: bool) {
        let done = self.pipeline_team().and_then(|(root, _)| {
            let changed = match on {
                true => pipelines::RunStore::new(&root)
                    .load(id)
                    .and_then(|state| crate::watch::add(&root, &state).map(drop)),
                false => crate::watch::stop(&root, id),
            };
            changed.map_err(|error| format!("{error:#}"))
        });
        if let Err(error) = done {
            self.panel_error(error);
        }
        self.refresh_factory();
        self.pacer.mark_dirty();
    }

    pub(crate) fn review_pipeline(&mut self, id: &str) {
        let (root, team) = match self.pipeline_team() {
            Ok(found) => found,
            Err(error) => return self.panel_error(error),
        };
        let id = id.to_string();
        if let Some(panel) = &mut self.panel {
            panel.note = Some("reading the pull request's review comments…".into());
            panel.error = None;
        }
        self.pacer.mark_dirty();
        self.spawn_job(move |env, _| {
            let runs = pipelines::RunStore::new(&root);
            let result = (|| {
                let (mut state, claim) = runs.take(&id)?;
                let pipeline = pipelines::find(&root, &state.pipeline)?;
                let name = teams_domain::TeamName::new(&team)?;
                let reopened =
                    crate::pipeline::reopen_with_review(env, &name, &pipeline, &mut state)?;
                if reopened.is_none() {
                    anyhow::bail!("the pull request has no open review comments");
                }
                runs.save(&state)?;
                Ok((pipeline, state, claim))
            })()
            .map_err(|e: anyhow::Error| format!("{e:#}"));
            Job::PipelineReopened(Box::new(result))
        });
    }

    pub(crate) fn ask_pipeline_feedback(&mut self, id: &str) {
        self.panel = Some(Panel::prompt(
            "Feedback",
            Ask::PipelineFeedback(id.to_string()),
            "What must change? Empty rejects the run for good".into(),
            false,
        ));
        self.pacer.mark_dirty();
    }

    fn advance_pipeline(&mut self, pipeline: Pipeline, mut state: State, claim: Claim) {
        let (root, team) = match self.pipeline_team() {
            Ok(found) => found,
            Err(error) => return self.panel_error(error),
        };
        if state.status != Status::Running {
            return self.show_pipeline(&pipeline, &state, None);
        }
        let settings = self.settings.clone();
        self.show_pipeline(&pipeline, &state, Some(format!("{} running…", state.id)));
        self.spawn_job(move |env, _| {
            let runs = pipelines::RunStore::new(&root);
            let mut exec = crate::pipeline::Exec {
                settings: &settings,
                env,
                team: &team,
                root: &root,
                interactive: false,
            };
            let result = crate::pipeline::drive(&runs, &pipeline, &mut state, &mut exec, claim)
                .map(|()| (pipeline, state))
                .map_err(|e| format!("{e:#}"));
            Job::Pipeline(Box::new(result))
        });
    }

    pub(crate) fn pipeline_reopened(&mut self, result: Result<(Pipeline, State, Claim), String>) {
        match result {
            Ok((pipeline, state, claim)) => self.advance_pipeline(pipeline, state, claim),
            Err(error) => {
                if let Some(panel) = &mut self.panel {
                    panel.note = None;
                }
                self.panel_error(error)
            }
        }
    }

    pub(crate) fn pipeline_done(&mut self, result: Result<(Pipeline, State), String>) {
        match result {
            Ok((pipeline, state)) => self.show_pipeline(&pipeline, &state, None),
            Err(error) => self.panel_error(error),
        }
    }
}
