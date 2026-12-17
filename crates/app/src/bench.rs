use std::time::{Duration, Instant};

use winit::event_loop::{ActiveEventLoop, ControlFlow};

use crate::App;

const TABS: usize = 3;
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
    pub(crate) fn bench_tick(&mut self) {
        let Some(bench) = self.bench.as_mut().filter(|_| !self.quit) else {
            return;
        };
        let now = Instant::now();
        if bench.first_frame_ms.is_some() && !bench.tabs_opened {
            bench.tabs_opened = true;
            bench.last_output = now;
            for _ in 1..TABS {
                self.new_tab();
            }
            return;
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
        }
    }

    pub(crate) fn bench_wait(&self, event_loop: &ActiveEventLoop) {
        if self.bench.is_none() {
            return;
        }
        let tick = Instant::now() + TICK;
        let due = match event_loop.control_flow() {
            ControlFlow::WaitUntil(due) => due.min(tick),
            _ => tick,
        };
        event_loop.set_control_flow(ControlFlow::WaitUntil(due));
    }
}
