use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;

use agent::{Approval, Class, Decision, Policy};
use anyhow::Result;
use serde_json::{Value, json};

const PROTOCOL: &str = "2025-06-18";

pub(crate) fn tool_name(action: &str) -> String {
    action.replace('.', "__")
}

pub(crate) fn spec(
    home: &Path,
    team: &str,
    parent: Option<&str>,
    policy: &Policy,
    catalog: &[actions::Action],
) -> Option<engines::McpServer> {
    let exe = std::env::current_exe().ok()?;
    let mut args = vec![
        "mcp".to_string(),
        "serve".to_string(),
        "--team".to_string(),
        team.to_string(),
    ];
    if let Some(parent) = parent {
        args.extend(["--parent".to_string(), parent.to_string()]);
    }
    if policy.read_only {
        args.push("--read-only".to_string());
    }
    Some(engines::McpServer {
        command: exe.to_string_lossy().into_owned(),
        args,
        env: vec![("ARGUS_HOME".into(), home.to_string_lossy().into_owned())],
        approve: true,
        allowed: catalog
            .iter()
            .filter(|a| policy.decide(Class::Action, &a.name) == Decision::Allow)
            .map(|a| tool_name(&a.name))
            .collect(),
    })
}

pub(crate) struct Server<'a> {
    pub root: &'a Path,
    pub actions: Vec<actions::Action>,
    pub policy: Policy,
    pub parent: Option<&'a str>,
}

impl Server<'_> {
    pub(crate) fn serve(&self, input: impl BufRead, mut output: impl Write) -> Result<()> {
        for line in input.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let Ok(request) = serde_json::from_str::<Value>(&line) else {
                write(
                    &mut output,
                    json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "parse error"}}),
                )?;
                continue;
            };
            let Some(id) = request.get("id").cloned() else {
                continue;
            };
            let reply = match request["method"].as_str().unwrap_or_default() {
                "initialize" => Ok(json!({
                    "protocolVersion": request["params"]["protocolVersion"].as_str().unwrap_or(PROTOCOL),
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "argus", "version": env!("CARGO_PKG_VERSION")},
                })),
                "ping" => Ok(json!({})),
                "tools/list" => Ok(json!({"tools": self.tools()})),
                "tools/call" if request["params"]["name"] == APPROVE => {
                    Ok(self.approve(&request["params"]["arguments"]))
                }
                "tools/call" => Ok(self.call(&request["params"])),
                other => Err(json!({"code": -32601, "message": format!("unknown method {other}")})),
            };
            let message = match reply {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(error) => json!({"jsonrpc": "2.0", "id": id, "error": error}),
            };
            write(&mut output, message)?;
        }
        Ok(())
    }

    fn approve(&self, args: &Value) -> Value {
        let tool = args["tool_name"].as_str().unwrap_or("tool");
        let input = &args["input"];
        let (class, subject, preview) = classify(tool, input);
        let verdict = match self.policy.decide(class, &subject) {
            Decision::Allow => Ok(()),
            Decision::Deny(reason) => Err(format!("the team policy denies it: {reason}")),
            Decision::Ask => {
                let approval = Approval {
                    tool: tool.to_string(),
                    subject: subject.clone(),
                    preview,
                };
                match crate::approval::ask(&approval) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err("the user declined it; do not retry it the same way".into()),
                    Err(error) => Err(format!("it needs approval and {error:#}")),
                }
            }
        };
        let answer = match verdict {
            Ok(()) => json!({"behavior": "allow", "updatedInput": input}),
            Err(message) => json!({"behavior": "deny", "message": message}),
        };
        json!({"content": [{"type": "text", "text": answer.to_string()}]})
    }

    fn tools(&self) -> Vec<Value> {
        let approve = json!({
            "name": APPROVE,
            "description": "Argus answers Claude Code's permission prompts with this tool; do not call it yourself.",
            "inputSchema": {"type": "object", "properties": {"tool_name": {"type": "string"}, "input": {"type": "object"}}, "required": ["tool_name", "input"]},
        });
        std::iter::once(approve).chain(self.actions
            .iter()
            .map(|action| {
                let properties: serde_json::Map<String, Value> = action
                    .inputs
                    .iter()
                    .map(|i| (i.name.clone(), json!({"type": "string", "description": i.description})))
                    .collect();
                let required: Vec<&str> = action
                    .inputs
                    .iter()
                    .filter(|i| i.required && i.default.is_none())
                    .map(|i| i.name.as_str())
                    .collect();
                json!({
                    "name": tool_name(&action.name),
                    "description": format!("Team action {}: {} A vetted, deterministic script; prefer it over a shell command.", action.name, action.description),
                    "inputSchema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false},
                })
            }))
            .collect()
    }

    fn call(&self, params: &Value) -> Value {
        let name = params["name"].as_str().unwrap_or_default();
        let Some(action) = self.actions.iter().find(|a| tool_name(&a.name) == name) else {
            return failure(format!("no team action {name}"));
        };
        let given: BTreeMap<String, String> = params["arguments"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.as_str().map_or_else(|| v.to_string(), str::to_string),
                )
            })
            .collect();
        let subject = std::iter::once(action.name.clone())
            .chain(given.iter().map(|(k, v)| format!("{k}={v}")))
            .collect::<Vec<_>>()
            .join(" ");
        match self.policy.decide(Class::Action, &subject) {
            Decision::Allow => {}
            Decision::Ask => {
                return failure(format!(
                    "{} needs approval: the team allows it without asking only when [agent] allow_actions lists it",
                    action.name
                ));
            }
            Decision::Deny(reason) => {
                return failure(format!("{} is denied: {reason}", action.name));
            }
        }
        match crate::trace::run_action(
            self.root,
            action,
            &given,
            &llm::Cancel::default(),
            self.parent,
        ) {
            Ok(run) => {
                let text = format!("{}\nrun {}", run.output, run.run);
                let mut content = vec![json!({"type": "text", "text": text})];
                if action.name == crate::builtins::CHECK
                    && let Some(dir) = run.set.get("checks_dir")
                {
                    let paths = crate::check::pictures_for_agent(Path::new(dir));
                    content.extend(paths.iter().filter_map(|path| picture(path)));
                }
                json!({"content": content, "isError": !run.ok})
            }
            Err(error) => failure(format!("{error:#}")),
        }
    }
}

pub(crate) const APPROVE: &str = "approve";

fn classify(tool: &str, input: &Value) -> (Class, String, Option<String>) {
    let text = |key: &str| input[key].as_str().unwrap_or_default().to_string();
    let clip = |text: String| -> String {
        if text.chars().count() > 1500 {
            format!("{}…", text.chars().take(1500).collect::<String>())
        } else {
            text
        }
    };
    match tool {
        "Bash" | "PowerShell" => (Class::Execute, text("command"), None),
        "Write" => (Class::Write, text("file_path"), Some(clip(text("content")))),
        "Edit" => (
            Class::Write,
            text("file_path"),
            Some(clip(format!(
                "- {}\n+ {}",
                text("old_string"),
                text("new_string")
            ))),
        ),
        "MultiEdit" | "NotebookEdit" => (Class::Write, text("file_path"), None),
        "Read" | "Glob" | "Grep" | "LS" => {
            let target = ["file_path", "path", "pattern"]
                .iter()
                .map(|k| text(k))
                .find(|t| !t.is_empty())
                .unwrap_or_default();
            (Class::ReadOutside, target, None)
        }
        other => match other.strip_prefix("mcp__argus__") {
            Some(action) => (Class::Action, action.replace("__", "."), None),
            None => (Class::Execute, format!("{other} {}", input), None),
        },
    }
}

fn picture(path: &Path) -> Option<Value> {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(path).ok()?);
    Some(json!({"type": "image", "data": data, "mimeType": "image/png"}))
}

fn failure(text: String) -> Value {
    json!({"content": [{"type": "text", "text": text}], "isError": true})
}

fn write(output: &mut impl Write, message: Value) -> Result<()> {
    writeln!(output, "{message}")?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_calls_actions_under_the_team_policy() {
        let root = std::env::temp_dir().join(format!("argus-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("actions")).unwrap();
        let (file, body) = if cfg!(windows) {
            ("hi.cmd", "@echo hi %ARGUS_INPUT_WHO%")
        } else {
            ("hi.sh", "echo hi $ARGUS_INPUT_WHO")
        };
        std::fs::write(root.join("actions").join(file), body).unwrap();
        std::fs::write(
            root.join("actions/say.hi.toml"),
            format!("description = 'Greet.'\nrun = '{file}'\n[[inputs]]\nname = 'who'\nrequired = true\n"),
        )
        .unwrap();
        std::fs::write(
            root.join("actions/other.toml"),
            format!("description = 'Other.'\nrun = '{file}'\n"),
        )
        .unwrap();
        let (found, errors) = actions::discover(&root);
        assert!(errors.is_empty(), "{errors:?}");
        let server = Server {
            root: &root,
            actions: found,
            policy: Policy {
                allow_actions: vec!["say.hi".into()],
                ..Policy::default()
            },
            parent: Some("parent-run"),
        };
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"say__hi","arguments":{"who":"ana"}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"other","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"nope"}"#,
        ]
        .join("\n");
        let mut out = Vec::new();
        server.serve(input.as_bytes(), &mut out).unwrap();
        let replies: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(replies.len(), 5);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "argus");
        let tools = replies[1]["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["approve", "other", "say__hi"]);
        assert_eq!(tools[2]["inputSchema"]["required"], json!(["who"]));
        let ran = &replies[2]["result"];
        assert_eq!(ran["isError"], false);
        assert!(
            ran["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("hi ana")
        );
        assert_eq!(replies[3]["result"]["isError"], true);
        assert!(
            replies[3]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("allow_actions")
        );
        assert_eq!(replies[4]["error"]["code"], -32601);

        let manifest = root.join("actions/say.hi.toml");
        let call = r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"say__hi","arguments":{"who":"ana"}}}"#;
        for (declared, refused) in [("", true), ("read_only = true\n", false)] {
            let text = std::fs::read_to_string(&manifest).unwrap();
            std::fs::write(&manifest, format!("{declared}{text}")).unwrap();
            let (found, _) = actions::discover(&root);
            let planning = Server {
                root: &root,
                policy: Policy {
                    read_only: true,
                    allow_actions: vec!["say.hi".into()],
                    read_only_actions: actions::read_only_names(&found),
                    ..Policy::default()
                },
                actions: found,
                parent: None,
            };
            let mut out = Vec::new();
            planning.serve(call.as_bytes(), &mut out).unwrap();
            let reply: Value = serde_json::from_slice(&out).unwrap();
            assert_eq!(reply["result"]["isError"], refused, "{reply}");
        }
        let server = Server {
            policy: Policy {
                deny: vec!["secrets/".into()],
                allow_commands: vec!["cargo test".into()],
                ..Policy::default()
            },
            ..server
        };
        let ask = |tool: &str, input: Value| {
            let reply = server.approve(&json!({"tool_name": tool, "input": input}));
            serde_json::from_str::<Value>(reply["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        let allowed = ask("Bash", json!({"command": "cargo test -q"}));
        assert_eq!(allowed["behavior"], "allow");
        assert_eq!(allowed["updatedInput"]["command"], "cargo test -q");
        let denied = ask("Read", json!({"file_path": "C:/team/secrets/key"}));
        assert_eq!(denied["behavior"], "deny");
        assert!(denied["message"].as_str().unwrap().contains("policy"));
        let headless = ask("Write", json!({"file_path": "a.txt", "content": "x"}));
        assert!(headless["message"].as_str().unwrap().contains("headless"));
        let runs = runs::RunStore::new(&root).list();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1].parent.as_deref(), Some("parent-run"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
