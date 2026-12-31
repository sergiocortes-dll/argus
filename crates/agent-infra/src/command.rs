use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use agent::{Class, Tool};
use llm::{Cancel, ToolSpec};
use serde_json::{Value, json};

use crate::files::Workspace;
use crate::tie::Tie;

const DEFAULT_TIMEOUT: u64 = 120;
const MAX_TIMEOUT: u64 = 1800;

pub struct RunCommand(pub Arc<Workspace>);

impl Tool for RunCommand {
    fn spec(&self) -> ToolSpec {
        let shell = if cfg!(windows) { "PowerShell" } else { "sh" };
        ToolSpec {
            name: "run_command".into(),
            description: format!(
                "Run a non-interactive {shell} command in the working directory and return its exit code and output. Nothing is typed into it."
            ),
            schema: json!({"type": "object", "additionalProperties": false, "required": ["command"],
                "properties": {
                    "command": {"type": "string"},
                    "timeout_secs": {"type": "integer", "description": "Default 120, at most 1800"}}}),
        }
    }

    fn class(&self, _input: &Value) -> Class {
        Class::Execute
    }

    fn subject(&self, input: &Value) -> String {
        input["command"].as_str().unwrap_or_default().to_string()
    }

    fn run(&self, input: &Value, cancel: &Cancel) -> Result<String, String> {
        let command = input["command"].as_str().unwrap_or_default();
        if command.trim().is_empty() {
            return Err("command is empty".into());
        }
        let timeout = input["timeout_secs"]
            .as_u64()
            .unwrap_or(DEFAULT_TIMEOUT)
            .clamp(1, MAX_TIMEOUT);
        run(command, self.0.root(), Duration::from_secs(timeout), cancel)
    }
}

pub fn shell(command: &str) -> Command {
    if cfg!(windows) {
        let mut cmd = Command::new("powershell.exe");
        cmd.args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!("[Console]::OutputEncoding = [Text.Encoding]::UTF8; {command}"),
        ]);
        cmd
    } else {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

fn run(
    command: &str,
    dir: &std::path::Path,
    timeout: Duration,
    cancel: &Cancel,
) -> Result<String, String> {
    let mut cmd = shell(command);
    cmd.current_dir(dir);
    run_process(cmd, timeout, cancel)
}

pub fn run_process(mut cmd: Command, timeout: Duration, cancel: &Cancel) -> Result<String, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    detach(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|error| format!("cannot start the shell: {error}"))?;
    let _tie = Tie::new(&child);
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break Some(status);
        }
        if cancel.cancelled() || started.elapsed() > timeout {
            kill(&mut child);
            break None;
        }
        thread::sleep(Duration::from_millis(20));
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let mut out = match status {
        Some(status) => match status.code() {
            Some(code) => format!("exit code {code}"),
            None => "killed by a signal".to_string(),
        },
        None if cancel.cancelled() => "cancelled".to_string(),
        None => format!("timed out after {}s and was killed", timeout.as_secs()),
    };
    if !stdout.trim().is_empty() {
        out.push('\n');
        out.push_str(stdout.trim_end());
    }
    if !stderr.trim().is_empty() {
        out.push_str("\n[stderr]\n");
        out.push_str(stderr.trim_end());
    }
    match status {
        Some(status) if status.success() => Ok(out),
        _ => Err(out),
    }
}

fn detach(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
}

// A server or a browser: it runs until it is dropped, then dies with everything it started.
pub struct Background {
    child: Child,
    _tie: Option<Tie>,
}

impl Background {
    pub fn start(mut cmd: Command, log: &std::path::Path) -> std::io::Result<Self> {
        let file = std::fs::File::create(log)?;
        cmd.stdin(Stdio::null())
            .stdout(file.try_clone()?)
            .stderr(file);
        detach(&mut cmd);
        let child = cmd.spawn()?;
        let tie = Tie::new(&child);
        Ok(Self { child, _tie: tie })
    }

    pub fn ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        kill(&mut self.child);
    }
}

#[derive(Debug)]
pub struct Ended {
    pub code: Option<i32>,
    pub stopped: Option<String>,
    pub stderr: String,
}

pub fn stream_process(
    mut cmd: Command,
    input: &str,
    timeout: Duration,
    cancel: &Cancel,
    on_line: &mut dyn FnMut(&str),
) -> Result<Ended, String> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    detach(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|error| format!("cannot start {:?}: {error}", cmd.get_program()))?;
    let _tie = Tie::new(&child);
    if let Some(mut stdin) = child.stdin.take() {
        let input = input.to_string();
        thread::spawn(move || {
            use std::io::Write;
            let _ = stdin.write_all(input.as_bytes());
        });
    }
    let (lines, received) = std::sync::mpsc::channel::<String>();
    let stdout = child.stdout.take();
    let reader = thread::spawn(move || {
        use std::io::BufRead;
        if let Some(stdout) = stdout {
            for line in std::io::BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if lines.send(line).is_err() {
                    break;
                }
            }
        }
    });
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    let mut stopped = None;
    let code = loop {
        match received.recv_timeout(Duration::from_millis(20)) {
            Ok(line) => {
                on_line(&line);
                continue;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                break child.wait().map_err(|error| error.to_string())?.code();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if cancel.cancelled() || started.elapsed() > timeout {
            stopped = Some(if cancel.cancelled() {
                "cancelled".to_string()
            } else {
                format!("timed out after {}s and was killed", timeout.as_secs())
            });
            kill(&mut child);
            break None;
        }
    };
    let _ = reader.join();
    for line in received.try_iter() {
        on_line(&line);
    }
    Ok(Ended {
        code,
        stopped,
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn kill(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{}", child.id())])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}
