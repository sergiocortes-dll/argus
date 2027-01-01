use std::path::Path;
use std::time::Duration;

use actions::{Action, Arg, Input, Runner};
use anyhow::{Result, bail};

struct Spec {
    name: &'static str,
    description: &'static str,
    inputs: &'static [(&'static str, &'static str, bool)],
    args: &'static [&'static str],
}

pub(crate) const CHECK: &str = "checks.run";
pub(crate) const ASK: &str = "tasker.ask";
const SPLIT: &str = "work.split";

const SPECS: &[Spec] = &[
    Spec {
        name: "task.list",
        description: "List the team's tasks.",
        inputs: &[],
        args: &["task", "list"],
    },
    Spec {
        name: "task.new",
        description: "Create a task folder.",
        inputs: &[
            ("id", "Task id, such as TSK-4675", true),
            ("title", "Short title", true),
            ("type", "Task type, such as feature or fix", true),
            ("sprint", "Sprint", false),
        ],
        args: &[
            "task",
            "new",
            "{id}",
            "{title}",
            "--type",
            "{type}",
            "--sprint?{sprint}",
        ],
    },
    Spec {
        name: "task.close",
        description: "Close a task.",
        inputs: &[("id", "Task id", true)],
        args: &["task", "close", "{id}"],
    },
    Spec {
        name: "repo.list",
        description: "List the team's repositories and base branches.",
        inputs: &[],
        args: &["repo", "list"],
    },
    Spec {
        name: "worktree.list",
        description: "List worktrees with their task, repository, branch and folder.",
        inputs: &[],
        args: &["worktree", "list"],
    },
    Spec {
        name: "worktree.new",
        description: "Create the worktree of a task in a repository: the only place where code is written.",
        inputs: &[
            ("task", "Task id", true),
            ("repo", "Repository name", true),
            (
                "branch",
                "Branch name; the team's template when empty",
                false,
            ),
            (
                "reuse",
                "Any value returns the task's existing worktree instead of failing",
                false,
            ),
        ],
        args: &[
            "worktree",
            "new",
            "{task}",
            "{repo}",
            "--branch?{branch}",
            "--reuse!{reuse}",
        ],
    },
    Spec {
        name: "worktree.rm",
        description: "Remove a task's worktree; refuses when it has uncommitted changes.",
        inputs: &[("task", "Task id", true), ("repo", "Repository name", true)],
        args: &["worktree", "rm", "{task}", "{repo}"],
    },
    Spec {
        name: CHECK,
        description: "Check a worktree the way the team declared for its repository: code, tests and, for a web app, the journeys in .argus/journeys followed in a real browser. New tests and journeys also run without the change, to show that they prove it.",
        inputs: &[
            ("workdir", "The worktree folder", true),
            (
                "evidence",
                "Folder of the pipeline run that keeps the report; leave it out",
                false,
            ),
        ],
        args: &["check", "run", "{workdir}", "--evidence?{evidence}"],
    },
    Spec {
        name: "docs.find",
        description: "Find earlier work and documents of the team by words, file, task or pull request number. Gives the route of each one: what was asked, its documents, commits, pull request and files. Use it before reading the repository.",
        inputs: &[(
            "query",
            "Words, a file path, a task id or a pull request number",
            true,
        )],
        args: &["docs", "find", "{query}"],
    },
    Spec {
        name: "docs.read",
        description: "Read one document that docs.find gave.",
        inputs: &[("path", "Its path, as docs.find gives it", true)],
        args: &["docs", "read", "{path}"],
    },
    Spec {
        name: ASK,
        description: "Ask the tasker who wrote the spec of this work about something the spec does not answer. Use it only when your instruction gives the run of a tasker.",
        inputs: &[
            (
                "run",
                "The run of the tasker, as your instruction gives it",
                true,
            ),
            ("question", "One clear question", true),
        ],
        args: &["tasker", "ask", "{run}", "{question}"],
    },
    Spec {
        name: SPLIT,
        description: "Start the work of each repository that the approved spec of a tasker names, each in its own worktree and run.",
        inputs: &[
            ("run", "The pipeline run with the spec", true),
            ("task", "Task id", true),
            ("then", "Pipeline each repository runs", true),
        ],
        args: &["pipeline", "split", "{run}", "{task}", "{then}"],
    },
    Spec {
        name: "deliver",
        description: "Commit a task worktree's changes, push its branch and open a pull request to its base branch. Never forces; refuses the base branch and folders that are not task worktrees.",
        inputs: &[
            ("dir", "The task worktree", true),
            ("title", "Commit and pull request title", true),
            ("body", "Commit and pull request description", false),
            (
                "pr_title",
                "Title for a pull request that is already open, about the whole branch",
                false,
            ),
            (
                "pr_body",
                "Description for a pull request that is already open, about the whole branch",
                false,
            ),
        ],
        args: &[
            "git",
            "deliver",
            "{dir}",
            "--title?{title}",
            "--body?{body}",
            "--pr-title?{pr_title}",
            "--pr-body?{pr_body}",
        ],
    },
    Spec {
        name: "git.status",
        description: "Show the team's git provider connection.",
        inputs: &[],
        args: &["git", "status"],
    },
];

pub(crate) fn builtins(home: &Path, team: &str) -> Vec<Action> {
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    SPECS
        .iter()
        .map(|spec| {
            let mut args: Vec<Arg> = spec.args.iter().map(|a| arg(a)).collect();
            args.extend([Arg::Text("--team".into()), Arg::Text(team.to_string())]);
            Action {
                name: spec.name.to_string(),
                description: spec.description.to_string(),
                runner: Runner::Program {
                    program: exe.clone(),
                    args,
                    env: vec![("ARGUS_HOME".into(), home.to_string_lossy().into_owned())],
                },
                timeout: Duration::from_secs(if matches!(spec.name, CHECK | SPLIT) {
                    7200
                } else {
                    600
                }),
                read_only: spec.name.ends_with(".list")
                    || matches!(
                        spec.name,
                        "git.status" | "docs.find" | "docs.read" | CHECK | ASK
                    ),
                inputs: spec
                    .inputs
                    .iter()
                    .map(|(name, description, required)| Input {
                        name: (*name).to_string(),
                        description: (*description).to_string(),
                        required: *required,
                        default: None,
                    })
                    .collect(),
            }
        })
        .collect()
}

fn arg(template: &str) -> Arg {
    if let Some((flag, input)) = template.split_once('!') {
        return Arg::Switch(flag.to_string(), input.trim_matches(['{', '}']).to_string());
    }
    if let Some((flag, input)) = template.split_once('?') {
        return Arg::Flag(flag.to_string(), input.trim_matches(['{', '}']).to_string());
    }
    match template.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
        Some(input) => Arg::Input(input.to_string()),
        None => Arg::Text(template.to_string()),
    }
}

pub(crate) fn catalog(root: &Path, home: &Path, team: &str) -> (Vec<Action>, Vec<String>) {
    actions::discover_with(root, builtins(home, team))
}

pub(crate) fn find(root: &Path, home: &Path, team: &str, name: &str) -> Result<Action> {
    let (found, errors) = catalog(root, home, team);
    if let Some(action) = found.into_iter().find(|a| a.name == name) {
        return Ok(action);
    }
    match errors
        .into_iter()
        .find(|e| e.contains(&format!("{name}.toml")))
    {
        Some(error) => bail!("{error}"),
        None => bail!("no action named {name:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_become_typed_arguments() {
        assert_eq!(arg("worktree"), Arg::Text("worktree".into()));
        assert_eq!(arg("{task}"), Arg::Input("task".into()));
        assert_eq!(
            arg("--branch?{branch}"),
            Arg::Flag("--branch".into(), "branch".into())
        );
    }

    #[test]
    fn every_template_input_is_declared() {
        for spec in SPECS {
            for template in spec.args {
                let used = match arg(template) {
                    Arg::Text(_) => continue,
                    Arg::Input(name) | Arg::Flag(_, name) | Arg::Switch(_, name) => name,
                };
                assert!(
                    spec.inputs.iter().any(|(n, _, _)| *n == used),
                    "{} uses {used}",
                    spec.name
                );
            }
        }
    }
}
