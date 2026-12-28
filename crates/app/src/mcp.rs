use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::Path;

use agent::{Class, Decision, Policy};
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
    Some(engines::McpServer {
        command: exe.to_string_lossy().into_owned(),
        args,
        env: vec![("ARGUS_HOME".into(), home.to_string_lossy().into_owned())],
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

    fn tools(&self) -> Vec<Value> {
        self.actions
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
            })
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
            Ok(run) => json!({
                "content": [{"type": "text", "text": format!("{}\nrun {}", run.output, run.run)}],
                "isError": !run.ok,
            }),
            Err(error) => failure(format!("{error:#}")),
        }
    }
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
        assert_eq!(names, ["other", "say__hi"]);
        assert_eq!(tools[1]["inputSchema"]["required"], json!(["who"]));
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
        let runs = runs::RunStore::new(&root).list();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].parent.as_deref(), Some("parent-run"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
