use std::io;
use std::path::{Path, PathBuf};

const PWSH: &str = include_str!("../shell/argus.ps1");
const FILES: [(&str, &str); 6] = [
    ("argus.bash", include_str!("../shell/argus.bash")),
    ("argus.fish", include_str!("../shell/argus.fish")),
    ("zsh/.zshenv", include_str!("../shell/zsh/.zshenv")),
    ("zsh/.zprofile", include_str!("../shell/zsh/.zprofile")),
    ("zsh/.zshrc", include_str!("../shell/zsh/.zshrc")),
    ("zsh/.zlogin", include_str!("../shell/zsh/.zlogin")),
];

pub fn install_integration(dir: &Path) -> io::Result<()> {
    for (name, content) in FILES {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == content) {
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, content)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    PowerShell,
    Bash,
    Zsh,
    Fish,
}

fn kind(program: &str) -> Option<Kind> {
    let stem = Path::new(program)
        .file_stem()?
        .to_string_lossy()
        .to_ascii_lowercase();
    match stem.as_str() {
        "pwsh" | "powershell" => Some(Kind::PowerShell),
        "bash" => Some(Kind::Bash),
        "zsh" => Some(Kind::Zsh),
        "fish" => Some(Kind::Fish),
        _ => None,
    }
}

fn powershell_runs_something(arg: &str) -> bool {
    let arg = arg.to_ascii_lowercase();
    let prefix_of = |word: &str| arg.len() >= 2 && word.starts_with(arg.as_str());
    prefix_of("-command")
        || prefix_of("-file")
        || matches!(arg.as_str(), "-e" | "-ec")
        || (arg.len() >= 3 && "-encodedcommand".starts_with(arg.as_str()))
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn utf16_base64(text: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                TABLE[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

impl ShellCommand {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn with_integration(mut self, dir: &Path) -> Self {
        match kind(&self.program) {
            Some(Kind::PowerShell) if !self.args.iter().any(|a| powershell_runs_something(a)) => {
                self.args.push("-NoExit".into());
                self.args.push("-EncodedCommand".into());
                self.args.push(utf16_base64(PWSH));
            }
            Some(Kind::Bash)
                if self
                    .args
                    .iter()
                    .all(|a| matches!(a.as_str(), "-l" | "--login" | "-i")) =>
            {
                let login = self.args.iter().any(|a| a != "-i");
                self.args = vec![
                    "--rcfile".into(),
                    slashes(&dir.join("argus.bash")),
                    "-i".into(),
                ];
                if login {
                    self = self.env("ARGUS_BASH_LOGIN", "1");
                }
            }
            Some(Kind::Zsh) => {
                if let Ok(user) = std::env::var("ZDOTDIR") {
                    self = self.env("ARGUS_USER_ZDOTDIR", user);
                }
                self = self.env("ZDOTDIR", slashes(&dir.join("zsh")));
            }
            Some(Kind::Fish) => {
                let path = slashes(&dir.join("argus.fish")).replace('\'', "\\'");
                self.args.push("--init-command".into());
                self.args.push(format!("source '{path}'"));
            }
            _ => {}
        }
        self
    }

    // PowerShell's line editor pastes on Ctrl+V itself.
    pub fn pastes_on_ctrl_v(&self) -> bool {
        let name = self.program.rsplit(['/', '\\']).next().unwrap_or_default();
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        matches!(stem.to_ascii_lowercase().as_str(), "pwsh" | "powershell")
    }

    pub fn default_shell() -> Self {
        if cfg!(windows) {
            let program = find_in_path("pwsh.exe").map_or_else(
                || "powershell.exe".to_owned(),
                |p| p.to_string_lossy().into_owned(),
            );
            Self::new(program).arg("-NoLogo")
        } else {
            let program = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/bin/sh".to_owned());
            Self::new(program).arg("-l")
        }
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| is_file(candidate))
}

fn is_file(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_powershell_pastes_on_ctrl_v() {
        assert!(ShellCommand::new("powershell.exe").pastes_on_ctrl_v());
        assert!(ShellCommand::new(r"C:\Program Files\PowerShell\7\PWSH.EXE").pastes_on_ctrl_v());
        assert!(!ShellCommand::new("cmd.exe").pastes_on_ctrl_v());
        assert!(!ShellCommand::new("/bin/bash").pastes_on_ctrl_v());
    }

    #[test]
    fn powershell_gets_the_script_unless_it_already_runs_one() {
        let dir = Path::new("/home/me/.argus/shell");
        let shell = ShellCommand::new("pwsh.exe")
            .arg("-NoLogo")
            .with_integration(dir);
        assert_eq!(shell.args[..3], ["-NoLogo", "-NoExit", "-EncodedCommand"]);
        assert_eq!(shell.args[3], utf16_base64(PWSH));
        for runs in [
            "-c",
            "-Command",
            "-File",
            "-f",
            "-ec",
            "-EncodedCommand",
            "-enc",
        ] {
            let shell = ShellCommand::new("powershell")
                .arg(runs)
                .arg("x")
                .with_integration(dir);
            assert_eq!(shell.args.len(), 2, "{runs}");
        }
        let policy = ShellCommand::new("pwsh")
            .arg("-ExecutionPolicy")
            .arg("Bypass");
        assert_eq!(policy.with_integration(dir).args.len(), 5);
    }

    #[test]
    fn utf16_base64_matches_powershell_encoding() {
        assert_eq!(utf16_base64("dir"), "ZABpAHIA");
        assert_eq!(utf16_base64("a"), "YQA=");
    }

    #[test]
    fn posix_shells_load_their_script_and_keep_login_semantics() {
        let dir = Path::new("/home/me/.argus/shell");
        let bash = ShellCommand::new("/bin/bash")
            .arg("-l")
            .with_integration(dir);
        assert_eq!(
            bash.args,
            ["--rcfile", "/home/me/.argus/shell/argus.bash", "-i"]
        );
        assert!(bash.env.contains(&("ARGUS_BASH_LOGIN".into(), "1".into())));
        let script = ShellCommand::new("bash")
            .arg("build.sh")
            .with_integration(dir);
        assert_eq!(script.args, ["build.sh"]);
        let zsh = ShellCommand::new("/usr/bin/zsh")
            .arg("-l")
            .with_integration(dir);
        assert_eq!(zsh.args, ["-l"]);
        assert!(
            zsh.env
                .contains(&("ZDOTDIR".into(), "/home/me/.argus/shell/zsh".into()))
        );
        let fish = ShellCommand::new("fish").with_integration(dir);
        assert_eq!(
            fish.args,
            [
                "--init-command",
                "source '/home/me/.argus/shell/argus.fish'"
            ]
        );
        let cmd = ShellCommand::new("cmd.exe").with_integration(dir);
        assert!(cmd.args.is_empty() && cmd.env.is_empty());
    }

    #[test]
    fn installing_writes_every_script_once() {
        let dir = std::env::temp_dir().join(format!("argus-shell-{}", std::process::id()));
        install_integration(&dir).unwrap();
        assert!(dir.join("zsh").join(".zshrc").is_file());
        assert!(dir.join("argus.bash").is_file());
        install_integration(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
