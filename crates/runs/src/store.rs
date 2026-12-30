use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::clock::{now_ms, utc};
use crate::event::{Entry, Event, Outcome, Summary};

pub const RUNS_DIR: &str = "runs";
const EVENTS: &str = "events.jsonl";
const SUMMARY: &str = "run.json";
const MAX_TEXT: usize = 20_000;

pub struct RunStore {
    dir: PathBuf,
}

impl RunStore {
    pub fn new(team_root: &Path) -> Self {
        Self {
            dir: team_root.join(RUNS_DIR),
        }
    }

    pub fn start(
        &self,
        instruction: &str,
        engine: &str,
        cwd: &str,
        parent: Option<&str>,
    ) -> Result<Recorder> {
        let started = now_ms();
        let (y, mo, d, h, mi, s) = utc(started);
        let base = format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}");
        let mut id = base.clone();
        let mut n = 1;
        while self.dir.join(&id).exists() {
            n += 1;
            id = format!("{base}-{n}");
        }
        let dir = self.dir.join(&id);
        fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
        let file = OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(dir.join(EVENTS))
            .with_context(|| format!("create {}", dir.join(EVENTS).display()))?;
        let mut recorder = Recorder {
            dir,
            file,
            seq: 0,
            summary: Summary {
                id,
                instruction: clip(instruction).to_string(),
                engine: engine.to_string(),
                parent: parent.map(str::to_string),
                started,
                finished: None,
                outcome: Outcome::Running,
                tools: 0,
                failed_tools: 0,
                input_tokens: 0,
                output_tokens: 0,
            },
        };
        recorder.record(Event::Started {
            instruction: instruction.to_string(),
            engine: engine.to_string(),
            cwd: cwd.to_string(),
            parent: parent.map(str::to_string),
        })?;
        Ok(recorder)
    }

    pub fn list(&self) -> Vec<Summary> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut runs: Vec<Summary> = entries
            .flatten()
            .filter_map(|entry| self.summary(&entry.file_name().to_string_lossy()).ok())
            .collect();
        runs.sort_by(|a, b| b.started.cmp(&a.started).then(b.id.cmp(&a.id)));
        runs
    }

    pub fn summary(&self, id: &str) -> Result<Summary> {
        let path = self.run_dir(id)?.join(SUMMARY);
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let mut summary: Summary =
            serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))?;
        if summary.outcome == Outcome::Running && !self.run_dir(id)?.join(".lock").exists() {
            summary.outcome = Outcome::Interrupted;
        }
        Ok(summary)
    }

    pub fn events(&self, id: &str) -> Result<Vec<Entry>> {
        Ok(self.events_from(id, 0)?.0)
    }

    pub fn events_from(&self, id: &str, offset: u64) -> Result<(Vec<Entry>, u64)> {
        let path = self.run_dir(id)?.join(EVENTS);
        let mut file = File::open(&path).with_context(|| format!("read {}", path.display()))?;
        file.seek(SeekFrom::Start(offset))?;
        let mut reader = BufReader::new(file);
        let mut entries = Vec::new();
        let mut end = offset;
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line)? > 0 && line.ends_with(b"\n") {
            if !line.trim_ascii().is_empty() {
                match serde_json::from_slice(&line) {
                    Ok(entry) => entries.push(entry),
                    Err(_) => break,
                }
            }
            end += line.len() as u64;
            line.clear();
        }
        Ok((entries, end))
    }

    fn run_dir(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            bail!("invalid run id {id:?}");
        }
        Ok(self.dir.join(id))
    }
}

pub struct Recorder {
    dir: PathBuf,
    file: File,
    seq: u64,
    summary: Summary,
}

impl Recorder {
    pub fn id(&self) -> &str {
        &self.summary.id
    }

    pub fn record(&mut self, event: Event) -> Result<()> {
        let event = match event {
            Event::ToolDone { tool, ok, output } => {
                self.summary.tools += 1;
                self.summary.failed_tools += u64::from(!ok);
                Event::ToolDone {
                    tool,
                    ok,
                    output: clip(&output).to_string(),
                }
            }
            Event::Action {
                name,
                inputs,
                ok,
                output,
                duration_ms,
            } => {
                self.summary.tools += 1;
                self.summary.failed_tools += u64::from(!ok);
                Event::Action {
                    name,
                    inputs,
                    ok,
                    output: clip(&output).to_string(),
                    duration_ms,
                }
            }
            Event::Message { role, text } => Event::Message {
                role,
                text: clip(&text).to_string(),
            },
            Event::Usage {
                input,
                output,
                cache_read,
                cache_write,
            } => {
                self.summary.input_tokens += input + cache_read + cache_write;
                self.summary.output_tokens += output;
                Event::Usage {
                    input,
                    output,
                    cache_read,
                    cache_write,
                }
            }
            Event::Finished { outcome, reason } => {
                self.summary.outcome = outcome;
                self.summary.finished = Some(now_ms());
                Event::Finished { outcome, reason }
            }
            other => other,
        };
        self.seq += 1;
        let entry = Entry {
            seq: self.seq,
            at: now_ms(),
            event,
        };
        let mut line = serde_json::to_string(&entry)?;
        line.push('\n');
        self.file.write_all(line.as_bytes())?;
        self.file.flush()?;
        self.write_summary()
    }

    pub fn finish(mut self, outcome: Outcome, reason: &str) -> Result<Summary> {
        self.record(Event::Finished {
            outcome,
            reason: reason.to_string(),
        })?;
        let _ = fs::remove_file(self.dir.join(".lock"));
        Ok(self.summary.clone())
    }

    fn write_summary(&self) -> Result<()> {
        let lock = self.dir.join(".lock");
        if self.summary.outcome == Outcome::Running && !lock.exists() {
            fs::write(&lock, b"")?;
        }
        let tmp = self.dir.join("run.json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&self.summary)?)?;
        fs::rename(&tmp, self.dir.join(SUMMARY))?;
        Ok(())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if self.summary.outcome == Outcome::Running {
            let _ = fs::remove_file(self.dir.join(".lock"));
        }
    }
}

fn clip(text: &str) -> &str {
    if text.len() <= MAX_TEXT {
        return text;
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Decision, Role};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("argus-runs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn records_events_and_a_summary() {
        let root = temp("record");
        let store = RunStore::new(&root);
        let mut run = store
            .start("fix the build", "fake", "C:/repo", None)
            .unwrap();
        let id = run.id().to_string();
        assert_eq!(store.summary(&id).unwrap().outcome, Outcome::Running);
        run.record(Event::Message {
            role: Role::Assistant,
            text: "Looking.".into(),
        })
        .unwrap();
        run.record(Event::Approval {
            tool: "write_file".into(),
            subject: "a.rs".into(),
            decision: Decision::Allowed,
        })
        .unwrap();
        run.record(Event::ToolDone {
            tool: "write_file".into(),
            ok: true,
            output: "wrote a.rs".into(),
        })
        .unwrap();
        run.record(Event::ToolDone {
            tool: "run_command".into(),
            ok: false,
            output: "exit code 1".into(),
        })
        .unwrap();
        run.record(Event::Usage {
            input: 100,
            output: 20,
            cache_read: 50,
            cache_write: 0,
        })
        .unwrap();
        let summary = run.finish(Outcome::Done, "").unwrap();
        assert_eq!((summary.tools, summary.failed_tools), (2, 1));
        assert_eq!((summary.input_tokens, summary.output_tokens), (150, 20));
        let events = store.events(&id).unwrap();
        assert_eq!(events.len(), 7);
        assert_eq!(
            events.iter().map(|e| e.seq).collect::<Vec<_>>(),
            (1..=7).collect::<Vec<_>>()
        );
        assert!(matches!(events[0].event, Event::Started { .. }));
        assert_eq!(store.summary(&id).unwrap().outcome, Outcome::Done);
        assert_eq!(store.list()[0].id, id);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_dropped_recorder_reads_as_interrupted_and_ids_do_not_collide() {
        let root = temp("drop");
        let store = RunStore::new(&root);
        let first = store.start("a", "fake", ".", None).unwrap();
        let second = store.start("b", "fake", ".", Some(first.id())).unwrap();
        assert_ne!(first.id(), second.id());
        let id = first.id().to_string();
        drop(first);
        assert_eq!(store.summary(&id).unwrap().outcome, Outcome::Interrupted);
        assert_eq!(
            store.summary(second.id()).unwrap().parent.as_deref(),
            Some(id.as_str())
        );
        assert!(store.events("../etc").is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn long_text_is_clipped_on_a_char_boundary() {
        let text = "é".repeat(MAX_TEXT);
        let clipped = clip(&text);
        assert!(clipped.len() <= MAX_TEXT && clipped.chars().all(|c| c == 'é'));
    }
}
