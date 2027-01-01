use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use pipelines::{State, Status};
use serde::{Deserialize, Serialize};
use teams_application::{Check, CheckState, PullState, ReviewComment};
use teams_domain::TeamName;

use crate::config::Settings;
use crate::teams::Env;

pub(crate) const EVERY: std::time::Duration = std::time::Duration::from_secs(60);
const CHECK_TRIES: u32 = 2;
// Checks can take a moment to appear after a push.
const QUIET_LOOKS: u32 = 3;
// The host may not say that something changed, so everything is read again now and then.
const FULL_LOOK: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Phase {
    Looking,
    Working,
    Ready,
    Stuck,
    Ended,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Watch {
    pub run: String,
    pub url: String,
    pub repo: String,
    pub phase: Phase,
    pub note: String,
    #[serde(default)]
    head: String,
    #[serde(default)]
    stamp: String,
    #[serde(default)]
    settled: bool,
    #[serde(default)]
    looks: u32,
    #[serde(default)]
    seen: Vec<String>,
    #[serde(default)]
    check_tries: u32,
}

impl Watch {
    pub(crate) fn number(&self) -> &str {
        teams_application::pull_request_number(&self.url).unwrap_or_default()
    }

    fn set(&mut self, phase: Phase, note: impl Into<String>) {
        self.phase = phase;
        self.note = note.into();
    }
}

fn dir(root: &Path) -> PathBuf {
    pipelines::pipelines_dir(root).join("watch")
}

fn file(root: &Path, watch: &Watch) -> PathBuf {
    dir(root).join(format!("{}-{}.json", watch.repo, watch.number()))
}

fn save(root: &Path, watch: &Watch) -> Result<()> {
    std::fs::create_dir_all(dir(root))?;
    let path = file(root, watch);
    let new = path.with_extension("json.tmp");
    std::fs::write(&new, serde_json::to_vec_pretty(watch)?)?;
    std::fs::rename(&new, &path).with_context(|| format!("write {}", path.display()))
}

pub(crate) fn list(root: &Path) -> Vec<Watch> {
    let entries = std::fs::read_dir(dir(root)).into_iter().flatten().flatten();
    let paths = entries.map(|entry| entry.path());
    let mut found: Vec<Watch> = paths
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter_map(|path| serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok())
        .collect();
    found.sort_by(|a: &Watch, b| a.url.cmp(&b.url));
    found
}

// Starts to look after the pull request of a run.
pub(crate) fn add(root: &Path, state: &State) -> Result<Watch> {
    let (url, repo) = crate::pipeline::delivered_pr(state)
        .with_context(|| format!("run {} has not delivered a pull request", state.id))?;
    teams_application::pull_request_number(url)
        .with_context(|| format!("cannot read the pull request number from {url}"))?;
    let watch = Watch {
        run: state.id.clone(),
        url: url.to_string(),
        repo: repo.to_string(),
        phase: Phase::Looking,
        note: "Waiting for comments and checks".into(),
        head: String::new(),
        stamp: String::new(),
        settled: false,
        looks: 0,
        seen: Vec::new(),
        check_tries: 0,
    };
    save(root, &watch)?;
    Ok(watch)
}

const STOPPED: &str = "You stopped watching it";

pub(crate) fn stop(root: &Path, run: &str) -> Result<()> {
    let found = list(root).into_iter().find(|watch| watch.run == run);
    let mut watch = found.with_context(|| format!("the pull request of {run} is not watched"))?;
    watch.set(Phase::Ended, STOPPED);
    save(root, &watch)
}

// A new delivery on the same pull request goes on with the newest run, unless the person stopped it.
pub(crate) fn delivered(root: &Path, state: &State) -> Result<()> {
    let Some((url, _)) = crate::pipeline::delivered_pr(state) else {
        return Ok(());
    };
    let old = list(root).into_iter().find(|watch| watch.url == url);
    if old.is_none_or(|old| old.run != state.id && old.note != STOPPED) {
        add(root, state)?;
    }
    Ok(())
}

enum Next {
    Nothing,
    Answer(Vec<ReviewComment>, Vec<Check>),
}

fn names(checks: &[Check]) -> String {
    let names: Vec<&str> = checks.iter().map(|check| check.name.as_str()).collect();
    names.join(", ")
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

// Decides from what the host says; the comments already answered are not among these.
fn judge(watch: &mut Watch, comments: Vec<ReviewComment>, checks: Vec<Check>) -> Next {
    let (members, strangers): (Vec<_>, Vec<_>) = comments.into_iter().partition(|c| c.member);
    let of = |state: CheckState| checks.iter().filter(move |check| check.state == state);
    let running = of(CheckState::Running).count();
    let failed: Vec<Check> = of(CheckState::Failed).cloned().collect();
    watch.settled = running == 0 && (!checks.is_empty() || watch.looks >= QUIET_LOOKS);
    if !members.is_empty() {
        let ids: Vec<String> = members.iter().map(|comment| comment.id.clone()).collect();
        // A review often comes in several comments: wait until nobody adds another.
        if watch.seen != ids {
            watch.seen = ids;
            let count = plural(members.len(), "new comment", "new comments");
            watch.set(Phase::Looking, count);
            return Next::Nothing;
        }
        watch.seen.clear();
        watch.check_tries = 0;
        let failed = if running == 0 { failed } else { Vec::new() };
        return Next::Answer(members, failed);
    }
    watch.seen.clear();
    if running > 0 || !watch.settled {
        watch.set(Phase::Looking, "Waiting for its checks");
        return Next::Nothing;
    }
    if !failed.is_empty() {
        if watch.check_tries >= CHECK_TRIES {
            let note = format!(
                "Still fails after {CHECK_TRIES} attempts: {}",
                names(&failed)
            );
            watch.set(Phase::Stuck, note);
            return Next::Nothing;
        }
        watch.check_tries += 1;
        return Next::Answer(Vec::new(), failed);
    }
    watch.check_tries = 0;
    let checks = match checks.is_empty() {
        true => "it has no checks",
        false => "its checks pass",
    };
    let mut note = format!("Nothing left to answer and {checks}: it is yours to merge");
    if !strangers.is_empty() {
        let count = plural(strangers.len(), "comment", "comments");
        note.push_str(&format!(
            ". Read {count} of people outside the repository; nobody answers those until you choose Resolve review comments"
        ));
    }
    watch.set(Phase::Ready, note);
    Next::Nothing
}

fn look(env: &Env, team: &TeamName, watch: &mut Watch, state: &State) -> Result<Next> {
    let store = teams_infra::FsTeamStore::open(&env.home)?;
    let number = watch.number().to_string();
    let pull =
        teams_application::watch(&store, &env.secrets, &env.hosts, team, &watch.repo, &number)?;
    let status = pull.status()?;
    match status.state {
        PullState::Open => {}
        PullState::Merged => {
            watch.set(Phase::Ended, "Merged");
            return Ok(Next::Nothing);
        }
        PullState::Closed => {
            watch.set(Phase::Ended, "Closed without merging");
            return Ok(Next::Nothing);
        }
    }
    if watch.head != status.head {
        watch.looks = 0;
        watch.settled = false;
    }
    let moved = watch.head != status.head || watch.stamp != status.stamp;
    watch.looks += 1;
    if !moved && watch.settled && watch.seen.is_empty() && !watch.looks.is_multiple_of(FULL_LOOK) {
        return Ok(Next::Nothing);
    }
    let handled = crate::pipeline::handled(&store, team, state, &watch.repo, &number);
    let mut comments = pull.comments()?;
    comments.retain(|comment| !handled.contains(&comment.id));
    let checks = pull.checks(&status.head)?;
    watch.head = status.head;
    watch.stamp = status.stamp;
    Ok(judge(watch, comments, checks))
}

fn stand(watch: &mut Watch, state: &State, pipeline: Option<&pipelines::Pipeline>) -> bool {
    match state.status {
        Status::Done => return true,
        Status::Running => watch.set(Phase::Working, "The team is working on it"),
        Status::Waiting => {
            let gate = pipeline.and_then(|pipeline| state.gate(pipeline));
            watch.set(Phase::Stuck, gate.unwrap_or_default());
        }
        Status::Failed => {
            let reason = state.reason.clone().unwrap_or_default();
            watch.set(
                Phase::Stuck,
                format!("Could not finish its answer: {reason}"),
            );
        }
        Status::Rejected => watch.set(Phase::Ended, "You rejected its answer"),
    }
    false
}

fn attend(
    env: &Env,
    settings: &Settings,
    (team, root): (&TeamName, &Path),
    watch: &mut Watch,
    comments: &[ReviewComment],
    failed: &[Check],
) -> Result<()> {
    let runs = pipelines::RunStore::new(root);
    let (mut state, claim) = runs.take(&watch.run)?;
    let pipeline = pipelines::find(root, &state.pipeline)?;
    if let Some(folder) = state.folder(&pipeline) {
        teams_infra::GitCli
            .catch_up(&folder)
            .context("its folder cannot be brought up to date with the pull request")?;
    }
    crate::pipeline::reopen(&mut state, &pipeline, comments, failed, true)?;
    runs.save(&state)?;
    let mut about = Vec::new();
    if !comments.is_empty() {
        about.push(plural(comments.len(), "comment", "comments"));
    }
    if !failed.is_empty() {
        about.push(format!("the failed checks {}", names(failed)));
    }
    watch.set(
        Phase::Working,
        format!("The team is working on {}", about.join(" and ")),
    );
    save(root, watch)?;
    println!("{}: {}", watch.url, watch.note);
    let name = team.to_string();
    let mut exec = crate::pipeline::Exec {
        settings,
        env,
        team: &name,
        root,
        interactive: false,
    };
    crate::pipeline::drive(&runs, &pipeline, &mut state, &mut exec, claim)?;
    if stand(watch, &state, Some(&pipeline)) {
        watch.stamp.clear();
        watch.settled = false;
        watch.looks = 0;
        watch.set(Phase::Looking, "Answered; waiting for its checks");
    }
    Ok(())
}

// Looks once at every pull request of a team and answers what is new. Returns what the person should know.
pub(crate) fn tick(env: &Env, settings: &Settings, team: &TeamName) -> Result<Vec<Watch>> {
    use teams_application::TeamStore;
    let store = teams_infra::FsTeamStore::open(&env.home)?;
    let root = store.root(team)?.context("team has no root")?;
    let open: Vec<Watch> = list(&root)
        .into_iter()
        .filter(|watch| watch.phase != Phase::Ended)
        .collect();
    if open.is_empty() {
        return Ok(Vec::new());
    }
    // Another window or terminal is already looking.
    let Some(_lock) = runs::Lock::take(&dir(&root).join("lock"))? else {
        return Ok(Vec::new());
    };
    let runs = pipelines::RunStore::new(&root);
    let mut news = Vec::new();
    for old in open {
        let mut watch = old.clone();
        if let Err(error) = step(env, settings, (team, &root), &mut watch, &runs) {
            // The network comes back by itself, so this is not a reason to call the person.
            watch.note = format!("Could not look at it: {error:#}");
            watch.stamp.clear();
        }
        // Stopped by the person in the meantime.
        let now = list(&root).into_iter().find(|now| now.url == watch.url);
        if now.is_none_or(|now| now.phase == Phase::Ended || now.run != watch.run) {
            continue;
        }
        if watch != old {
            save(&root, &watch)?;
        }
        let calls = matches!(watch.phase, Phase::Ready | Phase::Stuck | Phase::Ended);
        if calls && (watch.phase, &watch.note) != (old.phase, &old.note) {
            news.push(watch);
        }
    }
    Ok(news)
}

fn step(
    env: &Env,
    settings: &Settings,
    (team, root): (&TeamName, &Path),
    watch: &mut Watch,
    runs: &pipelines::RunStore,
) -> Result<()> {
    let state = runs.load(&watch.run)?;
    let pipeline = pipelines::find(root, &state.pipeline).ok();
    if !stand(watch, &state, pipeline.as_ref()) {
        // Once the person decides, everything is read again.
        watch.stamp.clear();
        watch.settled = false;
        return Ok(());
    }
    match look(env, team, watch, &state)? {
        Next::Nothing => Ok(()),
        Next::Answer(comments, failed) => {
            let done = attend(env, settings, (team, root), watch, &comments, &failed);
            if let Err(error) = done {
                watch.set(Phase::Stuck, format!("{error:#}"));
            }
            Ok(())
        }
    }
}

pub(crate) fn every_team(env: &Env, settings: &Settings) -> Vec<(TeamName, Watch)> {
    use teams_application::TeamStore;
    let teams = teams_infra::FsTeamStore::open(&env.home).and_then(|store| store.names());
    let mut news = Vec::new();
    for team in teams.unwrap_or_default() {
        match tick(env, settings, &team) {
            Ok(found) => news.extend(found.into_iter().map(|watch| (team.clone(), watch))),
            Err(error) => log::warn!("pull requests of {team}: {error:#}"),
        }
    }
    news
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch() -> Watch {
        Watch {
            run: "p1".into(),
            url: "https://host/a/b/pull/4".into(),
            repo: "b".into(),
            phase: Phase::Looking,
            note: String::new(),
            head: "abc".into(),
            stamp: String::new(),
            settled: false,
            looks: 1,
            seen: Vec::new(),
            check_tries: 0,
        }
    }

    fn comment(id: &str, member: bool) -> ReviewComment {
        ReviewComment {
            id: id.into(),
            author: "ana".into(),
            path: None,
            line: None,
            body: "rename".into(),
            member,
        }
    }

    fn check(state: CheckState) -> Check {
        Check {
            name: "ci".into(),
            state,
            output: String::new(),
        }
    }

    #[test]
    fn comments_wait_until_the_review_is_complete() {
        let mut w = watch();
        let one = || vec![comment("1", true)];
        let two = || vec![comment("1", true), comment("2", true)];
        assert!(matches!(judge(&mut w, one(), vec![]), Next::Nothing));
        assert!(matches!(judge(&mut w, two(), vec![]), Next::Nothing));
        let next = judge(&mut w, two(), vec![check(CheckState::Running)]);
        assert!(matches!(next, Next::Answer(c, f) if c.len() == 2 && f.is_empty()));
    }

    #[test]
    fn nobody_outside_the_repository_moves_the_agents() {
        let mut w = watch();
        for _ in 0..3 {
            let next = judge(
                &mut w,
                vec![comment("9", false)],
                vec![check(CheckState::Passed)],
            );
            assert!(matches!(next, Next::Nothing));
        }
        assert_eq!(w.phase, Phase::Ready);
        assert!(w.note.contains("1 comment of people outside"));
    }

    #[test]
    fn a_failed_check_is_tried_twice_and_then_left_to_the_person() {
        let mut w = watch();
        let fail = || vec![check(CheckState::Failed)];
        assert!(matches!(
            judge(
                &mut w,
                vec![],
                vec![check(CheckState::Running), check(CheckState::Failed)]
            ),
            Next::Nothing
        ));
        for _ in 0..CHECK_TRIES {
            assert!(matches!(judge(&mut w, vec![], fail()), Next::Answer(_, f) if f.len() == 1));
        }
        assert!(matches!(judge(&mut w, vec![], fail()), Next::Nothing));
        assert_eq!(w.phase, Phase::Stuck);
        judge(&mut w, vec![], vec![check(CheckState::Passed)]);
        assert_eq!((w.phase, w.check_tries), (Phase::Ready, 0));
    }

    #[test]
    fn a_pull_request_without_checks_is_ready_after_a_while() {
        let mut w = watch();
        judge(&mut w, vec![], vec![]);
        assert_eq!(w.phase, Phase::Looking);
        w.looks = QUIET_LOOKS;
        judge(&mut w, vec![], vec![]);
        assert_eq!(w.phase, Phase::Ready);
        assert!(w.note.contains("no checks"));
    }
}
