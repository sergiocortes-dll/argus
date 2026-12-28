use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use actions::{discover, find, parse_inputs};
use llm::Cancel;

fn team(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("argus-actions-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("actions")).unwrap();
    root
}

fn script(body_windows: &str, body_unix: &str) -> (&'static str, String) {
    if cfg!(windows) {
        ("greet.ps1", body_windows.to_string())
    } else {
        ("greet.sh", body_unix.to_string())
    }
}

#[test]
fn runs_a_script_with_inputs_as_environment() {
    let root = team("run");
    let (file, body) = script(
        "Write-Output \"hello $env:ARGUS_INPUT_WHO from $(Split-Path -Leaf $env:ARGUS_TEAM_ROOT)\"\nexit 0",
        "echo \"hello $ARGUS_INPUT_WHO from $(basename \"$ARGUS_TEAM_ROOT\")\"",
    );
    fs::write(root.join("actions").join(file), body).unwrap();
    fs::write(
        root.join("actions/greet.toml"),
        format!("description = \"Say hello\"\nrun = \"{file}\"\n[[inputs]]\nname = \"who\"\nrequired = true\n"),
    )
    .unwrap();
    let action = find(&root, "greet").unwrap();
    assert_eq!(action.description, "Say hello");
    let missing = action.run(&root, &BTreeMap::new(), &Cancel::default());
    assert!(
        missing
            .unwrap_err()
            .to_string()
            .contains("needs input \"who\"")
    );
    let inputs = parse_inputs(&["who=world; rm -rf /"]).unwrap();
    let outcome = action.run(&root, &inputs, &Cancel::default()).unwrap();
    assert!(outcome.ok, "{}", outcome.output);
    let team = root.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        outcome
            .output
            .contains(&format!("hello world; rm -rf / from {team}")),
        "{}",
        outcome.output
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn a_failing_script_reports_its_exit_code() {
    let root = team("fail");
    let (file, body) = script("Write-Output nope\nexit 3", "echo nope\nexit 3");
    fs::write(root.join("actions").join(file), body).unwrap();
    fs::write(
        root.join("actions/broken.toml"),
        format!("description = \"x\"\nrun = \"{file}\"\n"),
    )
    .unwrap();
    let outcome = find(&root, "broken")
        .unwrap()
        .run(&root, &BTreeMap::new(), &Cancel::default())
        .unwrap();
    assert!(!outcome.ok);
    assert!(
        outcome.output.starts_with("exit code 3"),
        "{}",
        outcome.output
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn bad_manifests_are_reported_not_loaded() {
    let root = team("bad");
    fs::write(root.join("actions/ok.sh"), "true").unwrap();
    fs::write(
        root.join("actions/escape.toml"),
        "description = \"x\"\nrun = \"../evil.sh\"\n",
    )
    .unwrap();
    fs::write(
        root.join("actions/missing.toml"),
        "description = \"x\"\nrun = \"nope.sh\"\n",
    )
    .unwrap();
    fs::write(
        root.join("actions/Upper.toml"),
        "description = \"x\"\nrun = \"ok.sh\"\n",
    )
    .unwrap();
    fs::write(
        root.join("actions/typo.toml"),
        "description = \"x\"\nrun = \"ok.sh\"\ntimeout = 3\n",
    )
    .unwrap();
    fs::write(
        root.join("actions/good.toml"),
        "description = \"x\"\nrun = \"ok.sh\"\n",
    )
    .unwrap();
    let (found, errors) = discover(&root);
    assert_eq!(
        found.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["good"]
    );
    assert_eq!(errors.len(), 4, "{errors:?}");
    assert!(
        find(&root, "escape")
            .unwrap_err()
            .to_string()
            .contains("inside")
    );
    let unknown = find(&root, "good")
        .unwrap()
        .resolve(&parse_inputs(&["x=1"]).unwrap());
    assert!(unknown.unwrap_err().to_string().contains("no input \"x\""));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn the_tool_lists_actions_and_runs_them() {
    use agent::Tool;
    use serde_json::json;
    let root = team("tool");
    let (file, body) = script(
        "Write-Output \"ran $env:ARGUS_INPUT_N\"",
        "echo \"ran $ARGUS_INPUT_N\"",
    );
    fs::write(root.join("actions").join(file), body).unwrap();
    fs::write(
        root.join("actions/count.toml"),
        format!("description = \"Count.\"\nrun = \"{file}\"\n[[inputs]]\nname = \"n\"\ndescription = \"How many\"\n"),
    )
    .unwrap();
    let (found, _) = discover(&root);
    let tool = actions::ActionTool::new(root.clone(), found).unwrap();
    let spec = tool.spec();
    assert!(
        spec.description
            .contains("- count: Count. Inputs: n (optional) How many")
    );
    assert_eq!(spec.schema["properties"]["name"]["enum"], json!(["count"]));
    let input = json!({"name": "count", "inputs": {"n": 3}});
    assert_eq!(tool.subject(&input), "count n=3");
    assert_eq!(tool.class(&input), agent::Class::Action);
    let output = tool.run(&input, &Cancel::default()).unwrap();
    assert!(output.contains("ran 3"), "{output}");
    assert!(
        tool.run(&json!({"name": "nope"}), &Cancel::default())
            .is_err()
    );
    assert!(actions::ActionTool::new(root.clone(), Vec::new()).is_none());
    fs::remove_dir_all(&root).unwrap();
}
