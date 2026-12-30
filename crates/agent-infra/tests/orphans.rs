use std::process::Command;
use std::time::{Duration, Instant};

const CHILD: &str = "ARGUS_TEST_ORPHAN_DIR";

#[test]
fn commands_die_with_the_process_that_started_them() {
    if let Some(dir) = std::env::var_os(CHILD) {
        let (shell, flag, script) = if cfg!(windows) {
            let script = "echo x>started& ping -n 4 127.0.0.1 >nul& echo x>late";
            ("cmd.exe", "/C", script)
        } else {
            let script = "(echo x >started; sleep 3; echo x >late) & wait";
            ("sh", "-c", script)
        };
        let mut command = Command::new(shell);
        command.current_dir(dir).args([flag, script]);
        let _ = agent_infra::run_process(command, Duration::from_secs(30), &llm::Cancel::default());
        return;
    }
    let dir = std::env::temp_dir().join(format!("argus-orphans-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut owner = Command::new(std::env::current_exe().unwrap())
        .env(CHILD, &dir)
        .spawn()
        .unwrap();
    let started = Instant::now();
    while !dir.join("started").exists() {
        assert!(started.elapsed() < Duration::from_secs(20), "never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    owner.kill().unwrap();
    owner.wait().unwrap();
    std::thread::sleep(Duration::from_secs(5));
    assert!(!dir.join("late").exists(), "the command outlived its owner");
    std::fs::remove_dir_all(&dir).unwrap();
}
