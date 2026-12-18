#![cfg(windows)]

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use terminal_infra::{BlockPart, Emulator, Pty, PtyEvent, PtyGrid, ShellCommand};

fn wait_until(
    pty: &mut Pty,
    emulator: &mut Emulator,
    rx: &std::sync::mpsc::Receiver<Vec<u8>>,
    done: impl Fn(&Emulator) -> bool,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(100)) {
            emulator.feed(&bytes);
            let replies = emulator.take_replies();
            if !replies.is_empty() {
                pty.write(&replies).unwrap();
            }
        }
        if done(emulator) {
            return true;
        }
    }
    false
}

struct Session {
    pty: Pty,
    emulator: Emulator,
    rx: std::sync::mpsc::Receiver<Vec<u8>>,
}

impl Session {
    fn start(shell: ShellCommand) -> Self {
        let (tx, rx) = channel();
        let grid = PtyGrid {
            cols: 100,
            rows: 30,
        };
        let pty = Pty::spawn(shell, grid, move |event| {
            if let PtyEvent::Output(bytes) = event {
                let _ = tx.send(bytes);
            }
        })
        .unwrap();
        let mut session = Self {
            pty,
            emulator: Emulator::new(100, 30),
            rx,
        };
        assert!(
            session.wait(|e| e.cwd().is_some()),
            "no prompt marks: {:?}",
            session.screen_text()
        );
        session
    }

    fn screen_text(&mut self) -> String {
        let screen = self.emulator.screen();
        screen.cells.iter().map(|c| c.ch).collect::<String>()
    }

    fn wait(&mut self, done: impl Fn(&Emulator) -> bool) -> bool {
        wait_until(&mut self.pty, &mut self.emulator, &self.rx, done)
    }

    fn run(&mut self, commands: &[&str]) -> Vec<terminal_infra::Block> {
        for command in commands {
            self.pty.write(format!("{command}\r").as_bytes()).unwrap();
        }
        let n = commands.len();
        let finished = self.wait(|e| e.blocks().filter(|b| b.finished()).count() == n);
        assert!(finished, "{:?}", self.screen_text());
        self.emulator.blocks().cloned().collect()
    }
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("argus-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn powershell_reports_blocks_through_conpty() {
    let dir = scratch("ps");
    let shell = ShellCommand::new("powershell.exe")
        .arg("-NoLogo")
        .arg("-NoProfile")
        .cwd(&dir)
        .with_integration(&dir);
    let mut session = Session::start(shell);
    let blocks = session.run(&["Write-Output one two", "cmd /c exit 3", "Get-Item nope"]);
    assert_eq!(blocks[0].command, "Write-Output one two");
    assert_eq!(blocks[0].exit, Some(0));
    assert_eq!(
        session
            .emulator
            .block_text(blocks[0].id, BlockPart::Output)
            .as_deref(),
        Some("one\ntwo")
    );
    assert_eq!(blocks[1].command, "cmd /c exit 3");
    assert_eq!(blocks[1].exit, Some(3));
    assert_eq!(blocks[2].exit, Some(1));
    assert!(blocks[0].cwd.as_deref().is_some_and(|c| !c.contains('\\')));
}

#[test]
fn git_bash_reports_blocks_through_conpty() {
    let bash = std::path::Path::new(r"C:\Program Files\Git\bin\bash.exe");
    if !bash.is_file() {
        return;
    }
    let dir = scratch("bash");
    terminal_infra::install_integration(&dir).unwrap();
    let shell = ShellCommand::new(bash.to_string_lossy())
        .arg("-l")
        .env("HOME", dir.to_string_lossy())
        .cwd(&dir)
        .with_integration(&dir);
    let mut session = Session::start(shell);
    let blocks = session.run(&["echo one; echo two", "(exit 4)", "true"]);
    assert_eq!(blocks[0].command, "echo one; echo two");
    assert_eq!(
        session
            .emulator
            .block_text(blocks[0].id, BlockPart::Output)
            .as_deref(),
        Some("one\ntwo")
    );
    assert_eq!(blocks[0].exit, Some(0));
    assert_eq!(blocks[1].exit, Some(4));
    assert_eq!(blocks[2].exit, Some(0));
}
