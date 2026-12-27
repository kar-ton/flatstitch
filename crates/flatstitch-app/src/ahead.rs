//! Work done while the user is still choosing files and settings (Ш-8):
//! each added scan is decoded once, giving its thumbnail, and searched
//! for features, so that "Stitch" has only the matching and blending
//! left. One thread, which always works towards the latest request.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use flatstitch_core::preview::Rgb8;
use flatstitch_core::{search_ahead, Observer, Scans, StitchOptions};

use crate::thumbs::THUMB_SIZE;

/// A thumbnail, or the reason the file could not be read.
pub type Rendered = (PathBuf, Result<Rgb8, String>);

struct Request {
    paths: Vec<PathBuf>,
    options: StitchOptions,
    not_before: Instant,
    number: u64,
}

#[derive(Default)]
struct State {
    next: Option<Request>,
    /// The thread is computing, perhaps for an outdated request.
    busy: bool,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    /// Number of the latest request; work for an earlier one stops.
    latest: AtomicU64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stop the present work and put `next` in its place.
    fn replace(&self, next: Option<(Vec<PathBuf>, StitchOptions, Duration)>) {
        let mut s = self.lock();
        let number = self.latest.fetch_add(1, Ordering::Relaxed) + 1;
        s.next = next.map(|(paths, options, delay)| Request {
            paths,
            options,
            not_before: Instant::now() + delay,
            number,
        });
        self.changed.notify_all();
    }

    /// The next request when its time comes; `None` once closed.
    fn take(&self) -> Option<Request> {
        let mut s = self.lock();
        loop {
            if s.closed {
                return None;
            }
            let wait = s
                .next
                .as_ref()
                .map(|r| r.not_before.saturating_duration_since(Instant::now()));
            s = match wait {
                Some(Duration::ZERO) => {
                    s.busy = true;
                    return s.next.take();
                }
                Some(t) => {
                    let r = self.changed.wait_timeout(s, t);
                    r.unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.changed.wait(s).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    fn run(&self, scans: &Arc<Scans>) {
        while let Some(r) = self.take() {
            let current = Current {
                shared: self,
                number: r.number,
            };
            // Whatever goes wrong here, the stitch meets and reports it.
            let _ = catch_unwind(AssertUnwindSafe(|| {
                search_ahead(&r.paths, &r.options, scans, &current)
            }));
            self.lock().busy = false;
            self.changed.notify_all();
        }
    }
}

struct Current<'a> {
    shared: &'a Shared,
    number: u64,
}

impl Observer for Current<'_> {
    fn is_cancelled(&self) -> bool {
        self.shared.latest.load(Ordering::Relaxed) != self.number
    }
}

/// Lets a stitch wait until the thread has stopped.
pub struct Paused(Arc<Shared>);

impl Paused {
    /// Returns early when `give_up` says so.
    pub fn wait(&self, give_up: impl Fn() -> bool) {
        let mut s = self.0.lock();
        while s.busy && !give_up() {
            let r = self.0.changed.wait_timeout(s, Duration::from_millis(20));
            s = r.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

pub struct Ahead {
    scans: Arc<Scans>,
    shared: Arc<Shared>,
    thumbs: Receiver<Rendered>,
    thread: Option<JoinHandle<()>>,
}

impl Ahead {
    /// `wake` is called after each thumbnail.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Ahead {
        let (tx, thumbs) = channel();
        let scans = Arc::new(Scans::with_thumbs(THUMB_SIZE, move |p: &Path, r| {
            let _ = tx.send((p.to_path_buf(), r));
            wake();
        }));
        let shared = Arc::<Shared>::default();
        let (s, all) = (Arc::clone(&shared), Arc::clone(&scans));
        let thread = std::thread::Builder::new()
            .name("flatstitch-ahead".into())
            .spawn(move || s.run(&all))
            .ok();
        Ahead {
            scans,
            shared,
            thumbs,
            thread,
        }
    }

    /// Prepare `paths`, and forget all other scans, once `delay` has
    /// passed without another request.
    pub fn request(&self, paths: &[PathBuf], options: StitchOptions, delay: Duration) {
        self.scans.keep_only(paths);
        self.shared.replace(Some((paths.to_vec(), options, delay)));
    }

    /// Make way for a stitch, which uses and completes the results.
    pub fn pause(&self) -> (Arc<Scans>, Paused) {
        self.shared.replace(None);
        (Arc::clone(&self.scans), Paused(Arc::clone(&self.shared)))
    }

    /// Thumbnails made since the last call, also during a stitch.
    pub fn poll(&self) -> Vec<Rendered> {
        self.thumbs.try_iter().collect()
    }

    /// Stop for good and wait for the step in progress. Without this a
    /// program that exits meanwhile can crash: OpenCV is unloaded while
    /// a thread still uses it.
    pub fn stop(&mut self) {
        self.shared.replace(None);
        self.shared.lock().closed = true;
        self.shared.changed.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
            flatstitch_core::wait_for_abandoned(|| false);
        }
    }
}

impl Drop for Ahead {
    fn drop(&mut self) {
        self.stop();
    }
}
