mod command;
mod files;
mod tie;

use std::path::PathBuf;
use std::sync::Arc;

use agent::Tool;

pub use command::{Background, Ended, RunCommand, run_process, shell, stream_process};
pub use files::{EditFile, ListDir, ReadFile, Search, Workspace, WriteFile, diff};

pub fn tools(root: impl Into<PathBuf>) -> Vec<Arc<dyn Tool>> {
    let workspace = Arc::new(Workspace::new(root));
    vec![
        Arc::new(ReadFile(workspace.clone())),
        Arc::new(ListDir(workspace.clone())),
        Arc::new(Search(workspace.clone())),
        Arc::new(EditFile(workspace.clone())),
        Arc::new(WriteFile(workspace.clone())),
        Arc::new(RunCommand(workspace)),
    ]
}
