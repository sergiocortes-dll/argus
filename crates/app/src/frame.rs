//! Frame pacing: coalesce damage into at most one frame per display refresh, and stay
//! fully idle (no timers) when nothing changed.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    Idle,
    DrawNow,
    WaitUntil(Instant),
}

pub struct FramePacer {
    interval: Duration,
    last_frame: Option<Instant>,
    dirty: bool,
}

impl FramePacer {
    pub fn new(refresh_millihertz: Option<u32>) -> Self {
        Self {
            interval: interval(refresh_millihertz),
            last_frame: None,
            dirty: false,
        }
    }

    pub fn set_refresh(&mut self, refresh_millihertz: Option<u32>) {
        self.interval = interval(refresh_millihertz);
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn poll(&mut self, now: Instant) -> Pace {
        if !self.dirty {
            return Pace::Idle;
        }
        match self.last_frame.map(|last| last + self.interval) {
            Some(due) if due > now => Pace::WaitUntil(due),
            _ => {
                self.dirty = false;
                Pace::DrawNow
            }
        }
    }

    pub fn frame_drawn(&mut self, now: Instant) {
        self.last_frame = Some(now);
    }
}

fn interval(refresh_millihertz: Option<u32>) -> Duration {
    let mhz = refresh_millihertz.filter(|&r| r > 0).unwrap_or(60_000);
    Duration::from_micros(1_000_000_000 / u64::from(mhz))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_pacer_is_idle() {
        let mut pacer = FramePacer::new(None);
        assert_eq!(pacer.poll(Instant::now()), Pace::Idle);
    }

    #[test]
    fn first_damage_draws_immediately_and_clears() {
        let mut pacer = FramePacer::new(None);
        let now = Instant::now();
        pacer.mark_dirty();
        assert_eq!(pacer.poll(now), Pace::DrawNow);
        assert_eq!(pacer.poll(now), Pace::Idle);
    }

    #[test]
    fn damage_right_after_a_frame_waits_for_the_interval() {
        let mut pacer = FramePacer::new(Some(100_000));
        let start = Instant::now();
        pacer.frame_drawn(start);
        pacer.mark_dirty();
        let due = start + Duration::from_millis(10);
        assert_eq!(pacer.poll(start), Pace::WaitUntil(due));
        assert_eq!(pacer.poll(due), Pace::DrawNow);
    }

    #[test]
    fn unknown_refresh_defaults_to_60_hz() {
        assert_eq!(interval(None), Duration::from_micros(16_666));
        assert_eq!(interval(Some(0)), Duration::from_micros(16_666));
        assert_eq!(interval(Some(144_000)), Duration::from_micros(6_944));
    }
}
