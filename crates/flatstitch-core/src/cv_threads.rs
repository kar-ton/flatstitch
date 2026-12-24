//! OpenCV's thread count (Ш-7). It is one setting for the process, and
//! changing it resizes the pool without looking whether another thread
//! is computing in it - which crashes. A preview being made, or a step
//! abandoned by a cancellation, is such a thread. So every call that uses
//! the pool holds [`in_use`], and the count changes only when nobody does.

use std::sync::{PoisonError, RwLock, RwLockReadGuard, TryLockError};

static POOL: RwLock<()> = RwLock::new(());

/// Hold this during an OpenCV computation. Not to be nested and not to be
/// held while waiting for other threads.
pub(crate) fn in_use() -> RwLockReadGuard<'static, ()> {
    POOL.read().unwrap_or_else(PoisonError::into_inner)
}

fn apply(n: i32) {
    // Failing to set it only costs speed.
    let _ = opencv::core::set_num_threads(n);
}

/// Let OpenCV use `n` threads; 0 means all cores. Waits for running
/// computations.
pub(crate) fn set(n: usize) {
    let n = if n == 0 {
        -1
    } else {
        i32::try_from(n).unwrap_or(i32::MAX)
    };
    let _alone = POOL.write().unwrap_or_else(PoisonError::into_inner);
    apply(n);
}

/// Puts the present thread count back when dropped.
pub(crate) struct Restore(Option<i32>);

impl Restore {
    pub(crate) fn later() -> Restore {
        Restore(opencv::core::get_num_threads().ok())
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        // After a cancellation an abandoned step may still be computing;
        // the caller must not wait for it (Я-5), and the next stitch sets
        // the count anyway.
        let alone = match POOL.try_write() {
            Ok(g) => Some(g),
            Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        if let (Some(_), Some(n)) = (&alone, self.0) {
            apply(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::core::{Mat, Scalar, CV_8UC3};

    /// Without the lock this crashes now and then.
    #[test]
    fn changing_the_count_while_others_compute() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let img = Mat::new_rows_cols_with_default(900, 900, CV_8UC3, Scalar::all(9.0)).unwrap();
        let done = AtomicUsize::new(0);
        let end = Instant::now() + Duration::from_millis(400);
        std::thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    while Instant::now() < end {
                        crate::image::to_gray_u8(&img).unwrap();
                        done.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
            let _restore = Restore::later();
            let mut k = 0;
            while Instant::now() < end {
                set([1, 8, 2, 16][k % 4]);
                k += 1;
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        assert!(done.into_inner() > 0);
    }
}
