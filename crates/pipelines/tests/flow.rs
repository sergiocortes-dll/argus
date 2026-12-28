use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use pipelines::{Executor, RunStore, Stage, Status, StepResult};

#[derive(Default)]
struct Fake {
    prompts: Vec<(String, String, Option<PathBuf>)>,
    fail: Option<&'static str>,
}

impl Executor for Fake {
    fn agent(
        &mut self,
        stage: &Stage,
        prompt: &str,
        cwd: Option<&Path>,
        parent: &str,
    ) -> StepResult {
        self.prompts.push((
            stage.name.clone(),
            prompt.to_string(),
            cwd.map(Path::to_path_buf),
        ));
        StepResult {
            ok: self.fail != Some(stage.name.as_str()),
            output: format!("{} output #{}", stage.name, self.prompts.len()),
            run: Some(format!("{parent}-{}", self.prompts.len())),
            set: BTreeMap::new(),
        }
    }

    fn action(
        &mut self,
        _: &Stage,
        action: &str,
        inputs: &BTreeMap<String, String>,
        _: &str,
    ) -> Option<StepResult> {
        (action == "worktree.new").then(|| StepResult {
            ok: true,
            output: format!("made {}", inputs["task"]),
            run: None,
            set: BTreeMap::from([("worktree".to_string(), format!("/w/{}", inputs["task"]))]),
        })
    }
}

fn team(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("argus-pipelines-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn tekus_template_runs_with_gates_feedback_and_saves() {
    let root = team("tekus");
    let (_, text) = pipelines::TEMPLATES
        .iter()
        .find(|(n, _)| *n == "tekus")
        .unwrap();
    fs::create_dir_all(pipelines::pipelines_dir(&root)).unwrap();
    fs::write(pipelines::pipelines_dir(&root).join("tekus.toml"), text).unwrap();
    let pipeline = pipelines::find(&root, "tekus").unwrap();
    let store = RunStore::new(&root);
    let given = BTreeMap::from([
        ("task".to_string(), "TSK-1".to_string()),
        ("repo".to_string(), "api".to_string()),
    ]);
    assert!(pipelines::start(&store, &pipeline, &root, "x", &BTreeMap::new()).is_err());
    let mut state = pipelines::start(&store, &pipeline, &root, "add login", &given).unwrap();
    let mut exec = Fake::default();

    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Waiting);
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "plan");
    assert_eq!(exec.prompts[0].2.as_deref(), Some(Path::new("/w/TSK-1")));
    assert!(exec.prompts[0].1.contains("add login"));
    let plan = root.join("tasks/TSK-1/plan-api.md");
    assert_eq!(fs::read_to_string(&plan).unwrap(), "plan output #1\n");
    assert!(pipelines::approve(&mut store.load(&state.id).unwrap()).is_ok());

    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Waiting);
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "review");
    assert!(exec.prompts[1].1.contains("plan output #1"));
    let skipped = state.history.iter().find(|r| r.stage == "verify").unwrap();
    assert!(skipped.summary.contains("skipped"));

    pipelines::reject(&mut state, &pipeline, Some("tests are missing")).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(exec.prompts[3].0, "implement");
    assert!(exec.prompts[3].1.contains("tests are missing"));
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "review");
    assert!(!state.vars.contains_key("feedback"));

    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Done);
    assert_eq!(store.load(&state.id).unwrap(), state);
    assert_eq!(store.list().len(), 1);
    assert!(pipelines::approve(&mut state).is_err());

    assert!(pipelines::reopen(&mut state, &pipeline, "  ").is_err());
    assert_eq!(
        pipelines::reopen(&mut state, &pipeline, "- ana: rename x").unwrap(),
        "implement"
    );
    assert!(pipelines::reopen(&mut state, &pipeline, "again").is_err());
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    let last = exec
        .prompts
        .iter()
        .rev()
        .find(|p| p.0 == "implement")
        .unwrap();
    assert!(last.1.contains("- ana: rename x"));
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "review");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_failed_stage_stops_and_a_bare_reject_ends_the_run() {
    let root = team("generic");
    let (_, text) = pipelines::TEMPLATES
        .iter()
        .find(|(n, _)| *n == "generic")
        .unwrap();
    fs::create_dir_all(pipelines::pipelines_dir(&root)).unwrap();
    fs::write(pipelines::pipelines_dir(&root).join("generic.toml"), text).unwrap();
    let pipeline = pipelines::find(&root, "generic").unwrap();
    let store = RunStore::new(&root);
    let given = BTreeMap::from([("workdir".to_string(), root.to_string_lossy().into_owned())]);

    let mut state = pipelines::start(&store, &pipeline, &root, "fix bug", &given).unwrap();
    let mut exec = Fake {
        fail: Some("plan"),
        ..Fake::default()
    };
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Failed);
    assert_eq!(state.reason.as_deref(), Some("plan failed"));

    let mut state = pipelines::start(&store, &pipeline, &root, "fix bug", &given).unwrap();
    let mut exec = Fake::default();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::reject(&mut state, &pipeline, None).unwrap();
    assert_eq!(state.status, Status::Rejected);
    assert!(store.load("../escape").is_err());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn folder_inputs_must_exist() {
    let root = team("folder");
    let (_, text) = pipelines::TEMPLATES
        .iter()
        .find(|(n, _)| *n == "generic")
        .unwrap();
    fs::create_dir_all(pipelines::pipelines_dir(&root)).unwrap();
    fs::write(pipelines::pipelines_dir(&root).join("generic.toml"), text).unwrap();
    let pipeline = pipelines::find(&root, "generic").unwrap();
    let store = RunStore::new(&root);
    let missing = BTreeMap::from([("workdir".to_string(), "<carpeta".to_string())]);
    let error = pipelines::start(&store, &pipeline, &root, "x", &missing).unwrap_err();
    assert!(format!("{error:#}").contains("is not a folder"));
    let real = BTreeMap::from([("workdir".to_string(), root.to_string_lossy().into_owned())]);
    assert!(pipelines::start(&store, &pipeline, &root, "x", &real).is_ok());
    fs::remove_dir_all(&root).unwrap();
}
