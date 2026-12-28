// Installed as argus.com next to argus.exe. argus.exe is a GUI-subsystem program, so shells
// return to the prompt without waiting for it; PATHEXT runs .com before .exe, and this
// console program waits for argus.exe and passes its exit code back.
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let Ok(this) = std::env::current_exe() else {
        eprintln!("argus: cannot find its own location");
        return ExitCode::FAILURE;
    };
    let exe = this.with_file_name(if cfg!(windows) { "argus.exe" } else { "argus" });
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let mut command = Command::new(&exe);
    command.args(&args);
    if args.is_empty() {
        return match command.spawn() {
            Ok(_) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("argus: cannot start {}: {e}", exe.display());
                ExitCode::FAILURE
            }
        };
    }
    ignore_ctrl_c();
    match command.status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(e) => {
            eprintln!("argus: cannot start {}: {e}", exe.display());
            ExitCode::FAILURE
        }
    }
}

// Ctrl+C reaches every process on the console; argus.exe handles it and this waits for its exit code.
#[cfg(windows)]
#[allow(unsafe_code)]
fn ignore_ctrl_c() {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    // SAFETY: a null handler with TRUE only makes this process ignore Ctrl+C.
    unsafe { SetConsoleCtrlHandler(None, 1) };
}

#[cfg(not(windows))]
fn ignore_ctrl_c() {}
