mod definition;
mod run;
mod template;

pub use definition::{
    AgentStep, Input, Pipeline, Review, Stage, Step, discover, find, parse, pipelines_dir,
};
pub use run::{
    Answer, Call, Claim, Decision, Executor, Record, Reply, RunStore, State, Status, StepResult,
    advance, approve, reject, reopen, replies, retry, start,
};
pub use template::render;

pub const PIPELINES_DIR: &str = "pipelines";

pub const TEMPLATES: [(&str, &str); 3] = [
    ("generic", include_str!("../templates/generic.toml")),
    ("tekus", include_str!("../templates/tekus.toml")),
    ("split", include_str!("../templates/split.toml")),
];
