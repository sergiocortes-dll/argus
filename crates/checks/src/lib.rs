mod base;
mod browser;
mod config;
mod journey;
mod report;

use std::hash::BuildHasher;
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use agent_infra::{Background, run_process, shell};
use anyhow::{Context, Result, anyhow, bail};
use llm::Cancel;

use base::{Changes, Copy};
use browser::{Browser, Page};
use journey::{Journey, Step};

pub use browser::find_browser;
pub use config::{
    CHECKS_DIR, Command, Config, JOURNEYS_DIR, Setup, Web, load, parse, path, propose,
};
pub use report::{Before, Check, Kind, Report, Shot, Status};

pub const REPORT: &str = "report.json";

pub(crate) fn address(url: &str) -> Result<(String, u16)> {
    let rest = url
        .strip_prefix("http://")
        .with_context(|| format!("{url}: the url starts with http://"))?;
    let authority = rest.split('/').next().unwrap_or_default();
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !port.ends_with(']') => {
            (host, port.parse().with_context(|| format!("{url}: port"))?)
        }
        _ => (authority, 80),
    };
    if host.contains('@') {
        bail!("{url}: the url has no user");
    }
    Ok((host.to_string(), port))
}

fn environment(cmd: &mut std::process::Command, dir: &Path) {
    cmd.current_dir(dir)
        .env("CI", "1")
        .env("PYTHONDONTWRITEBYTECODE", "1");
}

fn command(run: &str, dir: &Path, timeout: u64, cancel: &Cancel) -> Result<String, String> {
    let mut cmd = shell(run);
    environment(&mut cmd, dir);
    run_process(cmd, Duration::from_secs(timeout), cancel)
}

fn set_up(config: &Config, dir: &Path, cancel: &Cancel) -> Result<()> {
    let Some(setup) = &config.setup else {
        return Ok(());
    };
    if setup.unless.as_ref().is_some_and(|p| dir.join(p).exists()) {
        return Ok(());
    }
    command(&setup.run, dir, 1800, cancel)
        .map(drop)
        .map_err(|output| anyhow!("setup failed: {output}"))
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_string()
}

fn run_command(kind: Kind, item: &Command, dir: &Path, cancel: &Cancel) -> Check {
    let started = Instant::now();
    let result = command(&item.run, dir, item.timeout_secs, cancel);
    let (status, reason, details) = match result {
        Ok(output) => (Status::Passed, String::new(), output),
        Err(output) => (Status::Failed, first_line(&output), output),
    };
    Check {
        kind,
        name: item.name.clone(),
        status,
        reason,
        details,
        secs: started.elapsed().as_secs(),
        shots: Vec::new(),
        before: None,
    }
}

struct Server {
    process: Background,
    url: String,
    log: PathBuf,
}

impl Server {
    fn start(web: &Web, dir: &Path, log: PathBuf) -> Result<Self> {
        // Another program can take a free port before the app does, so a busy one is changed for another.
        let busy = |port: &u16| {
            let target = address(&web.url.replace("{port}", &port.to_string()));
            target.is_ok_and(|(host, port)| reachable(&(plain(&host), port)))
        };
        let mut port = free_port()?;
        for _ in 0..5 {
            if !web.url.contains("{port}") || !busy(&port) {
                break;
            }
            port = free_port()?;
        }
        let fixed = |text: &str| text.replace("{port}", &port.to_string());
        let mut cmd = shell(&fixed(&web.run));
        environment(&mut cmd, dir);
        cmd.env("PORT", port.to_string());
        let url = fixed(&web.url);
        let (host, port) = address(&url)?;
        let target = (plain(&host), port);
        if reachable(&target) {
            bail!("something else already answers at {url}");
        }
        let mut server = Self {
            process: Background::start(cmd, &log)?,
            url,
            log,
        };
        let started = Instant::now();
        while !reachable(&target) {
            let ended = server.process.ended();
            if ended || started.elapsed() > Duration::from_secs(web.ready_secs) {
                let what = if ended {
                    "the app closed before it answered".to_string()
                } else {
                    format!("the app did not answer in {} s", web.ready_secs)
                };
                bail!("{what} at {}\n{}", server.url, server.tail());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_millis(100));
        if server.process.ended() {
            bail!(
                "the app closed and something else answers at {}\n{}",
                server.url,
                server.tail()
            );
        }
        Ok(server)
    }

    fn tail(&self) -> String {
        let log = std::fs::read(&self.log).unwrap_or_default();
        let log = String::from_utf8_lossy(&log).into_owned();
        let lines: Vec<&str> = log.lines().collect();
        lines[lines.len().saturating_sub(20)..].join("\n")
    }
}

// Taken at random: the system hands out its free ports in order, so two checks at once would get the same one.
fn free_port() -> Result<u16> {
    let random = || std::hash::RandomState::new().hash_one(0) % 40_000;
    (0..50)
        .map(|_| 20_000 + random() as u16)
        .find(|port| TcpListener::bind(("127.0.0.1", *port)).is_ok())
        .context("no free port for the app")
}

fn reachable(target: &(String, u16)) -> bool {
    let addresses = (target.0.as_str(), target.1).to_socket_addrs();
    addresses
        .into_iter()
        .flatten()
        .filter_map(|a| TcpStream::connect_timeout(&a, Duration::from_millis(500)).ok())
        // A connection to a free port can end up talking to itself.
        .any(|stream| stream.local_addr().ok() != stream.peer_addr().ok())
}

fn plain(host: &str) -> String {
    host.trim_matches(['[', ']']).to_string()
}

struct Walk {
    failure: Option<(String, String)>,
    shots: Vec<Shot>,
}

fn slug(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect()
}

fn walk(
    browser: &mut Browser,
    web: &Web,
    url: &str,
    journey: &Journey,
    evidence: &Path,
    prefix: &str,
) -> Walk {
    let mut walk = Walk {
        failure: None,
        shots: Vec::new(),
    };
    let mut page = match browser.page(url, web) {
        Ok(page) => page,
        Err(error) => {
            walk.failure = Some((format!("{error:#}"), String::new()));
            return walk;
        }
    };
    let mut shoot = |page: &mut Page<'_>, name: &str| -> Result<()> {
        let file = format!("{prefix}{}-{}.png", slug(&journey.name), slug(name));
        page.shot(&evidence.join(&file))?;
        walk.shots.push(Shot {
            name: name.to_string(),
            file,
        });
        Ok(())
    };
    for line in &journey.lines {
        let done = match &line.step {
            Step::Open(path) => page.open(path),
            Step::Click(target) => page.click(target),
            Step::Fill(field, value) => page.fill(field, value),
            Step::Choose(field, value) => page.choose(field, value),
            Step::Type(text) => page.type_text(text),
            Step::Press(key) => page.press(key),
            Step::Expect(text) => page.expect(text, true),
            Step::ExpectNot(text) => page.expect(text, false),
            Step::ExpectAt(target, text) => page.expect_at(target, text),
            Step::Size(width, height) => page.size(*width, *height),
            Step::Shot(name) => shoot(&mut page, name),
        };
        let done = done.and_then(|()| match page.errors.first() {
            Some(error) if !journey.allow_errors => bail!("the page threw an error: {error}"),
            _ => Ok(()),
        });
        if let Err(error) = done {
            let reason = format!("line {}, `{}`: {error:#}", line.number, line.text);
            let details = page.describe();
            let _ = shoot(&mut page, "failed");
            walk.failure = Some((reason, details));
            return walk;
        }
    }
    let _ = shoot(&mut page, "end");
    walk
}

fn blank(name: &str, status: Status, reason: String) -> Check {
    Check {
        kind: Kind::App,
        name: name.to_string(),
        status,
        reason,
        details: String::new(),
        secs: 0,
        shots: Vec::new(),
        before: None,
    }
}

fn journey_files(dir: &Path, web: &Web) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir.join(&web.journeys))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == journey::EXTENSION))
        .collect();
    paths.sort();
    paths
}

struct Visit<'a> {
    web: &'a Web,
    dir: &'a Path,
    evidence: &'a Path,
    prefix: &'a str,
}

fn visit(at: &Visit<'_>, journeys: &[Journey]) -> Vec<Check> {
    let all = |status, reason: &str, details: &str| {
        let checks = journeys.iter().map(|journey| {
            let mut check = blank(&journey.name, status, reason.to_string());
            check.details = details.to_string();
            check
        });
        checks.collect()
    };
    let Some(program) = find_browser() else {
        let reason = "Argus needs Chrome, Edge or Chromium; ARGUS_BROWSER can name one";
        return all(Status::NotChecked, reason, "");
    };
    let log = at
        .evidence
        .join(format!("{}{}.log", at.prefix, slug(&at.web.name)));
    let server = match Server::start(at.web, at.dir, log) {
        Ok(server) => server,
        Err(error) => {
            let text = format!("{error:#}");
            return all(Status::Failed, &first_line(&text), &text);
        }
    };
    let mut browser = match Browser::start(&program) {
        Ok(browser) => browser,
        Err(error) => return all(Status::NotChecked, &format!("{error:#}"), ""),
    };
    let mut checks = Vec::new();
    for journey in journeys {
        let started = Instant::now();
        let walk = walk(
            &mut browser,
            at.web,
            &server.url,
            journey,
            at.evidence,
            at.prefix,
        );
        let status = if walk.failure.is_some() {
            Status::Failed
        } else {
            Status::Passed
        };
        let mut check = blank(&journey.name, status, String::new());
        if let Some((reason, details)) = walk.failure {
            check.reason = reason;
            check.details = format!(
                "{}\n{details}\nThe app printed:\n{}",
                check.reason,
                server.tail()
            );
        }
        check.secs = started.elapsed().as_secs();
        check.shots = walk.shots;
        checks.push(check);
    }
    checks
}

fn load_journeys(dir: &Path, web: &Web) -> (Vec<Journey>, Vec<Check>) {
    let mut journeys = Vec::new();
    let mut checks = Vec::new();
    for path in journey_files(dir, web) {
        match journey::load(&path) {
            Ok(journey) => journeys.push(journey),
            Err(error) => {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                checks.push(blank(&name, Status::Failed, format!("{error:#}")));
            }
        }
    }
    (journeys, checks)
}

fn journey_path(web: &Web, name: &str) -> String {
    let dir = web.journeys.trim_start_matches("./").trim_end_matches('/');
    format!("{dir}/{name}.{}", journey::EXTENSION)
}

struct Session<'a> {
    config: &'a Config,
    dir: &'a Path,
    evidence: &'a Path,
    cancel: &'a Cancel,
    changes: Changes,
}

// A check that passed and that the change brings: it should fail on the last commit.
enum Proof<'a> {
    Tests(usize, &'a Command, Vec<String>),
    Journeys(usize, &'a Web, Vec<Journey>),
}

// Runs every check of `config` on `dir` and leaves the report and the screenshots in `evidence`.
pub fn run(config: &Config, dir: &Path, evidence: &Path, cancel: &Cancel) -> Result<Report> {
    std::fs::create_dir_all(evidence)?;
    let session = Session {
        config,
        dir,
        evidence,
        cancel,
        changes: Changes::read(dir)?,
    };
    let mut report = Report::default();
    if let Err(error) = set_up(config, dir, cancel) {
        let text = format!("{error:#}");
        let mut check = blank("setup", Status::Failed, first_line(&text));
        check.kind = Kind::Code;
        check.details = text;
        report.checks.push(check);
        save(&report, evidence)?;
        return Ok(report);
    }
    let mut proofs = Vec::new();
    for item in &config.code {
        let check = run_command(Kind::Code, item, dir, cancel);
        report.checks.push(check);
    }
    for item in &config.tests {
        let changed = session.changed_tests(item);
        proofs.push(Proof::Tests(report.checks.len(), item, changed));
        let check = run_command(Kind::Tests, item, dir, cancel);
        report.checks.push(check);
    }
    for web in &config.web {
        let (journeys, broken) = load_journeys(dir, web);
        let bad = !broken.is_empty();
        report.checks.extend(broken);
        if journeys.is_empty() {
            if !bad {
                let reason = format!("there are no journeys in {}", web.journeys);
                report
                    .checks
                    .push(blank(&web.name, Status::NotChecked, reason));
            }
            continue;
        }
        let at = Visit {
            web,
            dir,
            evidence,
            prefix: "",
        };
        let first = report.checks.len();
        report.checks.extend(visit(&at, &journeys));
        proofs.push(Proof::Journeys(first, web, journeys));
    }
    session.prove(proofs, &mut report);
    session.note(&mut report);
    save(&report, evidence)?;
    Ok(report)
}

fn save(report: &Report, evidence: &Path) -> Result<()> {
    let json = serde_json::to_string_pretty(report)?;
    std::fs::write(evidence.join(REPORT), json)?;
    Ok(())
}

impl Session<'_> {
    fn changed_tests(&self, item: &Command) -> Vec<String> {
        let tests = |name: &&String| item.files.iter().any(|p| base::matches(p, name));
        self.changes.written().filter(tests).cloned().collect()
    }

    fn prove(&self, proofs: Vec<Proof<'_>>, report: &mut Report) {
        let mut wanted = Vec::new();
        for proof in proofs {
            match proof {
                Proof::Tests(index, item, files)
                    if !files.is_empty() && report.checks[index].status == Status::Passed =>
                {
                    wanted.push(Proof::Tests(index, item, files));
                }
                Proof::Tests(..) => {}
                Proof::Journeys(first, web, journeys) => {
                    for (offset, journey) in journeys.into_iter().enumerate() {
                        let path = journey_path(web, &journey.name);
                        let new = self.changes.written().any(|name| *name == path);
                        if new && report.checks[first + offset].status == Status::Passed {
                            wanted.push(Proof::Journeys(first + offset, web, vec![journey]));
                        }
                    }
                }
            }
        }
        if wanted.is_empty() {
            return;
        }
        let copy = Copy::new(self.dir).and_then(|copy| {
            set_up(self.config, &copy.dir, self.cancel)?;
            Ok(copy)
        });
        for proof in wanted {
            let (index, before) = match (&copy, proof) {
                (Err(error), Proof::Tests(index, ..) | Proof::Journeys(index, ..)) => {
                    let before = Before {
                        status: Status::NotChecked,
                        reason: first_line(&format!("{error:#}")),
                        shots: Vec::new(),
                    };
                    (index, before)
                }
                (Ok(copy), Proof::Tests(index, item, files)) => {
                    (index, self.tests_before(copy, item, &files))
                }
                (Ok(copy), Proof::Journeys(index, web, journeys)) => {
                    let at = Visit {
                        web,
                        dir: &copy.dir,
                        evidence: self.evidence,
                        prefix: "before-",
                    };
                    let check = visit(&at, &journeys).remove(0);
                    (index, before(check))
                }
            };
            report.checks[index].before = Some(before);
        }
    }

    fn tests_before(&self, copy: &Copy, item: &Command, files: &[String]) -> Before {
        for name in files {
            if let Err(error) = copy.bring(self.dir, name) {
                return Before {
                    status: Status::NotChecked,
                    reason: format!("{name}: {error:#}"),
                    shots: Vec::new(),
                };
            }
        }
        let mut before = before(run_command(Kind::Tests, item, &copy.dir, self.cancel));
        if before.status == Status::Failed {
            before.reason = "the new tests need it".into();
        }
        before
    }

    fn note(&self, report: &mut Report) {
        let webs = &self.config.web;
        let is_check = |name: &&String| {
            let test = |item: &Command| item.files.iter().any(|p| base::matches(p, name));
            let journey = |web: &Web| Path::new(name).starts_with(&web.journeys);
            self.config.tests.iter().any(test) || webs.iter().any(journey)
        };
        for (names, what) in [
            (&self.changes.edited, "edits"),
            (&self.changes.removed, "removes"),
        ] {
            let names: Vec<&str> = names.iter().filter(is_check).map(String::as_str).collect();
            if !names.is_empty() {
                report.notes.push(format!(
                    "the change {what} existing checks, look at them: {}",
                    names.join(", ")
                ));
            }
        }
        let Ok(after) = Changes::read(self.dir) else {
            return;
        };
        let known: Vec<&String> = self.changes.written().collect();
        let left: Vec<&str> = after
            .written()
            .filter(|name| !known.contains(name))
            .map(String::as_str)
            .take(10)
            .collect();
        if !left.is_empty() {
            report.notes.push(format!(
                "running the checks changed these files: {}",
                left.join(", ")
            ));
        }
    }
}

fn before(check: Check) -> Before {
    Before {
        status: check.status,
        reason: check.reason,
        shots: check.shots,
    }
}
