//! RSS trajectory analysis for the S1 resource gate.
//!
//! benchmark-corpus.md §4 and architecture.md targets: peak RSS during a
//! torvalds/linux index must be **≤ 1.5 GB** and the trajectory must be **flat**
//! — no monotonic climb. Upstream's "accumulate the whole graph, single dump at
//! end" design produces exactly the monotonic climb this detects; Greda's
//! streaming writer should show a sawtooth (batch flush → drawdown).

use serde::{Deserialize, Serialize};

/// The linux peak-RSS ceiling in bytes: 1.5 GB (benchmark-corpus.md §4). This is
/// the *reported-not-gating* linux bound; the GATING laravel cap (500 MB) is
/// checked inline in `gate_s1`. Retained for the linux trajectory path
/// (`measure s1rss-linux`), which lands with C/C++ extraction.
#[allow(dead_code)]
pub const RSS_CAP_BYTES: u64 = 1_500 * 1_000 * 1_000;

/// One sample of resident-set size taken during an index run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RssSample {
    /// Milliseconds since index start.
    pub t_ms: u64,
    /// Resident set size in bytes at that instant.
    pub rss_bytes: u64,
}

/// The verdict of analysing an RSS trajectory.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RssVerdict {
    /// Highest RSS observed, in bytes.
    pub peak_bytes: u64,
    /// Largest fractional give-back from a running maximum — a streaming writer
    /// flushing batches produces sizeable drawdowns; a pure accumulator does not.
    pub max_drawdown: f64,
    /// True if RSS climbs monotonically to the end (the memory-leak signature).
    pub monotonic_climb: bool,
}

impl RssVerdict {
    /// Gate verdict: a real measurement (peak > 0), within the cap, and not a
    /// monotonic climb. An empty/zero trajectory is "no data", never a pass.
    /// Used by the reported-not-gating linux path (`measure s1rss-linux`); the
    /// gating laravel check computes flat + 500 MB inline in `gate_s1`.
    #[allow(dead_code)]
    pub fn passes(&self) -> bool {
        self.peak_bytes > 0 && self.peak_bytes <= RSS_CAP_BYTES && !self.monotonic_climb
    }
}

/// Fraction of the running maximum that must be given back at some point for the
/// trajectory to count as "flat" (sawtooth) rather than a monotonic climb.
const FLAT_DRAWDOWN_THRESHOLD: f64 = 0.05;

/// Analyse an RSS trajectory into a gate verdict.
///
/// `monotonic_climb` is true when the series never gives back more than
/// [`FLAT_DRAWDOWN_THRESHOLD`] of its running peak **and** ends materially higher
/// than it started — i.e. it only ever went up. A streaming pipeline flushes and
/// drops, so its drawdown clears the threshold and this is false.
pub fn analyze(samples: &[RssSample]) -> RssVerdict {
    if samples.is_empty() {
        return RssVerdict {
            peak_bytes: 0,
            max_drawdown: 0.0,
            monotonic_climb: false,
        };
    }

    let mut running_max = samples[0].rss_bytes;
    let mut peak = samples[0].rss_bytes;
    let mut max_drawdown = 0.0_f64;
    for s in samples {
        running_max = running_max.max(s.rss_bytes);
        peak = peak.max(s.rss_bytes);
        if running_max > 0 {
            let dd = (running_max - s.rss_bytes) as f64 / running_max as f64;
            max_drawdown = max_drawdown.max(dd);
        }
    }

    let first = samples[0].rss_bytes;
    let last = samples[samples.len() - 1].rss_bytes;
    // Climbs to the end (ends within the flat band of the peak) and never gave
    // back a meaningful fraction, and grew overall.
    let ends_high = last as f64 >= peak as f64 * (1.0 - FLAT_DRAWDOWN_THRESHOLD);
    let grew = last > first;
    let monotonic_climb = max_drawdown < FLAT_DRAWDOWN_THRESHOLD && ends_high && grew;

    RssVerdict {
        peak_bytes: peak,
        max_drawdown,
        monotonic_climb,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(t: u64, mb: u64) -> RssSample {
        RssSample {
            t_ms: t,
            rss_bytes: mb * 1_000 * 1_000,
        }
    }

    #[test]
    fn sawtooth_is_flat_not_a_climb() {
        // Streaming writer: rise, flush (drop), rise, flush …
        let traj = vec![
            s(0, 200),
            s(1, 400),
            s(2, 220),
            s(3, 410),
            s(4, 230),
            s(5, 400),
        ];
        let v = analyze(&traj);
        assert!(!v.monotonic_climb, "sawtooth wrongly flagged as climb");
        assert!(v.passes());
        assert_eq!(v.peak_bytes, 410 * 1_000 * 1_000);
    }

    #[test]
    fn monotonic_ramp_is_a_climb() {
        // Accumulate-everything: only ever goes up.
        let traj = vec![s(0, 100), s(1, 300), s(2, 600), s(3, 900), s(4, 1200)];
        let v = analyze(&traj);
        assert!(v.monotonic_climb, "monotonic ramp not detected");
        assert!(!v.passes(), "a climb must fail the gate");
    }

    #[test]
    fn over_cap_fails_even_if_flat() {
        let traj = vec![s(0, 200), s(1, 1600), s(2, 300)];
        let v = analyze(&traj);
        assert!(v.peak_bytes > RSS_CAP_BYTES);
        assert!(!v.passes());
    }

    #[test]
    fn empty_trajectory_does_not_pass() {
        let v = analyze(&[]);
        assert!(!v.passes());
    }
}
