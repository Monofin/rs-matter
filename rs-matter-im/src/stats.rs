//! Report-wait statistics: for every subscription report that carries
//! attribute changes, how long the oldest change waited before the report
//! started, what held it, and how long the report took to be acknowledged.
//!
//! Modified for zigbee-matter-rs: an application that wants per-subscriber
//! figures installs an observer with [`set_report_observer`]. Nothing is
//! recorded, and nothing is kept, without one.

use core::sync::atomic::{AtomicUsize, Ordering};

use crate::utils::timers::{Duration, Instant};

/// What held a change back before its report started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldBy {
    /// An earlier report to the same subscriber was still in flight: a
    /// subscriber gets one report at a time.
    EarlierReport,
    /// The subscription's minimum interval had not passed since its last report.
    MinInterval,
    /// The last report failed, and the retry back-off had not passed.
    RetryBackoff,
    /// No gate: the time it took a reporter to take the subscription up.
    Reporters,
}

impl HeldBy {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::EarlierReport => "earlier report",
            Self::MinInterval => "min interval",
            Self::RetryBackoff => "retry backoff",
            Self::Reporters => "reporters",
        }
    }
}

/// The gates on a subscription's next report, as they stood when it started.
#[derive(Debug, Clone, Copy)]
pub struct Gates {
    /// When the last report to the same subscriber completed ([`Instant::MIN`]: never).
    pub earlier_report_done: Instant,
    /// When the minimum interval since the last report ended ([`Instant::MIN`]: no gate).
    pub min_interval_end: Instant,
    /// When the retry back-off ended ([`Instant::MIN`]: no gate).
    pub retry_end: Instant,
}

impl Gates {
    /// How long each gate held a change recorded at `change` whose report
    /// started at `started`, and the one which held it longest, or
    /// [`HeldBy::Reporters`] when no gate did.
    pub fn hold(&self, change: Instant, started: Instant) -> (HeldBy, Duration) {
        let held = |end: Instant| {
            if end > change {
                end.min(started) - change
            } else {
                Duration::from_ticks(0)
            }
        };

        let mut longest = (HeldBy::Reporters, Duration::from_ticks(0));
        for (by, end) in [
            (HeldBy::EarlierReport, self.earlier_report_done),
            (HeldBy::MinInterval, self.min_interval_end),
            (HeldBy::RetryBackoff, self.retry_end),
        ] {
            let held = held(end);
            if held > longest.1 {
                longest = (by, held);
            }
        }

        if longest.0 == HeldBy::Reporters {
            longest.1 = started.max(change) - change;
        }

        longest
    }
}

/// One subscription report that carried attribute changes.
#[derive(Debug, Clone)]
pub struct ReportWait {
    pub fab_idx: u8,
    pub peer_node_id: u64,
    pub subscription_id: u32,
    /// From when its oldest change was recorded until the report started.
    pub waited: Duration,
    /// What held the change longest, and for how much of `waited`.
    pub held_by: HeldBy,
    pub held_for: Duration,
    /// From the start of the report until the subscriber acknowledged its
    /// last chunk, or until it failed.
    pub sent_and_acknowledged: Duration,
    pub failed: bool,
}

static OBSERVER: AtomicUsize = AtomicUsize::new(0);

/// Install `observer`, called for every report carrying attribute changes, on
/// the reporter's task: it must return quickly and must not block.
pub fn set_report_observer(observer: fn(&ReportWait)) {
    OBSERVER.store(observer as usize, Ordering::Release);
}

pub(crate) fn record(report: &ReportWait) {
    let observer = OBSERVER.load(Ordering::Acquire);
    if observer != 0 {
        // SAFETY: the only non-zero values stored are `fn(&ReportWait)` pointers.
        let observer: fn(&ReportWait) = unsafe { core::mem::transmute(observer) };
        observer(report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> Instant {
        Instant::from_secs(1000 + secs)
    }

    #[test]
    fn the_gate_ending_latest_holds_the_change() {
        let gates = Gates {
            earlier_report_done: at(9),
            min_interval_end: at(1),
            retry_end: Instant::MIN,
        };
        assert_eq!(
            gates.hold(at(0), at(10)),
            (HeldBy::EarlierReport, Duration::from_secs(9))
        );
    }

    #[test]
    fn gates_that_ended_before_the_change_hold_nothing() {
        let gates = Gates {
            earlier_report_done: at(2),
            min_interval_end: at(3),
            retry_end: Instant::MIN,
        };
        assert_eq!(
            gates.hold(at(5), at(6)),
            (HeldBy::Reporters, Duration::from_secs(1))
        );
    }

    #[test]
    fn a_gate_holds_no_longer_than_until_the_report_started() {
        let gates = Gates {
            earlier_report_done: Instant::MIN,
            min_interval_end: Instant::MIN,
            retry_end: at(30),
        };
        assert_eq!(
            gates.hold(at(0), at(4)),
            (HeldBy::RetryBackoff, Duration::from_secs(4))
        );
    }
}
