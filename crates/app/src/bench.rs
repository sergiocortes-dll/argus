//! `argus --bench`: opens 3 tabs, waits until the shells go quiet, prints one `BENCH` line
//! with startup time and idle memory, and exits. Used by `scripts/bench.sh`.

use std::time::{Duration, Instant};

use winit::event_loop::{ActiveEventLoop, ControlFlow};

use crate::App;

const TABS: usize = 3;
/// No output from any shell for this long counts as idle.
const QUIET: Duration = Duration::from_secs(3);
const TIMEOUT: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_millis(250);

pub(crate) struct Bench {
    started: Instant,
    first_frame_ms: Option<f64>,
    tabs_opened: bool,
    last_output: Instant,
}

impl Bench {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            first_frame_ms: None,
            tabs_opened: false,
            last_output: now,
        }
    }

    pub(crate) fn first_frame(&mut self) {
        self.first_frame_ms.get_or_insert_with(diag::elapsed_ms);
    }

    pub(crate) fn output(&mut self) {
        self.last_output = Instant::now();
    }
}

impl App {
    /// Drives the bench from `about_to_wait`; keeps the loop ticking until it is done.
    pub(crate) fn bench_tick(&mut self, event_loop: &ActiveEventLoop) {
        let Some(bench) = &mut self.bench else {
            return;
        };
        let now = Instant::now();
        if bench.first_frame_ms.is_some() && !bench.tabs_opened {
            bench.tabs_opened = true;
            bench.last_output = now;
            for _ in 1..TABS {
                self.new_tab();
            }
            return self.bench_wait(event_loop, now);
        }
        let quiet = bench.tabs_opened && now.duration_since(bench.last_output) >= QUIET;
        let timed_out = now.duration_since(bench.started) >= TIMEOUT;
        if quiet || timed_out {
            let startup = bench.first_frame_ms.unwrap_or(f64::NAN);
            let rss = diag::rss_mb().unwrap_or(f64::NAN);
            let tabs = self.workspace.tabs().len();
            let status = if quiet { "ok" } else { "timeout" };
            println!(
                "BENCH status={status} first_frame_ms={startup:.1} idle_rss_mb={rss:.1} tabs={tabs}"
            );
            self.quit = true;
            event_loop.exit();
            return;
        }
        self.bench_wait(event_loop, now);
    }

    fn bench_wait(&self, event_loop: &ActiveEventLoop, now: Instant) {
        let tick = now + TICK;
        let due = match event_loop.control_flow() {
            ControlFlow::WaitUntil(due) => due.min(tick),
            _ => tick,
        };
        event_loop.set_control_flow(ControlFlow::WaitUntil(due));
    }
}
