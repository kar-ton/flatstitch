//! What is already known about the scans (Ш-8). The window looks for
//! features as soon as files are added ([`crate::pipeline::search_ahead`]);
//! a stitch then computes only what is missing. Steps that cannot be
//! interrupted put their result here themselves, so that one abandoned
//! by a cancellation is not lost.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use opencv::core::Mat;
use opencv::prelude::*;

use crate::features::{Detector, Features};
use crate::meta::ScanMeta;
use crate::pipeline::{Downscale, TileInfo};
use crate::preview::Rgb8;
use crate::verify::Thumb;

/// Tells one version of a file from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    fn of(path: &Path) -> Option<Stamp> {
        let m = std::fs::metadata(path).ok()?;
        Some(Stamp {
            len: m.len(),
            modified: m.modified().ok(),
        })
    }
}

/// What decoding a scan tells, whatever the options.
#[derive(Clone)]
pub(crate) struct Decoded {
    pub info: TileInfo,
    pub meta: ScanMeta,
    /// Copy for the pixel check.
    pub check: Thumb,
}

/// What the features found depend on, besides the pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Search {
    pub detector: Detector,
    pub max: usize,
    pub downscale: Downscale,
}

struct Found {
    detector: Detector,
    max: usize,
    factor: f64,
    features: Features,
}

#[derive(Default)]
struct Entry {
    stamp: Option<Stamp>,
    /// Could not be read; the reason has been reported.
    failed: bool,
    decoded: Option<Decoded>,
    /// Grey working copy and its reduction, until it is searched.
    small: Option<(Mat, f64)>,
    /// Without alpha, for blending (Ш-4).
    pixels: Option<Arc<Mat>>,
    found: Option<Found>,
}

/// What a scan still needs before the registration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Missing {
    Nothing,
    /// The working copy is ready.
    Search,
    /// The working copy and the search.
    Copy,
}

/// Everything about one scan the registration needs.
pub(crate) struct Tile {
    pub decoded: Decoded,
    pub factor: f64,
    pub features: Features,
    pub pixels: Option<Arc<Mat>>,
}

type OnThumb = dyn Fn(&Path, Result<Rgb8, String>) + Send + Sync;

/// Results shared by a search ahead and the stitches after it.
#[derive(Default)]
pub struct Scans {
    entries: Mutex<HashMap<PathBuf, Entry>>,
    thumbs: Option<((usize, usize), Box<OnThumb>)>,
}

impl Scans {
    /// Also makes a thumbnail of at most `size` from the first decoding
    /// of each scan. `ready` gets it, or why the file cannot be read, on
    /// a worker thread.
    pub fn with_thumbs(
        size: (usize, usize),
        ready: impl Fn(&Path, Result<Rgb8, String>) + Send + Sync + 'static,
    ) -> Scans {
        Scans {
            entries: Mutex::default(),
            thumbs: Some((size, Box::new(ready))),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forget every scan not in `paths`; what is being computed for them
    /// is dropped when done.
    pub fn keep_only(&self, paths: &[PathBuf]) {
        let wanted: HashSet<&PathBuf> = paths.iter().collect();
        let gone: Vec<Entry> = {
            let mut entries = self.lock();
            let gone = entries.extract_if(|p, _| !wanted.contains(p));
            let gone = gone.map(|(_, e)| e).collect();
            for p in paths {
                entries.entry(p.clone()).or_default();
            }
            gone
        };
        // Large buffers are freed without holding up the others.
        drop(gone);
    }

    /// Expect results for `paths` and forget those of files that have
    /// changed since. Returns the present version of each.
    pub(crate) fn begin(&self, paths: &[PathBuf]) -> Vec<Option<Stamp>> {
        let stamps: Vec<Option<Stamp>> = paths.iter().map(|p| Stamp::of(p)).collect();
        let mut entries = self.lock();
        for (p, now) in paths.iter().zip(&stamps) {
            let e = entries.entry(p.clone()).or_default();
            if e.stamp != *now {
                *e = Entry {
                    stamp: *now,
                    ..Entry::default()
                };
            }
        }
        stamps
    }

    /// The entry of `path` if it is still wanted in version `stamp`.
    fn with<R>(
        &self,
        path: &Path,
        stamp: Option<Stamp>,
        f: impl FnOnce(&mut Entry) -> R,
    ) -> Option<R> {
        let mut entries = self.lock();
        let e = entries.get_mut(path)?;
        // Also false for a scan removed from the list and added again
        // meanwhile: its thumbnail has yet to be made for the new row.
        (e.stamp == stamp).then(|| f(e))
    }

    pub(crate) fn missing(&self, path: &Path, s: &Search) -> Missing {
        let entries = self.lock();
        let Some((e, d)) = entries
            .get(path)
            .and_then(|e| Some((e, e.decoded.as_ref()?)))
        else {
            return Missing::Copy;
        };
        let factor = s.downscale.factor_for(d.info.size);
        let found = e.found.as_ref();
        if found.is_some_and(|f| (f.detector, f.max, f.factor) == (s.detector, s.max, factor)) {
            Missing::Nothing
        } else if e.small.as_ref().is_some_and(|(_, f)| *f == factor) {
            Missing::Search
        } else {
            Missing::Copy
        }
    }

    pub(crate) fn has_failed(&self, path: &Path) -> bool {
        self.lock().get(path).is_some_and(|e| e.failed)
    }

    pub(crate) fn info(&self, path: &Path) -> Option<TileInfo> {
        Some(self.lock().get(path)?.decoded.as_ref()?.info)
    }

    /// Kept pixels and what else is known, to make another working copy
    /// without decoding again.
    pub(crate) fn pixels(&self, path: &Path) -> Option<Arc<Mat>> {
        self.lock().get(path)?.pixels.clone()
    }

    /// Bytes of all kept pixels.
    pub(crate) fn held(&self) -> u64 {
        let entries = self.lock();
        let bytes = |m: &Mat| (m.total() * m.elem_size().unwrap_or(0)) as u64;
        entries
            .values()
            .filter_map(|e| e.pixels.as_deref())
            .map(bytes)
            .sum()
    }

    pub(crate) fn drop_pixels(&self) {
        let all: Vec<_> = {
            let mut entries = self.lock();
            entries.values_mut().map(|e| e.pixels.take()).collect()
        };
        drop(all);
    }

    /// Size of the thumbnail to make of `path`, if it is wanted and has
    /// not been made.
    pub(crate) fn thumb_size(&self, path: &Path) -> Option<(usize, usize)> {
        let (size, _) = self.thumbs.as_ref()?;
        let known = self.lock().get(path).is_none_or(|e| e.decoded.is_some());
        (!known).then_some(*size)
    }

    pub(crate) fn thumb_ready(&self, path: &Path, img: Rgb8) {
        if let Some((_, ready)) = &self.thumbs {
            ready(path, Ok(img));
        }
    }

    pub(crate) fn put_failure(&self, path: &Path, stamp: Option<Stamp>, reason: String) {
        let first = self.with(path, stamp, |e| !std::mem::replace(&mut e.failed, true));
        if let (Some(true), Some((_, ready))) = (first, &self.thumbs) {
            ready(path, Err(reason));
        }
    }

    pub(crate) fn put_decoded(
        &self,
        path: &Path,
        stamp: Option<Stamp>,
        decoded: Decoded,
        small: (Mat, f64),
        pixels: Option<Arc<Mat>>,
    ) {
        self.with(path, stamp, |e| {
            e.decoded = Some(decoded);
            e.small = Some(small);
            e.pixels = pixels;
        });
    }

    pub(crate) fn put_small(&self, path: &Path, stamp: Option<Stamp>, small: (Mat, f64)) {
        self.with(path, stamp, |e| e.small = Some(small));
    }

    /// The working copy, for the thread that will search it and
    /// [`Self::put_found`] the result.
    pub(crate) fn take_small(&self, path: &Path) -> Option<(Mat, f64, TileInfo)> {
        let mut entries = self.lock();
        let e = entries.get_mut(path)?;
        let info = e.decoded.as_ref()?.info;
        let (small, factor) = e.small.take()?;
        Some((small, factor, info))
    }

    pub(crate) fn put_found(
        &self,
        path: &Path,
        stamp: Option<Stamp>,
        (detector, max, factor): (Detector, usize, f64),
        features: Features,
    ) {
        self.with(path, stamp, |e| {
            // Decoded again meanwhile, or never here: nothing to add to.
            if e.decoded.is_some() {
                e.found = Some(Found {
                    detector,
                    max,
                    factor,
                    features,
                });
            }
        });
    }

    /// Everything about a scan with nothing missing. The pixels are moved
    /// out: the renderer frees them after their last band.
    pub(crate) fn tile(&self, path: &Path) -> Option<Tile> {
        let mut entries = self.lock();
        let e = entries.get_mut(path)?;
        let found = e.found.as_ref()?;
        Some(Tile {
            decoded: e.decoded.clone()?,
            factor: found.factor,
            features: found.features.clone(),
            pixels: e.pixels.take(),
        })
    }
}
