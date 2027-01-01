mod definition;
mod run;
mod template;

pub use definition::{Input, Pipeline, Stage, Step, discover, find, parse, pipelines_dir};
pub use run::{
    Claim, Decision, Executor, Record, RunStore, State, Status, StepResult, advance, approve,
    reject, reopen, retry, start,
};
pub use template::render;

pub const PIPELINES_DIR: &str = "pipelines";

pub const TEMPLATES: [(&str, &str); 2] = [
    ("generic", include_str!("../templates/generic.toml")),
    ("tekus", include_str!("../templates/tekus.toml")),
];

pub const ROLES: [(&str, &str); 3] = [
    ("planner", include_str!("../templates/roles/planner.md")),
    (
        "implementer",
        include_str!("../templates/roles/implementer.md"),
    ),
    ("reviewer", include_str!("../templates/roles/reviewer.md")),
];
