use std::time::{Duration, Instant};

use winit::event_loop::{ActiveEventLoop, ControlFlow};

use crate::App;

const TABS: usize = 3;
const QUIET: Duration = Duration::from_secs(3);
const IDLE: Duration = Duration::from_secs(3);
const TIMEOUT: Duration = Duration::from_secs(30);
const TICK: Duration = Duration::from_millis(250);

pub(crate) struct Bench {
    started: Instant,
    first_frame_ms: Option<f64>,
    tabs_opened: bool,
    last_output: Instant,
    outputs: u64,
    idle_from: Option<(Instant, f64, f64)>,
}

impl Bench {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            first_frame_ms: None,
            tabs_opened: false,
            last_output: now,
            outputs: 0,
            idle_from: None,
        }
    }

    pub(crate) fn first_frame(&mut self) {
        self.first_frame_ms.get_or_insert_with(diag::elapsed_ms);
    }

    pub(crate) fn output(&mut self) {
        self.last_output = Instant::now();
        self.outputs += 1;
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
        if quiet && bench.idle_from.is_none() {
            bench.idle_from = Some((
                now,
                diag::cpu_ms().unwrap_or(f64::NAN),
                diag::rss_mb().unwrap_or(f64::NAN),
            ));
            return;
        }
        let idle_done = bench
            .idle_from
            .is_some_and(|(from, _, _)| now.duration_since(from) >= IDLE);
        if !quiet && bench.idle_from.is_some() {
            bench.idle_from = None;
        }
        if idle_done || timed_out {
            let startup = bench.first_frame_ms.unwrap_or(f64::NAN);
            let (cpu, rss) = match bench.idle_from {
                Some((from, cpu, rss)) => {
                    let spent = diag::cpu_ms().unwrap_or(f64::NAN) - cpu;
                    let wall = now.duration_since(from).as_secs_f64() * 1000.0;
                    (100.0 * spent / wall, rss)
                }
                None => (f64::NAN, diag::rss_mb().unwrap_or(f64::NAN)),
            };
            let tabs = self.workspace.tabs().len();
            let status = if idle_done { "ok" } else { "timeout" };
            let outputs = bench.outputs;
            let quiet_ms = now.duration_since(bench.last_output).as_millis();
            println!(
                "BENCH status={status} first_frame_ms={startup:.1} idle_rss_mb={rss:.1} idle_cpu_pct={cpu:.2} tabs={tabs} outputs={outputs} quiet_ms={quiet_ms}"
            );
            if !idle_done {
                let screen = self.focused_text();
                let lines: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
                for line in &lines[lines.len().saturating_sub(5)..] {
                    println!("BENCH_SCREEN {}", line.trim_end());
                }
            }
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
