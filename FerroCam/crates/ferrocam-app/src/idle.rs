//! Quitting by itself after a while of not being used.

use std::time::{Duration, Instant};

/// The times on offer, in minutes; 0 is never.
pub const CHOICES: [u32; 5] = [0, 15, 30, 60, 120];

/// A longer gap between checks means the PC was asleep, which isn't idling.
const LONGEST_GAP: Duration = Duration::from_secs(5);

/// How a time reads in the window.
pub fn name(minutes: u32) -> String {
    match minutes {
        0 => "Never".into(),
        60 => "1 hour".into(),
        m if m % 60 == 0 => format!("{} hours", m / 60),
        m => format!("{m} min"),
    }
}

/// Adds up how long FerroCam has gone unused.
#[derive(Default)]
pub struct IdleTimer {
    idle: Duration,
    checked: Option<Instant>,
}

impl IdleTimer {
    /// Call every second or so. True once FerroCam has gone unused for
    /// `minutes` without a break; never for 0.
    pub fn time_is_up(&mut self, in_use: bool, minutes: u32, now: Instant) -> bool {
        let passed = self
            .checked
            .replace(now)
            .map_or(Duration::ZERO, |then| now.saturating_duration_since(then));
        if in_use {
            self.idle = Duration::ZERO;
        } else {
            self.idle += passed.min(LONGEST_GAP);
        }
        minutes != 0 && self.idle >= Duration::from_secs(minutes as u64 * 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Check once a second for `seconds`; the second at which time was up.
    fn run(t: &mut IdleTimer, now: &mut Instant, seconds: u32, in_use: bool) -> Option<u32> {
        (1..=seconds).find(|_| {
            *now += Duration::from_secs(1);
            t.time_is_up(in_use, 15, *now)
        })
    }

    fn started() -> (IdleTimer, Instant) {
        let (mut t, now) = (IdleTimer::default(), Instant::now());
        assert!(!t.time_is_up(false, 15, now));
        (t, now)
    }

    #[test]
    fn time_is_up_after_the_chosen_minutes_unused() {
        let (mut t, mut now) = started();
        assert_eq!(run(&mut t, &mut now, 2000, false), Some(15 * 60));
    }

    #[test]
    fn it_never_quits_while_in_use() {
        let (mut t, mut now) = started();
        assert_eq!(run(&mut t, &mut now, 10_000, true), None);
    }

    #[test]
    fn being_used_starts_the_wait_over() {
        let (mut t, mut now) = started();
        assert_eq!(run(&mut t, &mut now, 14 * 60, false), None);
        assert_eq!(run(&mut t, &mut now, 1, true), None);
        assert_eq!(run(&mut t, &mut now, 2000, false), Some(15 * 60));
    }

    #[test]
    fn sleeping_does_not_count() {
        let (mut t, mut now) = started();
        assert_eq!(run(&mut t, &mut now, 60, false), None);
        now += Duration::from_secs(8 * 3600);
        assert!(!t.time_is_up(false, 15, now), "quit on waking up");
    }

    #[test]
    fn never_means_never() {
        let mut t = IdleTimer::default();
        let mut now = Instant::now();
        for _ in 0..100_000 {
            now += Duration::from_secs(5);
            assert!(!t.time_is_up(false, 0, now));
        }
    }

    #[test]
    fn times_read_naturally() {
        let names = CHOICES.map(name);
        assert_eq!(names, ["Never", "15 min", "30 min", "1 hour", "2 hours"]);
        assert_eq!(name(90), "90 min");
    }
}
