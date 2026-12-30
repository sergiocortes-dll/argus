use std::sync::atomic::{AtomicUsize, Ordering};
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

    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_millis(300);
        self.wait(|_| Instant::now() >= until);
    }

    fn run(&mut self, commands: &[&str]) -> Vec<terminal_infra::Block> {
        for (done, command) in commands.iter().enumerate() {
            self.settle();
            self.pty.write(format!("{command}\r").as_bytes()).unwrap();
            let finished = self.wait(|e| e.blocks().filter(|b| b.finished()).count() == done + 1);
            assert!(finished, "{command}: {:?}", self.screen_text());
        }
        self.emulator.blocks().cloned().collect()
    }

    fn output(&self, block: &terminal_infra::Block) -> Option<String> {
        self.emulator.block_text(block.id, BlockPart::Output)
    }
}

fn installed(shell: &str) -> bool {
    let name = format!("{shell}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let found = std::env::split_paths(&path).any(|dir| dir.join(&name).is_file());
    let required = std::env::var("ARGUS_TEST_SHELLS").unwrap_or_default();
    assert!(
        found || !required.split(' ').any(|s| s == shell),
        "{shell} is not installed"
    );
    found
}

#[cfg(unix)]
fn check_posix_like(shell: &str, args: &[&str], rc: &str, show_user_config: &str) {
    if !installed(shell) {
        return;
    }
    let dir = scratch(shell);
    terminal_infra::install_integration(&dir).unwrap();
    let rc = dir.join(rc);
    std::fs::create_dir_all(rc.parent().unwrap()).unwrap();
    std::fs::write(rc, "export ARGUS_USER_CONFIG=loaded\n").unwrap();
    let mut command = ShellCommand::new(shell);
    for arg in args {
        command = command.arg(*arg);
    }
    let command = command
        .env("HOME", dir.to_string_lossy())
        // Ubuntu's own zshrc asks about folder permissions on CI machines.
        .env("skip_global_compinit", "1")
        .env("XDG_CONFIG_HOME", dir.join(".config").to_string_lossy())
        .cwd(&dir)
        .with_integration(&dir);
    let mut session = Session::start(command);
    let blocks = session.run(&[
        "echo one; echo two",
        r#"sh -c "exit 4""#,
        "true",
        show_user_config,
    ]);
    assert_eq!(blocks[0].command, "echo one; echo two");
    assert_eq!(session.output(&blocks[0]).as_deref(), Some("one\ntwo"));
    let codes: Vec<_> = blocks[..3].iter().map(|b| b.exit).collect();
    assert_eq!(codes, [Some(0), Some(4), Some(0)]);
    assert_eq!(session.output(&blocks[3]).as_deref(), Some("loaded"));
    let folder = dir.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        blocks[0]
            .cwd
            .as_deref()
            .is_some_and(|c| c.ends_with(&folder))
    );
}

#[cfg(unix)]
#[test]
fn bash_reports_blocks() {
    check_posix_like("bash", &[], ".bashrc", "echo $ARGUS_USER_CONFIG");
}

#[cfg(unix)]
#[test]
fn zsh_reports_blocks() {
    check_posix_like("zsh", &[], ".zshrc", "echo $ARGUS_USER_CONFIG");
}

#[cfg(unix)]
#[test]
fn a_login_zsh_reports_blocks() {
    check_posix_like("zsh", &["-l"], ".zprofile", "echo $ARGUS_USER_CONFIG");
}

#[cfg(unix)]
#[test]
fn fish_reports_blocks() {
    let rc = ".config/fish/config.fish";
    check_posix_like("fish", &[], rc, "echo $ARGUS_USER_CONFIG");
}

fn scratch(name: &str) -> std::path::PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = format!("argus-{name}-{}-{next}", std::process::id());
    let dir = std::env::temp_dir().join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn check_powershell(program: &str) {
    let dir = scratch("ps");
    let shell = ShellCommand::new(program)
        .arg("-NoLogo")
        .arg("-NoProfile")
        .cwd(&dir)
        .with_integration(&dir);
    let mut session = Session::start(shell);
    let fails = if cfg!(windows) {
        "cmd /c exit 3"
    } else {
        "sh -c 'exit 3'"
    };
    let blocks = session.run(&["Write-Output one two", fails, "Get-Item nope"]);
    assert_eq!(blocks[0].command, "Write-Output one two");
    assert_eq!(session.output(&blocks[0]).as_deref(), Some("one\ntwo"));
    assert_eq!(blocks[1].command, fails);
    let codes: Vec<_> = blocks[..3].iter().map(|b| b.exit).collect();
    assert_eq!(codes, [Some(0), Some(3), Some(1)]);
    assert!(blocks[0].cwd.as_deref().is_some_and(|c| !c.contains('\\')));
}

#[cfg(windows)]
#[test]
fn windows_powershell_reports_blocks() {
    check_powershell("powershell.exe");
}

#[test]
fn powershell_7_reports_blocks() {
    if installed("pwsh") {
        check_powershell("pwsh");
    }
}

#[cfg(windows)]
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
    assert_eq!(session.output(&blocks[0]).as_deref(), Some("one\ntwo"));
    assert_eq!(blocks[0].exit, Some(0));
    assert_eq!(blocks[1].exit, Some(4));
    assert_eq!(blocks[2].exit, Some(0));
}
