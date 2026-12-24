//! Thumbnails and result previews rendered off the GUI thread.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use flatstitch_core::preview::{preview_rgb8, Rgb8};

/// List thumbnails (G-1).
pub const THUMB_SIZE: (usize, usize) = (128, 96);
/// Result preview (G-6).
pub const RESULT_SIZE: (usize, usize) = (520, 380);

/// A rendered image, or the reason it could not be read.
pub type Rendered = (PathBuf, Result<Rgb8, String>);

/// Renders previews on a worker thread, one request after another, so
/// that only one decoded scan is in memory at a time.
pub struct PreviewLoader {
    /// `None` once stopped.
    req: Option<Sender<(PathBuf, (usize, usize))>>,
    res: Receiver<Rendered>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PreviewLoader {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> PreviewLoader {
        let (req, req_rx) = channel::<(PathBuf, (usize, usize))>();
        let (res_tx, res) = channel();
        let wake = Arc::new(wake);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("flatstitch-preview".into())
            .spawn(move || {
                for (path, (w, h)) in req_rx {
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    let r = std::panic::catch_unwind(|| preview_rgb8(&path, w, h))
                        .map_err(|_| "internal error".to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                    if res_tx.send((path, r)).is_err() {
                        break;
                    }
                    wake();
                }
            })
            .ok();
        PreviewLoader {
            req: Some(req),
            res,
            stop,
            thread,
        }
    }

    /// Drop the queue and wait for the render in progress. Without this
    /// a program that exits meanwhile can crash: OpenCV is unloaded while
    /// the thread still uses it.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.req = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// Queue `path` for rendering into at most `size`.
    pub fn request(&self, path: PathBuf, size: (usize, usize)) {
        if let Some(req) = &self.req {
            let _ = req.send((path, size));
        }
    }

    /// Finished renders since the last call.
    pub fn poll(&self) -> Vec<Rendered> {
        self.res.try_iter().collect()
    }
}

impl Drop for PreviewLoader {
    fn drop(&mut self) {
        self.stop();
    }
}
