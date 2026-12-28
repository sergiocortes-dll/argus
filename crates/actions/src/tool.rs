use std::collections::BTreeMap;
use std::path::PathBuf;

use agent::{Class, Tool};
use llm::{Cancel, ToolSpec};
use serde_json::{Value, json};

use crate::Action;

pub struct ActionTool {
    root: PathBuf,
    actions: Vec<Action>,
}

impl ActionTool {
    pub fn new(root: PathBuf, actions: Vec<Action>) -> Option<Self> {
        (!actions.is_empty()).then_some(Self { root, actions })
    }

    fn inputs(input: &Value) -> BTreeMap<String, String> {
        input["inputs"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                let value = v.as_str().map_or_else(|| v.to_string(), str::to_string);
                (k.clone(), value)
            })
            .collect()
    }
}

impl Tool for ActionTool {
    fn spec(&self) -> ToolSpec {
        let catalog: Vec<String> = self
            .actions
            .iter()
            .map(|a| {
                let inputs: Vec<String> = a
                    .inputs
                    .iter()
                    .map(|i| {
                        let need = if i.required { "required" } else { "optional" };
                        format!("{} ({need}) {}", i.name, i.description)
                    })
                    .collect();
                format!(
                    "- {}: {} Inputs: {}",
                    a.name,
                    a.description,
                    if inputs.is_empty() {
                        "none".into()
                    } else {
                        inputs.join("; ")
                    }
                )
            })
            .collect();
        let names: Vec<&str> = self.actions.iter().map(|a| a.name.as_str()).collect();
        ToolSpec {
            name: "run_action".into(),
            description: format!(
                "Run one of the team's actions: vetted, deterministic scripts. Prefer an action over run_command whenever one fits.\n{}",
                catalog.join("\n")
            ),
            schema: json!({"type": "object", "additionalProperties": false, "required": ["name"],
                "properties": {
                    "name": {"type": "string", "enum": names},
                    "inputs": {"type": "object", "additionalProperties": {"type": "string"}}}}),
        }
    }

    fn class(&self, _input: &Value) -> Class {
        Class::Action
    }

    fn subject(&self, input: &Value) -> String {
        let name = input["name"].as_str().unwrap_or_default();
        std::iter::once(name.to_string())
            .chain(
                Self::inputs(input)
                    .into_iter()
                    .map(|(k, v)| format!("{k}={v}")),
            )
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn run(&self, input: &Value, cancel: &Cancel) -> Result<String, String> {
        let name = input["name"].as_str().unwrap_or_default();
        let action = self
            .actions
            .iter()
            .find(|a| a.name == name)
            .ok_or_else(|| format!("no action named {name:?}"))?;
        let outcome = action
            .run(&self.root, &Self::inputs(input), cancel)
            .map_err(|e| format!("{e:#}"))?;
        if outcome.ok {
            Ok(outcome.output)
        } else {
            Err(outcome.output)
        }
    }
}
