//! Time and number of calls per pipeline step, for `--timings`
//! (TZ 2.1, П-8). Off unless [`enable`] is called; then each timed call
//! costs two clock reads and two atomic additions. The counters are
//! process-wide: one stitch per process is what the CLI does.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// A timed step, in pipeline order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Reading and decoding one tile; a second time for blending only
    /// when it was not kept (Ш-4).
    Decode,
    /// Grey copy, downscale and feature detection of one tile.
    Features,
    /// Choosing the pairs worth matching (Ш-3), wall time.
    PairSelection,
    /// The whole pairwise registration stage (wall time).
    Matching,
    /// Descriptor matching of one pair; pairs run in parallel.
    MatchPair,
    /// RANSAC of one pair; pairs run in parallel.
    Ransac,
    /// Pixel check of all links (К-1), wall time.
    Verify,
    /// Groups, spanning tree, bundle adjustment, orientation, canvas.
    Layout,
    /// Blending, compressing and writing one group (wall time).
    Render,
    /// Warping and blending one band; bands run in parallel.
    Composite,
    /// Compressing one band; bands run in parallel.
    Save,
}

impl Step {
    pub const ALL: [Step; 11] = [
        Step::Decode,
        Step::Features,
        Step::PairSelection,
        Step::Matching,
        Step::MatchPair,
        Step::Ransac,
        Step::Verify,
        Step::Layout,
        Step::Render,
        Step::Composite,
        Step::Save,
    ];

    /// Short identifier, also the suffix of its translation key.
    pub fn key(self) -> &'static str {
        match self {
            Step::Decode => "decode",
            Step::Features => "features",
            Step::PairSelection => "pair_selection",
            Step::Matching => "matching",
            Step::MatchPair => "match_pair",
            Step::Ransac => "ransac",
            Step::Verify => "verify",
            Step::Layout => "layout",
            Step::Render => "render",
            Step::Composite => "composite",
            Step::Save => "save",
        }
    }

    /// Calls of this step overlap in time, so their total is time summed
    /// over threads rather than elapsed time.
    pub fn summed_over_threads(self) -> bool {
        matches!(
            self,
            Step::Decode
                | Step::Features
                | Step::MatchPair
                | Step::Ransac
                | Step::Composite
                | Step::Save
        )
    }
}

struct Counter {
    calls: AtomicU64,
    nanos: AtomicU64,
}

#[allow(clippy::declare_interior_mutable_const)] // only used to fill COUNTERS
const ZERO: Counter = Counter {
    calls: AtomicU64::new(0),
    nanos: AtomicU64::new(0),
};

static ENABLED: AtomicBool = AtomicBool::new(false);
static COUNTERS: [Counter; Step::ALL.len()] = [ZERO; Step::ALL.len()];

/// Start counting.
pub fn enable() {
    ENABLED.store(true, Ordering::Relaxed);
}

pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Run `f`, adding its duration and one call to `step` when enabled.
pub fn time<R>(step: Step, f: impl FnOnce() -> R) -> R {
    if !is_enabled() {
        return f();
    }
    let start = Instant::now();
    let r = f();
    let nanos = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    let c = &COUNTERS[step as usize];
    c.calls.fetch_add(1, Ordering::Relaxed);
    c.nanos.fetch_add(nanos, Ordering::Relaxed);
    r
}

/// Calls and total duration of every step, in pipeline order.
pub fn snapshot() -> Vec<(Step, u64, Duration)> {
    Step::ALL
        .iter()
        .map(|&s| {
            let c = &COUNTERS[s as usize];
            (
                s,
                c.calls.load(Ordering::Relaxed),
                Duration::from_nanos(c.nanos.load(Ordering::Relaxed)),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_only_when_enabled() {
        // The only test in this crate that enables the counters.
        assert_eq!(time(Step::Save, || 7), 7);
        assert_eq!(snapshot()[Step::Save as usize].1, 0);
        enable();
        time(Step::Save, || std::thread::sleep(Duration::from_millis(2)));
        time(Step::Save, || ());
        let (step, calls, total) = snapshot()[Step::Save as usize];
        assert_eq!(step, Step::Save);
        assert_eq!(calls, 2);
        assert!(total >= Duration::from_millis(2));
    }
}
