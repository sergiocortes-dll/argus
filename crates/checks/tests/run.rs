use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use checks::{Report, Status};
use llm::Cancel;

struct Place(PathBuf);

impl Place {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("argus-checks-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("repo")).unwrap();
        let place = Self(dir);
        place.git(&["init", "-q"]);
        place
    }

    fn repo(&self) -> PathBuf {
        self.0.join("repo")
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.repo().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn git(&self, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(self.repo())
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "core.autocrlf=false", "-c", "commit.gpgsign=false"])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    }

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", "x"]);
    }

    fn check(&self, config: &str) -> Report {
        let config = checks::parse(config).unwrap();
        let evidence = self.0.join("evidence");
        checks::run(&config, &self.repo(), &evidence, &Cancel::default()).unwrap()
    }

    fn evidence(&self, file: &str) -> PathBuf {
        self.0.join("evidence").join(file)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn read(file: &str) -> String {
    if cfg!(windows) {
        format!("if ((Get-Content {file}) -ne 'good') {{ 'it is bad'; exit 3 }}")
    } else {
        format!("[ \"$(cat {file})\" = good ] || {{ echo it is bad; exit 3; }}")
    }
}

#[test]
fn commands_pass_or_fail_and_new_tests_run_without_the_change() {
    let place = Place::new("commands");
    place.write("code.txt", "bad\n");
    place.write("old.test", "x\n");
    place.commit();
    let run = if cfg!(windows) {
        "if (Test-Path new.test) { if ((Get-Content code.txt) -ne 'good') { 'it is bad'; exit 3 } }"
    } else {
        "[ ! -e new.test ] || [ \"$(cat code.txt)\" = good ] || { echo it is bad; exit 3; }"
    };
    let config = format!(
        "[[code]]\nname = 'lint'\nrun = '''{}'''\n[[tests]]\nname = 'unit'\nrun = '''{run}'''\nfiles = ['*.test']",
        read("code.txt")
    );
    let report = place.check(&config);
    assert!(report.failed());
    assert_eq!(report.summary(), "1 passed, 1 failed");
    assert!(report.markdown().contains("it is bad"));
    assert!(report.checks[1].before.is_none());

    place.write("code.txt", "good\n");
    place.write("new.test", "y\n");
    place.write("old.test", "z\n");
    let report = place.check(&config);
    assert!(!report.failed(), "{}", report.markdown());
    let before = report.checks[1].before.as_ref().unwrap();
    assert_eq!(before.status, Status::Failed);
    assert_eq!(report.summary(), "2 passed; 1 fail without this change");
    assert!(
        report.notes[0].contains("edits existing checks"),
        "{:?}",
        report.notes
    );
    assert!(report.notes[0].contains("old.test"));

    place.commit();
    place.write("other.test", "w\n");
    let report = place.check(&config);
    let before = report.checks[1].before.as_ref().unwrap();
    assert_eq!(before.status, Status::Passed);
    assert!(report.markdown().contains("does not prove"));
    assert!(place.evidence(checks::REPORT).is_file());
}

const PAGE: &str = r#"<!doctype html><title>Sum</title>
<style>#veil{position:fixed;inset:0;background:#fff8}</style>
<label>First <input id="a" type="number"></label>
<label>Second <input id="b" type="number"></label>
<label>Kind <select id="k"><option>add</option><option>multiply</option></select></label>
<button id="go">Calculate</button> <button disabled>Print</button>
<button onclick="document.body.insertAdjacentHTML('beforeend', '<div id=veil>Wait</div>')">Block</button>
<button onclick="nope()">Break</button>
<b id="empty"></b><p>Result: <output id="out">none</output></p>
<script>
document.getElementById('go').onclick = () => setTimeout(() => {
  const [a, b] = ['a', 'b'].map((id) => Number(document.getElementById(id).value));
  const k = document.getElementById('k').value;
  document.getElementById('out').textContent = k === 'add' ? a OPERATOR b : a * b;
}, 100);
document.getElementById('b').onkeydown = (e) => { if (e.key === 'Enter') document.getElementById('go').click(); };
</script>"#;

const SUM: &str = "open /\nfill First = 2\nfill Second = 3\nclick Calculate\nexpect-at css:#out = 5\nchoose Kind = multiply\nfill Second = 4\npress Enter\nexpect Result: 8\nexpect-not Result: 5\nsize 400 600\nshot small\n";

fn python() -> &'static str {
    if cfg!(windows) { "python" } else { "python3" }
}

fn web() -> String {
    format!(
        "[[web]]\nname = 'app'\nrun = '{} -m http.server {{port}} --bind 127.0.0.1'\nwait_secs = 1",
        python()
    )
}

fn ready() -> bool {
    let python = Command::new(python()).arg("--version").output();
    let ready = checks::find_browser().is_some() && python.is_ok_and(|o| o.status.success());
    assert!(
        ready || std::env::var_os("CI").is_none(),
        "CI needs a browser and Python"
    );
    ready
}

fn is_png(path: &Path) -> bool {
    fs::read(path).is_ok_and(|bytes| bytes.starts_with(b"\x89PNG") && bytes.len() > 1000)
}

#[test]
fn a_journey_uses_the_app_and_shows_the_fix_before_and_after() {
    if !ready() {
        return;
    }
    let place = Place::new("fix");
    place.write("index.html", &PAGE.replace("OPERATOR", "-"));
    place.commit();
    let report = place.check(&web());
    assert_eq!(report.checks[0].status, Status::NotChecked);
    assert_eq!(report.summary(), "1 not checked");

    place.write(".argus/journeys/sum.journey", SUM);
    let report = place.check(&web());
    let check = &report.checks[0];
    assert_eq!(check.status, Status::Failed);
    assert!(check.reason.contains("line 5"), "{}", check.reason);
    assert!(
        check.reason.contains("\"-1\", not \"5\""),
        "{}",
        check.reason
    );
    assert!(check.details.contains("Calculate"), "{}", check.details);
    assert!(is_png(&place.evidence("sum-failed.png")));

    place.write("index.html", &PAGE.replace("OPERATOR", "+"));
    let report = place.check(&web());
    let check = &report.checks[0];
    assert_eq!(check.status, Status::Passed, "{}", check.details);
    let names: Vec<&str> = check.shots.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["small", "end"]);
    let before = check.before.as_ref().unwrap();
    assert_eq!(before.status, Status::Failed);
    assert!(is_png(&place.evidence(&before.shots[0].file)));
    assert!(is_png(&place.evidence("sum-end.png")));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

#[test]
fn a_journey_fails_where_a_person_could_not_go_on() {
    if !ready() {
        return;
    }
    let place = Place::new("stuck");
    place.write("index.html", &PAGE.replace("OPERATOR", "+"));
    for (name, steps) in [
        ("covered", "click Block\nclick Calculate"),
        ("disabled", "click Print"),
        ("empty", "expect-at css:#empty = 5"),
        ("missing", "click Save"),
        ("option", "choose Kind = divide"),
        ("route", "open /nowhere"),
        ("throws", "click Break"),
        ("unknown", "jump up"),
    ] {
        let text = format!("open /\n{steps}\nexpect Result\n");
        place.write(&format!(".argus/journeys/{name}.journey"), &text);
    }
    place.commit();
    let report = place.check(&web());
    let reason = |name: &str| {
        let check = report.checks.iter().find(|c| c.name == name).unwrap();
        assert_eq!(check.status, Status::Failed, "{name}");
        check.reason.clone()
    };
    for (name, expected) in [
        ("covered", "is covered by div#veil"),
        ("disabled", "is disabled"),
        ("empty", "css:#empty says \"\", not \"5\""),
        ("missing", "nothing visible is called"),
        ("option", "its options are add, multiply"),
        ("route", "answered 404"),
        ("throws", "nope is not defined"),
        ("unknown", "unknown step"),
    ] {
        let reason = reason(name);
        assert!(reason.contains(expected), "{name}: {reason}");
    }
}

#[test]
fn an_app_that_does_not_start_is_a_failure_with_its_log() {
    let place = Place::new("dead");
    place.write(".argus/journeys/a.journey", "open /\nexpect x\n");
    place.commit();
    if checks::find_browser().is_none() {
        return;
    }
    let report = place.check("[[web]]\nname = 'app'\nrun = 'echo no-database; exit 4'");
    let check = &report.checks[0];
    assert_eq!(check.status, Status::Failed);
    assert!(
        check.reason.contains("closed before it answered"),
        "{}",
        check.reason
    );
    assert!(check.details.contains("no-database"), "{}", check.details);
}
