use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use agent::{Class, Tool};
use llm::{Cancel, ToolSpec};
use serde_json::{Value, json};

const MAX_READ_BYTES: u64 = 10 * 1024 * 1024;
const DEFAULT_LINES: usize = 2000;
const MAX_LIST: usize = 1000;
const MAX_MATCHES: usize = 200;
const MAX_SEARCH_BYTES: u64 = 1024 * 1024;
const MAX_LINE: usize = 300;
const MAX_PREVIEW: usize = 200;
const SKIPPED: [&str; 3] = [".git", "target", "node_modules"];

#[derive(Clone, Debug)]
pub struct Workspace {
    root: PathBuf,
}

impl Workspace {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: normalize(&root.into()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn resolve(&self, path: &str) -> PathBuf {
        let path = Path::new(path.trim());
        if path.is_absolute() {
            normalize(path)
        } else {
            normalize(&self.root.join(path))
        }
    }

    pub fn inside(&self, path: &Path) -> bool {
        let root = key(&self.root);
        let path = key(path);
        path == root || path.starts_with(&format!("{}/", root.trim_end_matches('/')))
    }

    fn shown(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .ok()
            .filter(|relative| !relative.as_os_str().is_empty())
            .map_or_else(|| slashes(path), slashes)
    }

    fn read_class(&self, input: &Value, field: &str) -> Class {
        let path = self.resolve(input[field].as_str().unwrap_or("."));
        if self.inside(&path) {
            Class::Read
        } else {
            Class::ReadOutside
        }
    }
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn key(path: &Path) -> String {
    let text = slashes(path);
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn text(input: &Value, field: &str) -> String {
    input[field].as_str().unwrap_or_default().to_string()
}

fn read_text(path: &Path) -> Result<String, String> {
    let meta = fs::metadata(path).map_err(|error| format!("{}: {error}", slashes(path)))?;
    if meta.is_dir() {
        return Err(format!("{} is a directory", slashes(path)));
    }
    if meta.len() > MAX_READ_BYTES {
        return Err(format!("{} is larger than 10 MB", slashes(path)));
    }
    let bytes = fs::read(path).map_err(|error| format!("{}: {error}", slashes(path)))?;
    if bytes[..bytes.len().min(8192)].contains(&0) {
        return Err(format!("{} is a binary file", slashes(path)));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", slashes(parent)))?;
    }
    let tmp = path.with_extension(format!(
        "{}argus-tmp",
        path.extension()
            .map(|ext| format!("{}.", ext.to_string_lossy()))
            .unwrap_or_default()
    ));
    fs::write(&tmp, content).map_err(|error| format!("{}: {error}", slashes(&tmp)))?;
    fs::rename(&tmp, path).map_err(|error| {
        let _ = fs::remove_file(&tmp);
        format!("{}: {error}", slashes(path))
    })
}

pub fn diff(old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let start = prefix.saturating_sub(2);
    let mut out = vec![format!("@@ line {}", start + 1)];
    out.extend(old[start..prefix].iter().map(|line| format!(" {line}")));
    out.extend(
        old[prefix..old.len() - suffix]
            .iter()
            .map(|line| format!("-{line}")),
    );
    out.extend(
        new[prefix..new.len() - suffix]
            .iter()
            .map(|line| format!("+{line}")),
    );
    let after = new.len() - suffix;
    out.extend(
        new[after..(after + 2).min(new.len())]
            .iter()
            .map(|line| format!(" {line}")),
    );
    if out.len() > MAX_PREVIEW {
        let hidden = out.len() - MAX_PREVIEW;
        out.truncate(MAX_PREVIEW);
        out.push(format!("… {hidden} more lines"));
    }
    out.join("\n")
}

pub struct ReadFile(pub Arc<Workspace>);

impl Tool for ReadFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "read_file".into(),
            description:
                "Read a text file. Lines come back numbered. Use offset and limit for large files."
                    .into(),
            schema: json!({"type": "object", "additionalProperties": false, "required": ["path"],
                "properties": {
                    "path": {"type": "string", "description": "File path, relative to the working directory or absolute"},
                    "offset": {"type": "integer", "description": "First line to read, from 1"},
                    "limit": {"type": "integer", "description": "Number of lines to read (default 2000)"}}}),
        }
    }

    fn class(&self, input: &Value) -> Class {
        self.0.read_class(input, "path")
    }

    fn subject(&self, input: &Value) -> String {
        self.0.shown(&self.0.resolve(&text(input, "path")))
    }

    fn run(&self, input: &Value, _cancel: &Cancel) -> Result<String, String> {
        let content = read_text(&self.0.resolve(&text(input, "path")))?;
        let offset = input["offset"].as_u64().unwrap_or(1).max(1) as usize;
        let limit = input["limit"]
            .as_u64()
            .map_or(DEFAULT_LINES, |n| n as usize);
        let total = content.lines().count();
        let mut out: Vec<String> = content
            .lines()
            .enumerate()
            .skip(offset - 1)
            .take(limit)
            .map(|(n, line)| format!("{}\t{line}", n + 1))
            .collect();
        let last = (offset - 1 + out.len()).min(total);
        if last < total {
            out.push(format!("[lines {offset}-{last} of {total}]"));
        }
        if out.is_empty() {
            return Ok(format!("[empty: the file has {total} lines]"));
        }
        Ok(out.join("\n"))
    }
}

pub struct ListDir(pub Arc<Workspace>);

impl Tool for ListDir {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "list_dir".into(),
            description: "List a directory. Directories end with /.".into(),
            schema: json!({"type": "object", "additionalProperties": false,
                "properties": {"path": {"type": "string", "description": "Directory, default the working directory"}}}),
        }
    }

    fn class(&self, input: &Value) -> Class {
        self.0.read_class(input, "path")
    }

    fn subject(&self, input: &Value) -> String {
        self.0
            .shown(&self.0.resolve(input["path"].as_str().unwrap_or(".")))
    }

    fn run(&self, input: &Value, _cancel: &Cancel) -> Result<String, String> {
        let path = self.0.resolve(input["path"].as_str().unwrap_or("."));
        let entries =
            fs::read_dir(&path).map_err(|error| format!("{}: {error}", slashes(&path)))?;
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                dirs.push(format!("{name}/"));
            } else {
                files.push(name);
            }
        }
        dirs.sort();
        files.sort();
        let total = dirs.len() + files.len();
        let mut out: Vec<String> = dirs.into_iter().chain(files).take(MAX_LIST).collect();
        if total > MAX_LIST {
            out.push(format!("[{MAX_LIST} of {total} entries]"));
        }
        if out.is_empty() {
            return Ok("[empty directory]".into());
        }
        Ok(out.join("\n"))
    }
}

pub struct Search(pub Arc<Workspace>);

impl Tool for Search {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "search".into(),
            description: "Find a literal text in files under a directory (skips .git, target and node_modules). Returns path:line: text.".into(),
            schema: json!({"type": "object", "additionalProperties": false, "required": ["text"],
                "properties": {
                    "text": {"type": "string", "description": "Literal text to find"},
                    "path": {"type": "string", "description": "Directory or file, default the working directory"},
                    "ignore_case": {"type": "boolean"}}}),
        }
    }

    fn class(&self, input: &Value) -> Class {
        self.0.read_class(input, "path")
    }

    fn subject(&self, input: &Value) -> String {
        format!(
            "\"{}\" in {}",
            text(input, "text"),
            self.0
                .shown(&self.0.resolve(input["path"].as_str().unwrap_or(".")))
        )
    }

    fn run(&self, input: &Value, cancel: &Cancel) -> Result<String, String> {
        let needle = text(input, "text");
        if needle.is_empty() {
            return Err("text is empty".into());
        }
        let ignore_case = input["ignore_case"].as_bool().unwrap_or(false);
        let needle = if ignore_case {
            needle.to_lowercase()
        } else {
            needle
        };
        let start = self.0.resolve(input["path"].as_str().unwrap_or("."));
        let mut matches = Vec::new();
        let mut stack = vec![start];
        let mut more = false;
        while let Some(path) = stack.pop() {
            if cancel.cancelled() {
                return Err("cancelled".into());
            }
            if path.is_dir() {
                let Ok(entries) = fs::read_dir(&path) else {
                    continue;
                };
                let mut children: Vec<PathBuf> = entries
                    .flatten()
                    .filter(|entry| {
                        !SKIPPED.contains(&entry.file_name().to_string_lossy().as_ref())
                    })
                    .map(|entry| entry.path())
                    .collect();
                children.sort();
                stack.extend(children.into_iter().rev());
                continue;
            }
            if fs::metadata(&path).map_or(true, |meta| meta.len() > MAX_SEARCH_BYTES) {
                continue;
            }
            let mut bytes = Vec::new();
            if fs::File::open(&path)
                .and_then(|mut file| file.read_to_end(&mut bytes))
                .is_err()
                || bytes[..bytes.len().min(8192)].contains(&0)
            {
                continue;
            }
            let content = String::from_utf8_lossy(&bytes);
            for (n, line) in content.lines().enumerate() {
                let found = if ignore_case {
                    line.to_lowercase().contains(&needle)
                } else {
                    line.contains(&needle)
                };
                if !found {
                    continue;
                }
                if matches.len() == MAX_MATCHES {
                    more = true;
                    break;
                }
                let line: String = line.trim().chars().take(MAX_LINE).collect();
                matches.push(format!("{}:{}: {line}", self.0.shown(&path), n + 1));
            }
            if more {
                break;
            }
        }
        if matches.is_empty() {
            return Ok("no matches".into());
        }
        if more {
            matches.push(format!("[stopped at {MAX_MATCHES} matches]"));
        }
        Ok(matches.join("\n"))
    }
}

pub struct WriteFile(pub Arc<Workspace>);

impl Tool for WriteFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write_file".into(),
            description: "Create a file or replace its whole content. Prefer edit_file to change part of a file.".into(),
            schema: json!({"type": "object", "additionalProperties": false, "required": ["path", "content"],
                "properties": {"path": {"type": "string"}, "content": {"type": "string"}}}),
        }
    }

    fn class(&self, _input: &Value) -> Class {
        Class::Write
    }

    fn subject(&self, input: &Value) -> String {
        self.0.shown(&self.0.resolve(&text(input, "path")))
    }

    fn preview(&self, input: &Value) -> Option<String> {
        let path = self.0.resolve(&text(input, "path"));
        let content = text(input, "content");
        Some(match read_text(&path) {
            Ok(old) => diff(&old, &content),
            Err(_) => {
                let mut lines = vec![format!("new file, {} lines", content.lines().count())];
                lines.extend(
                    content
                        .lines()
                        .take(MAX_PREVIEW)
                        .map(|line| format!("+{line}")),
                );
                lines.join("\n")
            }
        })
    }

    fn run(&self, input: &Value, _cancel: &Cancel) -> Result<String, String> {
        let path = self.0.resolve(&text(input, "path"));
        let content = text(input, "content");
        write_atomic(&path, &content)?;
        Ok(format!(
            "wrote {} ({} lines)",
            self.0.shown(&path),
            content.lines().count()
        ))
    }
}

pub struct EditFile(pub Arc<Workspace>);

impl EditFile {
    fn apply(&self, input: &Value) -> Result<(PathBuf, String, String), String> {
        let path = self.0.resolve(&text(input, "path"));
        let old_file = read_text(&path)?;
        let mut old = text(input, "old_text");
        let mut new = text(input, "new_text");
        if old.is_empty() {
            return Err("old_text is empty".into());
        }
        if !old_file.contains(&old) && old_file.contains("\r\n") && !old.contains("\r\n") {
            old = old.replace('\n', "\r\n");
            new = new.replace('\n', "\r\n");
        }
        let count = old_file.matches(&old).count();
        let all = input["replace_all"].as_bool().unwrap_or(false);
        match count {
            0 => Err("old_text was not found in the file".into()),
            n if n > 1 && !all => Err(format!(
                "old_text matches {n} times; include more surrounding text or set replace_all"
            )),
            _ => {
                let new_file = if all {
                    old_file.replace(&old, &new)
                } else {
                    old_file.replacen(&old, &new, 1)
                };
                Ok((path, old_file, new_file))
            }
        }
    }
}

impl Tool for EditFile {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "edit_file".into(),
            description: "Replace an exact text in a file. old_text must match once, unless replace_all is set.".into(),
            schema: json!({"type": "object", "additionalProperties": false,
                "required": ["path", "old_text", "new_text"],
                "properties": {
                    "path": {"type": "string"},
                    "old_text": {"type": "string"},
                    "new_text": {"type": "string"},
                    "replace_all": {"type": "boolean"}}}),
        }
    }

    fn class(&self, _input: &Value) -> Class {
        Class::Write
    }

    fn subject(&self, input: &Value) -> String {
        self.0.shown(&self.0.resolve(&text(input, "path")))
    }

    fn preview(&self, input: &Value) -> Option<String> {
        Some(match self.apply(input) {
            Ok((_, old, new)) => diff(&old, &new),
            Err(problem) => format!("will fail: {problem}"),
        })
    }

    fn run(&self, input: &Value, _cancel: &Cancel) -> Result<String, String> {
        let (path, _, new) = self.apply(input)?;
        write_atomic(&path, &new)?;
        Ok(format!("edited {}", self.0.shown(&path)))
    }
}
