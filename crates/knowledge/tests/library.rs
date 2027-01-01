use std::fs;
use std::path::PathBuf;

use knowledge::{Commit, Facts, Found, Library};
use pipelines::State;

struct Team(PathBuf);

impl Team {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("argus-knowledge-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }

    fn library(&self) -> Library {
        Library::open(&self.0, &["app".into()])
    }
}

impl Drop for Team {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn state(id: &str, instruction: &str, status: &str) -> State {
    let plan = "Intro\n# Spec\nSum tips.\n# Plan\nFix it.\n# Tasks\n- [ ] T001 test\n# Decisions\n- Divide by 100.";
    let implement = "Done.\n# Tasks\n- [x] T001 test\n# Decisions\n- Kept rounding.\n\n<pull-request>\nTitle: fix: add the tip\nAdds it.\n</pull-request>";
    let record = |stage: &str| serde_json::json!({"stage": stage, "run": format!("{id}-{stage}"), "ok": true, "summary": "x", "at": 1_798_732_718_953_u64});
    serde_json::from_value(serde_json::json!({
        "id": id, "pipeline": "generic", "instruction": instruction, "next": 3, "status": status, "reason": null,
        "vars": {
            "plan.output": plan, "plan.title": instruction, "plan.pr": plan,
            "implement.output": implement, "implement.title": "fix: add the tip", "implement.pr": "Adds it.",
            "review.output": "No findings.", "review.title": "x", "review.pr": "No findings.",
            "checks": "3 passed", "pr_url": "https://github.com/a/app/pull/10",
        },
        "history": [record("plan"), record("implement"), record("review")],
        "decisions": [
            {"stage": "plan", "feedback": "Use floats\nplease", "at": 1_798_732_718_953_u64},
            {"stage": "plan", "feedback": null, "at": 1_798_732_718_953_u64},
        ],
    }))
    .unwrap()
}

fn facts(task: &str, file: &str) -> Facts {
    Facts {
        task: Some(task.into()),
        repo: Some("app".into()),
        branch: Some(format!("fix/{task}")),
        commits: vec![Commit {
            id: "abcdef0123456789".into(),
            title: "fix: add the tip".into(),
        }],
        files: vec![file.into()],
    }
}

#[test]
fn a_run_leaves_its_documents_and_edits_by_people_stay() {
    let team = Team::new("record");
    let run = state("p1", "La propina no suma", "done");
    let work = knowledge::record(&team.0, &run, facts("BILL-1", "src/tip.py")).unwrap();
    assert_eq!(work.title, "fix: add the tip");
    let names: Vec<&str> = work.documents().map(|(name, _)| name).collect();
    assert_eq!(names, knowledge::DOCUMENTS);
    let spec = team.read("docs/BILL-1/p1/spec.md");
    assert!(spec.contains("> La propina no suma") && spec.contains("Sum tips."));
    assert!(!spec.contains("Fix it."));
    assert!(team.read("docs/BILL-1/p1/tasks.md").contains("[x] T001"));
    let decisions = team.read("docs/BILL-1/p1/decisions.md");
    for text in [
        "sent plan back",
        "> Use floats\n> please",
        "approved plan",
        "Divide by 100",
        "Kept rounding",
    ] {
        assert!(decisions.contains(text), "{text}: {decisions}");
    }
    let result = team.read("docs/BILL-1/p1/result.md");
    for text in [
        "pull/10",
        "abcdef0123",
        "3 passed",
        "`src/tip.py`",
        "Adds it.",
        "No findings.",
    ] {
        assert!(result.contains(text), "{text}: {result}");
    }

    team.write("docs/BILL-1/p1/spec.md", "# Mine\n");
    let again = knowledge::record(&team.0, &run, Facts::default()).unwrap();
    assert_eq!(team.read("docs/BILL-1/p1/spec.md"), "# Mine\n");
    assert_eq!(again.commits, work.commits);
    assert_eq!(again.files, work.files);
    assert_eq!(again.task.as_deref(), Some("BILL-1"));
    assert_eq!(knowledge::works(&team.0), [again]);
}

#[test]
fn earlier_work_is_found_by_words_files_and_ids() {
    let team = Team::new("find");
    let tips = state("p1", "La propina no suma en la página", "done");
    knowledge::record(&team.0, &tips, facts("BILL-1", "src/tip.py")).unwrap();
    let mut dice = state("p2", "Roll the dice in the terminal", "done");
    dice.vars.clear();
    knowledge::record(&team.0, &dice, facts("DICE-1", "dice/roll.py")).unwrap();
    let mut both = state("p3", "Round the amount", "waiting");
    both.vars.clear();
    knowledge::record(&team.0, &both, facts("BILL-2", "src/tip.py")).unwrap();
    team.write("rules/git.md", "# Git rules\nShort titles.");
    team.write(
        "docs/architecture.md",
        "# How the bill works\nA server and a page.",
    );
    team.write("docs/templates/format.md", "# Spec\nOurs");
    team.write("repositories/app/README.md", "# App\nSplits a bill.");
    team.write("secrets/key.md", "# Key\ntopsecret");

    let library = team.library();
    let pages: Vec<&str> = library.pages.iter().map(|p| p.path.as_str()).collect();
    assert_eq!(
        pages,
        [
            "rules/git.md",
            "docs/architecture.md",
            "repositories/app/README.md"
        ]
    );
    let first = |query: &str| match library.search(query).first() {
        Some(Found::Work(work)) => work.id.clone(),
        Some(Found::Page(page)) => page.path.clone(),
        None => String::new(),
    };
    assert_eq!(first("PAGINA propina"), "p1");
    assert_eq!(first("dice/roll.py"), "p2");
    assert_eq!(first("BILL-2"), "p3");
    assert_eq!(first("how the bill works"), "docs/architecture.md");
    assert_eq!(first("topsecret"), "");
    assert_eq!(library.search("src\\tip.py").len(), 2);
    let related: Vec<&str> = library
        .related(library.work("p1").unwrap())
        .iter()
        .map(|work| work.id.as_str())
        .collect();
    assert_eq!(related, ["p3"]);
    let route = library.find("propina");
    for text in [
        "BILL-1",
        "docs/BILL-1/p1/plan.md",
        "pull/10",
        "abcdef0123",
        "src/tip.py",
        "Round the amount (BILL-2)",
    ] {
        assert!(route.contains(text), "{text}: {route}");
    }
    assert!(
        library
            .read("docs/BILL-1/p1/plan.md")
            .unwrap()
            .contains("Fix it.")
    );
    for hidden in [
        "secrets/key.md",
        "docs/../secrets/key.md",
        "docs/BILL-1/p1/work.json",
    ] {
        assert!(library.read(hidden).is_err(), "{hidden}");
    }
    assert!(knowledge::format(&team.0).contains("Ours"));
}
