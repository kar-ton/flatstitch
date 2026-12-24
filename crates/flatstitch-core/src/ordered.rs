//! Parallel production with ordered consumption: bands are blended and
//! compressed on all threads and written strictly in order (Ш-6), with a
//! bounded number of finished bands waiting.
//!
//! There is no writer thread, so the thread count stays within `--jobs`:
//! whoever finishes the band that is next in line writes it and every
//! ready one after it. Items are claimed in ascending order, hence the
//! next one in line is always being worked on and waiting cannot
//! deadlock, even on one thread.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::error::{Result, StitchError};

/// How often a waiting thread looks at the stop flag.
const POLL: Duration = Duration::from_millis(50);

struct Queue<R> {
    ready: BTreeMap<usize, R>,
    /// Item to be consumed next.
    next: usize,
    /// Some thread is consuming.
    busy: bool,
    failed: Option<StitchError>,
    stopped: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stops the other threads when a thread panics, so none waits forever.
struct StopOnPanic<'a, R>(&'a Mutex<Queue<R>>, &'a Condvar);

impl<R> Drop for StopOnPanic<'_, R> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            lock(self.0).stopped = true;
            self.1.notify_all();
        }
    }
}

/// Call `produce` for `0..n` on up to `workers` threads of the current
/// rayon pool and `consume` with the results in order. At most `window`
/// items are produced ahead of the one consumed next. Every thread has
/// its own `S`. Stops at the first error, or with `Cancelled` when
/// `cancelled` returns true.
pub fn run<S, R: Send>(
    n: usize,
    workers: usize,
    window: usize,
    init: impl Fn() -> S + Sync,
    produce: impl Fn(&mut S, usize) -> Result<R> + Sync,
    consume: impl FnMut(usize, R) -> Result<()> + Send,
    cancelled: impl Fn() -> bool + Sync,
) -> Result<()> {
    let queue = Mutex::new(Queue {
        ready: BTreeMap::new(),
        next: 0,
        busy: false,
        failed: None,
        stopped: false,
    });
    let changed = Condvar::new();
    let claim = AtomicUsize::new(0);
    let consume = Mutex::new(consume);
    let window = window.max(1);

    let fail = |e: StitchError| {
        let mut q = lock(&queue);
        q.stopped = true;
        q.failed.get_or_insert(e);
        changed.notify_all();
    };
    let work = || {
        let _guard = StopOnPanic(&queue, &changed);
        let mut state = init();
        loop {
            let i = claim.fetch_add(1, Ordering::Relaxed);
            if i >= n {
                return;
            }
            let mut q = lock(&queue);
            loop {
                if q.stopped {
                    return;
                }
                if cancelled() {
                    drop(q);
                    return fail(StitchError::Cancelled);
                }
                if i < q.next + window {
                    break;
                }
                q = changed
                    .wait_timeout(q, POLL)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            drop(q);
            let r = match produce(&mut state, i) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            let mut q = lock(&queue);
            q.ready.insert(i, r);
            if q.busy {
                continue; // the consuming thread will take it
            }
            q.busy = true;
            loop {
                let k = q.next;
                if q.stopped {
                    return;
                }
                let Some(r) = q.ready.remove(&k) else { break };
                drop(q);
                if let Err(e) = (*lock(&consume))(k, r) {
                    return fail(e);
                }
                q = lock(&queue);
                q.next += 1;
                changed.notify_all();
            }
            q.busy = false;
        }
    };
    rayon::broadcast(|ctx| {
        if ctx.index() < workers.max(1) {
            work();
        }
    });
    let q = queue.into_inner().unwrap_or_else(PoisonError::into_inner);
    match q.failed {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn pool(n: usize) -> rayon::ThreadPool {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
    }

    #[test]
    fn in_order_and_bounded() {
        for (threads, workers, window) in [(1, 1, 1), (8, 8, 1), (8, 8, 5), (8, 3, 100)] {
            let consumed = AtomicUsize::new(0);
            let mut got = Vec::new();
            pool(threads)
                .install(|| {
                    run(
                        200,
                        workers,
                        window,
                        || (),
                        |_, i| {
                            assert!(i < consumed.load(Ordering::SeqCst) + window + 1);
                            if i % 7 == 0 {
                                std::thread::sleep(Duration::from_micros(300));
                            }
                            Ok(i * i)
                        },
                        |i, r| {
                            got.push((i, r));
                            consumed.store(i + 1, Ordering::SeqCst);
                            Ok(())
                        },
                        || false,
                    )
                })
                .unwrap();
            assert_eq!(got, (0..200).map(|i| (i, i * i)).collect::<Vec<_>>());
        }
    }

    #[test]
    fn errors_stop_everything() {
        for threads in [1, 6] {
            let boom = || StitchError::Io(std::io::Error::other("boom"));
            let r = pool(threads).install(|| {
                run(
                    1000,
                    threads,
                    3,
                    || (),
                    |_, i| if i == 20 { Err(boom()) } else { Ok(i) },
                    |i, _| {
                        assert!(i < 20);
                        Ok(())
                    },
                    || false,
                )
            });
            assert!(matches!(r, Err(StitchError::Io(_))));
            let r = pool(threads).install(|| {
                run(
                    1000,
                    threads,
                    3,
                    || (),
                    |_, i| Ok(i),
                    |i, _| if i == 5 { Err(boom()) } else { Ok(()) },
                    || false,
                )
            });
            assert!(matches!(r, Err(StitchError::Io(_))));
        }
    }

    #[test]
    fn cancelling_stops_waiting_threads() {
        let stop = AtomicBool::new(false);
        let r = pool(4).install(|| {
            run(
                1000,
                4,
                2,
                || (),
                |_, i| {
                    std::thread::sleep(Duration::from_millis(1));
                    if i == 10 {
                        stop.store(true, Ordering::SeqCst);
                    }
                    Ok(())
                },
                |_, _| Ok(()),
                || stop.load(Ordering::SeqCst),
            )
        });
        assert!(matches!(r, Err(StitchError::Cancelled)));
    }
}
