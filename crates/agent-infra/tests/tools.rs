use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use agent::{Class, Tool};
use agent_infra::{EditFile, ListDir, ReadFile, RunCommand, Search, Workspace, WriteFile, diff};
use llm::Cancel;
use serde_json::json;

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!(
            "argus-tools-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn workspace(&self) -> Arc<Workspace> {
        Arc::new(Workspace::new(&self.0))
    }

    fn write(&self, name: &str, content: &str) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn go() -> Cancel {
    Cancel::default()
}

#[test]
fn paths_outside_the_workspace_need_approval_to_read() {
    let temp = Temp::new();
    let read = ReadFile(temp.workspace());
    assert_eq!(read.class(&json!({"path": "a.txt"})), Class::Read);
    assert_eq!(read.class(&json!({"path": "sub/../a.txt"})), Class::Read);
    assert_eq!(
        read.class(&json!({"path": "../other.txt"})),
        Class::ReadOutside
    );
    let outside = std::env::temp_dir().join("elsewhere.txt");
    assert_eq!(
        read.class(&json!({"path": outside.to_string_lossy()})),
        Class::ReadOutside
    );
    let sibling = format!("{}-sibling/x", temp.0.to_string_lossy());
    assert_eq!(read.class(&json!({"path": sibling})), Class::ReadOutside);
}

#[test]
fn read_file_numbers_lines_and_pages() {
    let temp = Temp::new();
    temp.write("a.txt", "one\ntwo\nthree\nfour\n");
    let read = ReadFile(temp.workspace());
    assert_eq!(
        read.run(&json!({"path": "a.txt"}), &go()).unwrap(),
        "1\tone\n2\ttwo\n3\tthree\n4\tfour"
    );
    assert_eq!(
        read.run(&json!({"path": "a.txt", "offset": 2, "limit": 2}), &go())
            .unwrap(),
        "2\ttwo\n3\tthree\n[lines 2-3 of 4]"
    );
    assert!(read.run(&json!({"path": "missing.txt"}), &go()).is_err());
    temp.write("bin.dat", "a\0b");
    assert!(
        read.run(&json!({"path": "bin.dat"}), &go())
            .unwrap_err()
            .contains("binary")
    );
}

#[test]
fn list_dir_puts_directories_first() {
    let temp = Temp::new();
    temp.write("b.txt", "");
    temp.write("a.txt", "");
    temp.write("src/main.rs", "");
    let list = ListDir(temp.workspace());
    assert_eq!(list.run(&json!({}), &go()).unwrap(), "src/\na.txt\nb.txt");
}

#[test]
fn search_finds_text_and_skips_build_folders() {
    let temp = Temp::new();
    temp.write("src/lib.rs", "fn main() {}\n// Needle here\n");
    temp.write("target/out.rs", "needle\n");
    temp.write("notes.md", "no match\n");
    let search = Search(temp.workspace());
    assert_eq!(
        search.run(&json!({"text": "Needle"}), &go()).unwrap(),
        "src/lib.rs:2: // Needle here"
    );
    assert_eq!(
        search
            .run(&json!({"text": "needle", "ignore_case": true}), &go())
            .unwrap(),
        "src/lib.rs:2: // Needle here"
    );
    assert_eq!(
        search.run(&json!({"text": "absent"}), &go()).unwrap(),
        "no matches"
    );
}

#[test]
fn write_file_previews_and_creates_folders() {
    let temp = Temp::new();
    let write = WriteFile(temp.workspace());
    let input = json!({"path": "new/dir/f.txt", "content": "a\nb\n"});
    assert_eq!(write.preview(&input).unwrap(), "new file, 2 lines\n+a\n+b");
    write.run(&input, &go()).unwrap();
    assert_eq!(temp.read("new/dir/f.txt"), "a\nb\n");
    let input = json!({"path": "new/dir/f.txt", "content": "a\nc\n"});
    assert_eq!(write.preview(&input).unwrap(), "@@ line 1\n a\n-b\n+c");
    write.run(&input, &go()).unwrap();
    assert_eq!(temp.read("new/dir/f.txt"), "a\nc\n");
    assert_eq!(fs::read_dir(temp.0.join("new/dir")).unwrap().count(), 1);
}

#[test]
fn edit_file_replaces_one_exact_match() {
    let temp = Temp::new();
    temp.write("f.rs", "let a = 1;\nlet b = 2;\nlet a = 1;\n");
    let edit = EditFile(temp.workspace());
    let twice = json!({"path": "f.rs", "old_text": "let a = 1;", "new_text": "let a = 3;"});
    assert!(
        edit.run(&twice, &go())
            .unwrap_err()
            .contains("matches 2 times")
    );
    assert!(edit.preview(&twice).unwrap().starts_with("will fail"));
    let once = json!({"path": "f.rs", "old_text": "let b = 2;", "new_text": "let b = 5;"});
    assert_eq!(
        edit.preview(&once).unwrap(),
        "@@ line 1\n let a = 1;\n-let b = 2;\n+let b = 5;\n let a = 1;"
    );
    edit.run(&once, &go()).unwrap();
    let all =
        json!({"path": "f.rs", "old_text": "a = 1", "new_text": "a = 0", "replace_all": true});
    edit.run(&all, &go()).unwrap();
    assert_eq!(temp.read("f.rs"), "let a = 0;\nlet b = 5;\nlet a = 0;\n");
    let missing = json!({"path": "f.rs", "old_text": "zzz", "new_text": "y"});
    assert!(edit.run(&missing, &go()).unwrap_err().contains("not found"));
}

#[test]
fn edit_file_matches_lf_text_in_a_crlf_file() {
    let temp = Temp::new();
    temp.write("w.txt", "one\r\ntwo\r\nthree\r\n");
    let edit = EditFile(temp.workspace());
    edit.run(
        &json!({"path": "w.txt", "old_text": "one\ntwo", "new_text": "one\n2"}),
        &go(),
    )
    .unwrap();
    assert_eq!(temp.read("w.txt"), "one\r\n2\r\nthree\r\n");
}

#[test]
fn diff_shows_only_the_changed_region() {
    let old = "1\n2\n3\n4\n5\n6\n7\n";
    let new = "1\n2\n3\nX\n5\n6\n7\n";
    assert_eq!(diff(old, new), "@@ line 2\n 2\n 3\n-4\n+X\n 5\n 6");
}

#[test]
fn run_command_reports_exit_code_and_output() {
    let temp = Temp::new();
    temp.write("marker.txt", "");
    let run = RunCommand(temp.workspace());
    let list = if cfg!(windows) {
        "Get-ChildItem -Name"
    } else {
        "ls"
    };
    let out = run.run(&json!({"command": list}), &go()).unwrap();
    assert!(out.starts_with("exit code 0"), "{out}");
    assert!(out.contains("marker.txt"), "{out}");
    let out = run
        .run(&json!({"command": "echo oops; exit 3"}), &go())
        .unwrap_err();
    assert!(out.starts_with("exit code 3"), "{out}");
    assert!(out.contains("oops"), "{out}");
}

#[test]
fn run_command_times_out_and_cancels() {
    let temp = Temp::new();
    let run = RunCommand(temp.workspace());
    let sleep = if cfg!(windows) {
        "Start-Sleep -Seconds 30"
    } else {
        "sleep 30"
    };
    let started = Instant::now();
    let out = run
        .run(&json!({"command": sleep, "timeout_secs": 1}), &go())
        .unwrap_err();
    assert!(out.contains("timed out"), "{out}");
    assert!(started.elapsed() < Duration::from_secs(10));

    let cancel = Cancel::default();
    let trigger = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        trigger.cancel();
    });
    let started = Instant::now();
    let out = run.run(&json!({"command": sleep}), &cancel).unwrap_err();
    assert!(out.contains("cancelled"), "{out}");
    assert!(started.elapsed() < Duration::from_secs(10));
}
