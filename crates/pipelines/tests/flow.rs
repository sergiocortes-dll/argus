use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use pipelines::{Call, Executor, RunStore, Stage, Status, StepResult};

#[derive(Default)]
struct Fake {
    prompts: Vec<(String, String, Option<PathBuf>)>,
    fail: Option<&'static str>,
    verify: Option<bool>,
    failing_checks: u32,
    title_only_after: Option<usize>,
    commits: Vec<&'static str>,
    delivered: Vec<BTreeMap<String, String>>,
    lead: Vec<String>,
    hires: bool,
    calls: Vec<(String, Option<String>, Option<String>)>,
    verdicts: Vec<&'static str>,
    delivered_before: Vec<&'static str>,
    replies: Vec<&'static str>,
    untouched: bool,
}

impl Executor for Fake {
    fn recent_commits(&self, _: &Path) -> Vec<String> {
        self.commits.iter().map(|c| c.to_string()).collect()
    }

    fn branch_commits(&self, _: &Path) -> Vec<String> {
        self.delivered_before
            .iter()
            .map(|c| c.to_string())
            .collect()
    }

    fn changed(&self, _: &Path) -> bool {
        !self.untouched
    }

    fn employees(&self) -> String {
        "implementer:\n- ana: Rust".into()
    }

    fn agent(&mut self, call: Call) -> StepResult {
        let Call {
            stage,
            prompt,
            cwd,
            parent,
            ..
        } = call;
        if stage.name == "lead" {
            self.lead.push(prompt.to_string());
            let hires = std::mem::take(&mut self.hires);
            return StepResult {
                ok: true,
                output: "the usual".into(),
                set: BTreeMap::from([("employee.implementer".into(), "ana".into())]),
                ask: hires.then(|| "Approve the new employee ana".into()),
                ..StepResult::default()
            };
        }
        self.calls.push((
            stage.name.clone(),
            call.employee.map(str::to_string),
            call.resume.map(str::to_string),
        ));
        self.prompts.push((
            stage.name.clone(),
            prompt.to_string(),
            cwd.map(Path::to_path_buf),
        ));
        if stage.is_review() {
            let verdict = match self.verdicts.is_empty() {
                true => "Verdict: pass",
                false => self.verdicts.remove(0),
            };
            return StepResult {
                ok: self.fail != Some(stage.name.as_str()),
                output: format!("{} report #{}\n{verdict}", stage.name, self.prompts.len()),
                run: Some(format!("{parent}-{}", self.prompts.len())),
                session: Some(format!("s{}", self.prompts.len())),
                ..StepResult::default()
            };
        }
        let text = match self.title_only_after {
            Some(limit) if self.prompts.len() > limit => "",
            _ => "\n\nAdds login",
        };
        let replies = match prompt.contains("<replies>") && !self.replies.is_empty() {
            true => format!("\n<replies>\n{}\n</replies>", self.replies.remove(0)),
            false => String::new(),
        };
        StepResult {
            ok: self.fail != Some(stage.name.as_str()),
            output: format!(
                "{} output #{}\n<pull-request>\nTitle: Add the login #{}{text}\n</pull-request>{replies}",
                stage.name,
                self.prompts.len(),
                self.prompts.len()
            ),
            run: Some(format!("{parent}-{}", self.prompts.len())),
            session: Some(format!("s{}", self.prompts.len())),
            ..StepResult::default()
        }
    }

    fn action(
        &mut self,
        _: &Stage,
        action: &str,
        inputs: &BTreeMap<String, String>,
        _: &str,
    ) -> Option<StepResult> {
        if action == "checks.run" && self.failing_checks > 0 {
            self.failing_checks -= 1;
            return Some(StepResult {
                output: "FAIL: test_totals".into(),
                ..StepResult::default()
            });
        }
        if action == "checks.run" {
            return self.verify.map(|ok| StepResult {
                ok,
                output: "Ran 50 tests".into(),
                set: BTreeMap::from([("checks".into(), "2 passed".into())]),
                ..StepResult::default()
            });
        }
        if action == "deliver" {
            self.delivered.push(inputs.clone());
            return Some(StepResult {
                ok: self.fail != Some("deliver"),
                ..StepResult::default()
            });
        }
        (action == "worktree.new").then(|| StepResult {
            ok: true,
            output: format!("made {}", inputs["task"]),
            set: BTreeMap::from([("worktree".to_string(), format!("/w/{}", inputs["task"]))]),
            ..StepResult::default()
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
    let (mut state, _claim) =
        pipelines::start(&store, &pipeline, &root, "add login", &given).unwrap();
    let mut exec = Fake::default();

    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Waiting);
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "plan");
    assert_eq!(exec.prompts[0].2.as_deref(), Some(Path::new("/w/TSK-1")));
    assert!(exec.prompts[0].1.contains("add login"));
    let plan = root.join("tasks/TSK-1/plan-api.md");
    assert!(
        fs::read_to_string(&plan)
            .unwrap()
            .starts_with("plan output #1\n")
    );
    assert!(pipelines::approve(&mut store.load(&state.id).unwrap()).is_ok());

    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Waiting);
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "review-quality");
    assert!(exec.prompts[1].1.contains("plan output #1"));
    let skipped = state.history.iter().find(|r| r.stage == "verify").unwrap();
    assert!(skipped.summary.contains("skipped"));

    pipelines::reject(&mut state, &pipeline, Some("tests are missing")).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(exec.prompts[4].0, "implement");
    assert!(exec.prompts[4].1.contains("review-task report #3"));
    assert!(
        exec.prompts[5]
            .1
            .contains("afterwards, if anything: tests are missing")
    );
    assert!(!exec.prompts[6].1.contains("tests are missing"));
    assert!(exec.prompts[4].1.contains("tests are missing"));
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "review-quality");
    assert!(!state.vars.contains_key("feedback"));

    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Done);
    assert_eq!(store.load(&state.id).unwrap(), state);
    assert_eq!(store.list().len(), 1);
    assert!(pipelines::approve(&mut state).is_err());

    assert!(pipelines::reopen(&mut state, &pipeline, "  ", false).is_err());
    assert_eq!(
        pipelines::reopen(&mut state, &pipeline, "[5] ana: rename x", false).unwrap(),
        "implement"
    );
    assert!(pipelines::reopen(&mut state, &pipeline, "again", false).is_err());
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    let last = exec
        .prompts
        .iter()
        .rev()
        .find(|p| p.0 == "implement")
        .unwrap();
    assert!(last.1.contains("[5] ana: rename x"));
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "review-quality");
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

    let (mut state, _claim) =
        pipelines::start(&store, &pipeline, &root, "fix bug", &given).unwrap();
    let mut exec = Fake {
        fail: Some("plan"),
        ..Fake::default()
    };
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Failed);
    assert_eq!(state.reason.as_deref(), Some("plan failed"));

    let (mut state, _claim) =
        pipelines::start(&store, &pipeline, &root, "fix bug", &given).unwrap();
    let mut exec = Fake::default();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::reject(&mut state, &pipeline, None).unwrap();
    assert_eq!(state.status, Status::Rejected);
    assert!(store.load("../escape").is_err());
    fs::remove_dir_all(&root).unwrap();
}

type Started = (
    PathBuf,
    pipelines::Pipeline,
    RunStore,
    (pipelines::State, pipelines::Claim),
);

fn generic(name: &str) -> Started {
    let root = team(name);
    let (_, text) = pipelines::TEMPLATES
        .iter()
        .find(|(n, _)| *n == "generic")
        .unwrap();
    fs::create_dir_all(pipelines::pipelines_dir(&root)).unwrap();
    fs::write(pipelines::pipelines_dir(&root).join("generic.toml"), text).unwrap();
    let pipeline = pipelines::find(&root, "generic").unwrap();
    let store = RunStore::new(&root);
    let given = BTreeMap::from([("workdir".to_string(), root.to_string_lossy().into_owned())]);
    let state = pipelines::start(&store, &pipeline, &root, "fix bug", &given).unwrap();
    (root, pipeline, store, state)
}

#[test]
fn a_failed_delivery_is_retried_alone_and_reports_the_checks() {
    let (root, pipeline, store, (mut state, _claim)) = generic("retry");
    let mut exec = Fake {
        fail: Some("deliver"),
        verify: Some(true),
        ..Fake::default()
    };
    assert!(pipelines::retry(&mut state, &pipeline).is_err());
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    let review = &exec.prompts[2].1;
    assert!(review.contains("Result: 2 passed"));
    assert!(review.contains("Ran 50 tests"));

    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Failed);
    let prompts = exec.prompts.len();

    exec.fail = None;
    assert_eq!(pipelines::retry(&mut state, &pipeline).unwrap(), "deliver");
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Done);
    assert_eq!(state.reason, None);
    assert_eq!(exec.prompts.len(), prompts);
    assert_eq!(exec.delivered.len(), 2);
    assert_eq!(
        exec.delivered[1]["body"].trim(),
        "Adds login\n\nChecks: 2 passed"
    );
    assert_eq!(exec.delivered[1]["title"], "Add the login #2");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_fix_that_only_writes_a_title_keeps_the_description() {
    let (root, pipeline, store, (mut state, _claim)) = generic("title-only");
    let mut exec = Fake {
        verify: Some(true),
        failing_checks: 1,
        title_only_after: Some(2),
        commits: vec!["feat: add {x}", "fix: y"],
        ..Fake::default()
    };
    for _ in 0..2 {
        pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
        pipelines::approve(&mut state).unwrap();
    }
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(exec.delivered[0]["title"], "Add the login #3");
    assert!(!exec.prompts[0].1.contains("fix: y"));
    for attempt in &exec.prompts[1..3] {
        assert!(attempt.1.contains(":\n- feat: add {x}\n- fix: y"));
    }
    assert!(!state.vars.contains_key("recent_commits"));
    assert!(exec.delivered[0]["body"].starts_with("Adds login\n"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_retried_gated_stage_keeps_its_feedback() {
    let (root, pipeline, store, (mut state, _claim)) = generic("retry-feedback");
    let mut exec = Fake::default();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::reject(&mut state, &pipeline, Some("name the files")).unwrap();
    exec.fail = Some("plan");
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Failed);
    exec.fail = None;
    assert_eq!(pipelines::retry(&mut state, &pipeline).unwrap(), "plan");
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert!(exec.prompts.last().unwrap().1.contains("name the files"));
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "plan");

    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert!(exec.delivered[0]["body"].ends_with("Checks: \n\n"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_run_stopped_before_any_stage_retries_where_it_was() {
    let (root, pipeline, _, (mut state, _claim)) = generic("retry-start");
    state.status = Status::Failed;
    state.reason = Some("the git provider is not ready".into());
    assert_eq!(pipelines::retry(&mut state, &pipeline).unwrap(), "lead");
    assert_eq!(state.next, 0);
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

#[test]
fn a_run_whose_argus_died_is_retried_from_the_stage_it_was_on() {
    let (root, pipeline, store, (mut state, claim)) = generic("interrupted");
    let mut exec = Fake::default();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::reject(&mut state, &pipeline, Some("name the files")).unwrap();
    store.save(&state).unwrap();
    assert_eq!(store.load(&state.id).unwrap().status, Status::Running);
    assert_eq!(store.list()[0].status, Status::Running);
    let busy = store.take(&state.id).unwrap_err();
    assert!(busy.to_string().contains("being worked on"));

    drop(claim);
    let seen = store.load(&state.id).unwrap();
    assert_eq!(seen.status, Status::Failed);
    assert!(seen.reason.unwrap().contains("interrupted"));
    let (mut state, _claim) = store.take(&state.id).unwrap();
    assert_eq!(state.status, Status::Failed);
    assert_eq!(pipelines::retry(&mut state, &pipeline).unwrap(), "plan");
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert!(exec.prompts.last().unwrap().1.contains("name the files"));
    assert_eq!(state.status, Status::Waiting);

    state.status = Status::Failed;
    state.next = pipeline.stages.len();
    assert_eq!(pipelines::retry(&mut state, &pipeline).unwrap(), "the end");
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Done);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_failed_check_goes_back_to_the_agent_with_its_output() {
    let (root, pipeline, store, (mut state, _claim)) = generic("check-back");
    let mut exec = Fake {
        verify: Some(true),
        failing_checks: 1,
        ..Fake::default()
    };
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "review-quality");
    let stages: Vec<&str> = exec.prompts.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(
        stages,
        [
            "plan",
            "implement",
            "implement",
            "review-task",
            "review-quality"
        ]
    );
    assert!(!exec.prompts[1].1.contains("test_totals"));
    assert!(
        exec.prompts[2]
            .1
            .contains("verify failed:\nFAIL: test_totals")
    );
    assert!(!exec.prompts[3].1.contains("test_totals"));
    assert_eq!(state.vars["verify.result"], "passed");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_check_that_keeps_failing_stops_and_can_be_retried() {
    let (root, pipeline, store, (mut state, claim)) = generic("check-stop");
    let mut exec = Fake {
        verify: Some(true),
        failing_checks: 4,
        ..Fake::default()
    };
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Failed);
    assert_eq!(state.reason.as_deref(), Some("verify failed"));
    assert_eq!(exec.prompts.len(), 4);

    assert_eq!(pipelines::retry(&mut state, &pipeline).unwrap(), "verify");
    exec.fail = Some("implement");
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.reason.as_deref(), Some("implement failed"));
    assert_eq!(
        pipelines::retry(&mut state, &pipeline).unwrap(),
        "implement"
    );

    state.history.pop();
    state.next = 2;
    store.save(&state).unwrap();
    drop(claim);
    let (mut state, _claim) = store.take(&state.id).unwrap();
    assert_eq!(
        pipelines::retry(&mut state, &pipeline).unwrap(),
        "implement"
    );
    exec.fail = None;
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert!(
        exec.prompts
            .iter()
            .rev()
            .nth(2)
            .unwrap()
            .1
            .contains("test_totals")
    );
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "review-quality");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn one_implementer_plans_and_builds_and_reviewers_start_clean() {
    let (root, pipeline, store, (mut state, _claim)) = generic("team");
    let mut exec = Fake {
        hires: true,
        ..Fake::default()
    };
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert!(exec.lead[0].contains("- ana: Rust"));
    assert_eq!(
        state.gate(&pipeline).as_deref(),
        Some("Approve the new employee ana")
    );
    pipelines::reject(&mut state, &pipeline, Some("use the one we have")).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert!(exec.lead[1].contains("use the one we have"));
    assert!(!exec.prompts[0].1.contains("use the one we have"));
    assert_eq!(state.gate(&pipeline).as_deref(), Some("Approve the plan"));
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    let call = |stage: &str, employee: Option<&str>, resume: Option<&str>| {
        (
            stage.to_string(),
            employee.map(str::to_string),
            resume.map(str::to_string),
        )
    };
    assert_eq!(
        exec.calls,
        [
            call("plan", Some("ana"), None),
            call("implement", Some("ana"), Some("s1")),
            call("review-task", None, None),
            call("review-quality", None, None),
        ]
    );
    let quality = &exec.prompts[3].1;
    for hidden in ["fix bug", "plan output", "review-task report"] {
        assert!(!quality.contains(hidden), "{hidden}");
    }
    assert!(exec.prompts[2].1.contains("fix bug"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn findings_of_any_reviewer_go_back_and_both_review_again() {
    let (root, pipeline, store, (mut state, _claim)) = generic("findings");
    let mut exec = Fake {
        verdicts: vec!["Verdict: pass", "**Verdict: fix**"],
        ..Fake::default()
    };
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    let stages: Vec<&str> = exec.prompts.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(
        stages[3..],
        [
            "review-quality",
            "implement",
            "review-task",
            "review-quality"
        ]
    );
    assert!(exec.prompts[4].1.contains("review-quality report #4"));
    assert_eq!(exec.calls[4].2.as_deref(), Some("s2"));
    assert!(exec.calls[5..].iter().all(|call| call.2.is_none()));
    assert_eq!(
        state.gate(&pipeline).as_deref(),
        Some("Approve the result before it is committed and delivered")
    );
    assert_eq!(state.findings, None);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn reviews_that_never_agree_are_left_to_the_person() {
    let (root, pipeline, store, (mut state, _claim)) = generic("no-agreement");
    let mut exec = Fake {
        verdicts: vec![
            "Verdict: fix",
            "Verdict: pass",
            "Verdict: fix",
            "Verdict: pass",
            "Verdict: fix",
            "I am not sure",
        ],
        ..Fake::default()
    };
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Waiting);
    let gate = state.gate(&pipeline).unwrap();
    assert!(
        gate.ends_with("(review-task still asks for changes; review-quality gave no verdict)"),
        "{gate}"
    );
    assert_eq!(exec.prompts.len(), 10);
    pipelines::approve(&mut state).unwrap();
    assert_eq!(state.gate(&pipeline), None);
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(state.status, Status::Done);
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_branch_with_a_pull_request_gets_a_text_for_all_of_it() {
    let (root, pipeline, store, (mut state, _claim)) = generic("branch");
    let mut exec = Fake {
        delivered_before: vec!["feat: add tips", "fix: round"],
        ..Fake::default()
    };
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    let prompt = &exec.prompts[1].1;
    assert!(prompt.contains("<whole-branch>"));
    assert!(prompt.contains("feat: add tips\n\n---\nfix: round"));
    pipelines::approve(&mut state).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!(exec.delivered[0]["pr_title"], "");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn comments_are_answered_and_delivered_without_a_person() {
    let (root, pipeline, store, (mut state, _claim)) = generic("attend");
    let mut exec = Fake {
        verdicts: vec![
            "Verdict: pass",
            "Verdict: pass",
            "Verdict: fix",
            "Verdict: pass",
        ],
        replies: vec!["5: fixed: renamed", "5: fixed: renamed it everywhere"],
        ..Fake::default()
    };
    for _ in 0..2 {
        pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
        pipelines::approve(&mut state).unwrap();
    }
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!((state.status, exec.delivered.len()), (Status::Done, 1));
    let before = exec.prompts.len();
    pipelines::reopen(&mut state, &pipeline, "[5] ana: rename x", true).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!((state.status, exec.delivered.len()), (Status::Done, 2));
    assert!(state.comments.is_none() && !state.unattended);
    let prompts = &exec.prompts[before..];
    let stages: Vec<&str> = prompts.iter().map(|p| p.0.as_str()).collect();
    let round = ["implement", "review-task", "review-quality"];
    assert_eq!(stages, [round, round].concat());
    assert!(prompts[0].1.contains("[5] ana: rename x"));
    assert!(prompts[1].1.contains("rename x") && prompts[1].1.contains("5: fixed: renamed"));
    assert!(!prompts[2].1.contains("rename x"));
    assert_eq!(pipelines::replies(&state)[0].text, "renamed it everywhere");
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_question_waits_for_the_person_and_a_refusal_changes_nothing() {
    let (root, pipeline, store, (mut state, _claim)) = generic("question");
    let mut exec = Fake {
        replies: vec![
            "5: question: also add roles?",
            "5: declined: roles are not part of this",
            "6: question: and teams?",
            "6: question: and teams?",
        ],
        ..Fake::default()
    };
    for _ in 0..2 {
        pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
        pipelines::approve(&mut state).unwrap();
    }
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::reopen(&mut state, &pipeline, "[5] ana: add roles", true).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert!(
        state
            .gate(&pipeline)
            .unwrap()
            .contains("only you can decide")
    );
    assert_eq!(state.waiting_on(&pipeline).unwrap().name, "implement");
    pipelines::reject(&mut state, &pipeline, Some("no roles")).unwrap();
    exec.untouched = true;
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!((state.status, exec.delivered.len()), (Status::Done, 1));
    assert!(exec.prompts.last().unwrap().1.contains("no roles"));

    pipelines::reopen(&mut state, &pipeline, "[6] ana: add teams", true).unwrap();
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    pipelines::approve(&mut state).unwrap();
    exec.untouched = false;
    pipelines::advance(&store, &pipeline, &mut state, &mut exec).unwrap();
    assert_eq!((state.status, exec.delivered.len()), (Status::Done, 2));
    fs::remove_dir_all(&root).unwrap();
}
