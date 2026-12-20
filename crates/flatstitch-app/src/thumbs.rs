//! Thumbnails and result previews rendered off the GUI thread.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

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
    req: Sender<(PathBuf, (usize, usize))>,
    res: Receiver<Rendered>,
}

impl PreviewLoader {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> PreviewLoader {
        let (req, req_rx) = channel::<(PathBuf, (usize, usize))>();
        let (res_tx, res) = channel();
        let wake = Arc::new(wake);
        let _ = std::thread::Builder::new()
            .name("flatstitch-preview".into())
            .spawn(move || {
                for (path, (w, h)) in req_rx {
                    let r = std::panic::catch_unwind(|| preview_rgb8(&path, w, h))
                        .map_err(|_| "internal error".to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()));
                    if res_tx.send((path, r)).is_err() {
                        break;
                    }
                    wake();
                }
            });
        PreviewLoader { req, res }
    }

    /// Queue `path` for rendering into at most `size`.
    pub fn request(&self, path: PathBuf, size: (usize, usize)) {
        let _ = self.req.send((path, size));
    }

    /// Finished renders since the last call.
    pub fn poll(&self) -> Vec<Rendered> {
        self.res.try_iter().collect()
    }
}
