use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use pipelines::Status;
use runs::Outcome;

use crate::agent_ui::AgentView;
use crate::{App, AppEvent};

const POLL: Duration = Duration::from_millis(300);
const NEXT_STAGE: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq)]
pub(crate) enum FollowMsg {
    Stage(String),
    Entries(Vec<runs::Entry>),
    End(String),
}

pub(crate) struct Follow {
    pub id: u64,
    stop: Arc<AtomicBool>,
}

impl Drop for Follow {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

pub(crate) enum Target {
    Run(String),
    Pipeline(String),
}

struct Watcher {
    runs: runs::RunStore,
    pipelines: pipelines::RunStore,
    root: PathBuf,
    parent: Option<String>,
    run: Option<String>,
    seen: Option<String>,
    offset: u64,
    idle_since: Instant,
}

impl Watcher {
    fn new(root: &Path, target: Target) -> Self {
        let runs = runs::RunStore::new(root);
        let (parent, run) = match target {
            Target::Run(id) => (runs.summary(&id).ok().and_then(|s| s.parent), Some(id)),
            Target::Pipeline(id) => (Some(id), None),
        };
        Self {
            runs,
            pipelines: pipelines::RunStore::new(root),
            root: root.to_path_buf(),
            parent,
            run,
            seen: None,
            offset: 0,
            idle_since: Instant::now(),
        }
    }

    fn step(&mut self) -> Vec<FollowMsg> {
        let Some(run) = self.run.clone() else {
            return self.next_stage();
        };
        let live = self
            .runs
            .summary(&run)
            .is_ok_and(|s| s.outcome == Outcome::Running);
        let mut out = Vec::new();
        match self.runs.events_from(&run, self.offset) {
            Ok((entries, offset)) => {
                self.offset = offset;
                if !entries.is_empty() {
                    out.push(FollowMsg::Entries(entries));
                }
            }
            Err(error) => {
                out.push(FollowMsg::End(format!("{error:#}")));
                return out;
            }
        }
        if !live {
            self.seen = self.run.take();
            self.idle_since = Instant::now();
        }
        out
    }

    fn next_stage(&mut self) -> Vec<FollowMsg> {
        let state = self
            .parent
            .as_deref()
            .and_then(|parent| self.pipelines.load(parent).ok());
        let Some(state) = state else {
            return vec![FollowMsg::End("the run ended".into())];
        };
        let newest = self
            .runs
            .list()
            .into_iter()
            .find(|run| run.parent.as_deref() == Some(&state.id));
        if let Some(run) = newest
            && self.seen.as_deref() != Some(&run.id)
            && (run.outcome == Outcome::Running || self.seen.is_some())
        {
            let stage = pipelines::find(&self.root, &state.pipeline)
                .ok()
                .and_then(|p| p.stages.get(state.next).map(|s| s.name.clone()))
                .unwrap_or_default();
            self.offset = 0;
            self.run = Some(run.id.clone());
            return vec![FollowMsg::Stage(format!("▶ {stage} · run {}", run.id))];
        }
        let end = match state.status {
            Status::Running if self.idle_since.elapsed() < NEXT_STAGE => return Vec::new(),
            Status::Running => "no stage is working; the pipeline may have been interrupted".into(),
            Status::Waiting => {
                let gate = pipelines::find(&self.root, &state.pipeline)
                    .ok()
                    .and_then(|p| state.waiting_on(&p).and_then(|s| s.gate.clone()))
                    .unwrap_or_default();
                format!("waiting for you: {gate} (open Pipelines to decide)")
            }
            status => {
                let status = format!("{status:?}").to_lowercase();
                match &state.reason {
                    Some(reason) => format!("pipeline {status}: {reason}"),
                    None => format!("pipeline {status}"),
                }
            }
        };
        vec![FollowMsg::End(end)]
    }
}

impl App {
    pub(crate) fn follow(&mut self, target: Target) {
        if self.agent.as_ref().is_some_and(AgentView::busy) {
            return self.panel_error("The agent is working: stop it with Esc first".into());
        }
        let Some(Ok((root, _))) = self.teams.as_ref().map(|teams| teams.active_team()) else {
            return self.panel_error("No team is active".into());
        };
        let id = self.next_job;
        self.next_job += 1;
        let stop = Arc::new(AtomicBool::new(false));
        let follow = Follow {
            id,
            stop: stop.clone(),
        };
        let title = match &target {
            Target::Run(run) => format!("run {run} · live"),
            Target::Pipeline(pipeline) => format!("pipeline {pipeline} · live"),
        };
        let proxy = self.proxy.clone();
        let spawned = thread::Builder::new()
            .name("argus-follow".into())
            .spawn(move || {
                let mut watcher = Watcher::new(&root, target);
                while !stop.load(Ordering::Relaxed) {
                    for message in watcher.step() {
                        let end = matches!(message, FollowMsg::End(_));
                        if proxy.send_event(AppEvent::Follow(id, message)).is_err() || end {
                            return;
                        }
                    }
                    thread::sleep(POLL);
                }
            });
        if let Err(error) = spawned {
            return self.panel_error(format!("cannot follow the run: {error}"));
        }
        self.panel = None;
        self.agent = Some(AgentView::following(follow, title));
        self.pacer.mark_dirty();
    }

    pub(crate) fn follow_message(&mut self, id: u64, message: FollowMsg) {
        if let Some(view) = &mut self.agent
            && view.followed(id, message)
        {
            self.pacer.mark_dirty();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use runs::{Event, Role};

    const PIPELINE: &str = "description = 'x'\n[[stages]]\nname = 'plan'\nprompt = 'x'\ngate = 'Approve the plan'\n[[stages]]\nname = 'build'\nprompt = 'y'\n";

    fn save(root: &Path, status: &str, next: usize) {
        let dir = root.join("pipelines/runs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(root.join("pipelines/demo.toml"), PIPELINE).unwrap();
        std::fs::write(
            dir.join("p1.json"),
            format!(
                r#"{{"id":"p1","pipeline":"demo","instruction":"x","vars":{{}},"next":{next},"status":"{status}","reason":null,"history":[]}}"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn follows_each_stage_until_the_gate() {
        let root = std::env::temp_dir().join(format!("argus-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        save(&root, "running", 0);
        let claim = pipelines::RunStore::new(&root).claim("p1").unwrap();
        let store = runs::RunStore::new(&root);
        let mut first = store.start("a", "fake", "C:/x", Some("p1")).unwrap();
        let mut watcher = Watcher::new(&root, Target::Pipeline("p1".into()));

        assert!(
            matches!(&watcher.step()[..], [FollowMsg::Stage(s)] if s.starts_with("▶ plan · run"))
        );
        assert!(matches!(&watcher.step()[..], [FollowMsg::Entries(e)] if e.len() == 1));
        assert!(watcher.step().is_empty());
        first
            .record(Event::Message {
                role: Role::Assistant,
                text: "hi".into(),
            })
            .unwrap();
        assert!(matches!(&watcher.step()[..], [FollowMsg::Entries(e)] if e.len() == 1));
        first.finish(Outcome::Done, "").unwrap();
        assert!(matches!(&watcher.step()[..], [FollowMsg::Entries(e)] if e.len() == 1));
        assert!(watcher.step().is_empty());

        save(&root, "running", 1);
        let second = store.start("b", "fake", "C:/x", Some("p1")).unwrap();
        second.finish(Outcome::Done, "").unwrap();
        assert!(
            matches!(&watcher.step()[..], [FollowMsg::Stage(s)] if s.starts_with("▶ build · run"))
        );
        assert!(matches!(&watcher.step()[..], [FollowMsg::Entries(e)] if e.len() == 2));

        drop(claim);
        assert!(
            matches!(&watcher.step()[..], [FollowMsg::End(end)] if end.contains("interrupted"))
        );
        save(&root, "waiting", 1);
        assert_eq!(
            watcher.step(),
            [FollowMsg::End(
                "waiting for you: Approve the plan (open Pipelines to decide)".into()
            )]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}
