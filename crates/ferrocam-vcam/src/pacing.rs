//! Holding the virtual camera to 30 fps: Frame Server asks for samples as fast
//! as it can (the spike measured 160-215 fps), so each request waits out the
//! rest of the current frame slot.

use std::time::Duration;

/// One frame at 30 fps, in 100 ns units (also the sample duration).
pub const FRAME_100NS: i64 = 333_333;

/// Reserve the next 30 fps slot at or after `now` and return its time. Safe
/// when Frame Server keeps several requests outstanding on different threads:
/// each gets its own slot. Slots never run more than three frames ahead.
pub fn reserve_slot(last: &std::sync::atomic::AtomicI64, now_100ns: i64) -> i64 {
    use std::sync::atomic::Ordering;
    let pick = |prev: i64| {
        if prev == 0 {
            now_100ns
        } else {
            (prev + FRAME_100NS).clamp(now_100ns, now_100ns + 3 * FRAME_100NS)
        }
    };
    match last.try_update(Ordering::AcqRel, Ordering::Acquire, |prev| Some(pick(prev))) {
        Ok(prev) | Err(prev) => pick(prev),
    }
}

/// How long to wait before serving a sample, given when the previous one was
/// served (`MFGetSystemTime` units). Never more than one frame.
pub fn pace_delay(last_100ns: Option<i64>, now_100ns: i64) -> Duration {
    let Some(last) = last_100ns else {
        return Duration::ZERO;
    };
    let remaining = (FRAME_100NS - (now_100ns - last)).clamp(0, FRAME_100NS);
    Duration::from_nanos(remaining as u64 * 100)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn first_request_does_not_wait() {
        assert_eq!(pace_delay(None, 1_000_000), Duration::ZERO);
    }

    #[test]
    fn early_request_waits_out_the_slot() {
        assert_eq!(
            pace_delay(Some(1_000_000), 1_000_000 + 133_333),
            Duration::from_nanos(200_000 * 100)
        );
    }

    #[test]
    fn late_request_does_not_wait() {
        assert_eq!(
            pace_delay(Some(1_000_000), 1_000_000 + 400_000),
            Duration::ZERO
        );
    }

    #[test]
    fn clock_going_backwards_waits_at_most_one_frame() {
        assert_eq!(
            pace_delay(Some(5_000_000), 1_000_000),
            Duration::from_nanos(FRAME_100NS as u64 * 100)
        );
    }
}

#[cfg(test)]
mod slot_tests {
    use super::*;
    use std::sync::atomic::AtomicI64;

    #[test]
    fn first_reservation_is_now() {
        let last = AtomicI64::new(0);
        assert_eq!(reserve_slot(&last, 5_000_000), 5_000_000);
    }

    #[test]
    fn concurrent_requests_get_consecutive_slots() {
        let last = AtomicI64::new(0);
        let a = reserve_slot(&last, 5_000_000);
        let b = reserve_slot(&last, 5_000_000);
        assert_eq!(b - a, FRAME_100NS);
    }

    #[test]
    fn late_request_is_served_now() {
        let last = AtomicI64::new(1_000_000);
        assert_eq!(reserve_slot(&last, 9_000_000), 9_000_000);
    }

    #[test]
    fn slots_never_run_more_than_three_frames_ahead() {
        let last = AtomicI64::new(5_000_000 + 10 * FRAME_100NS);
        assert_eq!(reserve_slot(&last, 5_000_000), 5_000_000 + 3 * FRAME_100NS);
    }
}
