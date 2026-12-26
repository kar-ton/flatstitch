//! End to end: features, all-pairs registration, layout per connected
//! group, streaming composite, TIFF (port of `pipeline.py`).
//!
//! Each tile is decoded once and kept for blending while the memory
//! budget allows; the others are decoded again when their bands come
//! (Ш-4). The canvas itself is never held in memory: its bands go
//! straight to the file (Ш-5, Ш-6).

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{mpsc, Arc, Mutex, PoisonError};
use std::time::Duration;

use flatstitch_i18n::t;
use opencv::core::Mat;
use opencv::prelude::*;
use tracing::{info, warn};

use crate::bundle::{bundle_adjust, BundleParams};
use crate::canvas::{compute_canvas, Layout, Size};
use crate::compositor::{BlendOptions, Interpolation, Plan, Renderer, Scratch};
use crate::cv_threads;
use crate::error::{Result, StitchError};
use crate::features::{detect, Detector, Features};
use crate::graph::{connected_components, initial_poses, max_spanning_tree, Edge, Poses};
use crate::image::{self, Depth};
use crate::memory;
use crate::meta::{icc_space, ScanMeta};
use crate::ordered;
use crate::orient::snap_output_orientation;
use crate::preview::{self, Part, Rgb8, Samples, Shrink};
use crate::register::{quick_model, register_pairs, PairParams, QuickParams, Strongest};
use crate::scans::{Decoded, Missing, Scans, Search, Stamp};
use crate::tiff_out::{writer_on, Compression, Packer, PendingFile, TiffSpec, BAND_ROWS};
use crate::timings::{self, Step};
use crate::verify::{self, Thumb, Verdict};

/// What uncovered canvas areas become.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Background {
    /// Alpha channel; RGB under alpha = 0 is white.
    #[default]
    Transparent,
    White,
    Black,
}

impl Background {
    pub fn name(self) -> &'static str {
        match self {
            Background::Transparent => "transparent",
            Background::White => "white",
            Background::Black => "black",
        }
    }
}

impl FromStr for Background {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "transparent" => Ok(Background::Transparent),
            "white" => Ok(Background::White),
            "black" => Ok(Background::Black),
            other => Err(other.to_string()),
        }
    }
}

/// Pixels of the working copy features are found on with
/// [`Downscale::Auto`] (Ш-1), approximately: the factor is rounded to a
/// whole number, because area interpolation by a fractional factor
/// shifts features (s12: 1.1 px error at 2.09 against 0.04 px at 2).
pub const WORK_PIXELS: f64 = 2.0e6;

/// Strongest features per tile matched in the pair selection (Ш-3).
pub const PAIR_SELECTION_FEATURES: usize = 500;
/// A pair whose quick model gives a lower NCC is not matched in full.
const PAIR_SELECTION_NCC: f64 = 0.3;

/// How much a tile is reduced before feature detection (Ш-1).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Downscale {
    /// Chosen per tile so that its working copy has about
    /// [`WORK_PIXELS`].
    #[default]
    Auto,
    /// The same factor for every tile; 1 keeps full size.
    Factor(f64),
}

impl Downscale {
    /// Reduction factor for a tile of `size`; 1 or more.
    pub fn factor_for(self, size: Size) -> f64 {
        match self {
            Downscale::Factor(f) => f,
            Downscale::Auto => (size.w as f64 * size.h as f64 / WORK_PIXELS)
                .sqrt()
                .round()
                .max(1.0),
        }
    }
}

impl FromStr for Downscale {
    type Err = String;
    /// `auto` or a number; the number's range is checked by
    /// [`StitchOptions::validate`].
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("auto") {
            return Ok(Downscale::Auto);
        }
        s.parse::<f64>()
            .map(Downscale::Factor)
            .map_err(|_| s.to_string())
    }
}

impl std::fmt::Display for Downscale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Downscale::Auto => f.write_str("auto"),
            Downscale::Factor(v) => write!(f, "{v}"),
        }
    }
}

/// Parameters. Defaults follow TZ 2.1.
#[derive(Clone, Debug)]
pub struct StitchOptions {
    pub detector: Detector,
    pub match_ratio: f64,
    pub reproj_thresh: f64,
    pub min_inliers: usize,
    pub max_features: usize,
    pub downscale: Downscale,
    pub bundle_adjustment: bool,
    pub sharpen_power: f64,
    pub compression: Compression,
    /// Accepted for CLI compatibility. As in v1.1.0, each group is laid
    /// out relative to its own first tile.
    pub ref_index: usize,
    pub background: Background,
    pub interpolation: Interpolation,
    pub auto_orient: bool,
    /// Worker threads; 0 means all cores. Also OpenCV's (Ш-7).
    pub jobs: usize,
    /// Memory budget in megabytes; `None` means 70 % of the available
    /// memory (Ш-7).
    pub max_memory_mb: Option<u64>,
    /// Strongest features of each tile used to choose the pairs worth
    /// matching in full (Ш-3); 0 matches every pair. Not a command-line
    /// option.
    pub pair_selection: usize,
    /// Replace an existing output file (К-5). An input scan is never
    /// replaced, with or without it.
    pub overwrite: bool,
}

impl Default for StitchOptions {
    fn default() -> Self {
        StitchOptions {
            detector: Detector::Sift,
            match_ratio: 0.75,
            reproj_thresh: 3.0,
            min_inliers: 12,
            max_features: 2000,
            downscale: Downscale::Auto,
            bundle_adjustment: true,
            sharpen_power: 6.0,
            compression: Compression::Zlib,
            ref_index: 0,
            background: Background::Transparent,
            interpolation: Interpolation::Cubic,
            auto_orient: true,
            jobs: 0,
            max_memory_mb: None,
            pair_selection: PAIR_SELECTION_FEATURES,
            overwrite: false,
        }
    }
}

/// Accepted values of the numeric options (Я-3). Anything outside,
/// including NaN and infinities, is refused before any work starts.
pub mod limits {
    use std::ops::RangeInclusive;

    pub const MATCH_RATIO: RangeInclusive<f64> = 0.01..=1.0;
    pub const REPROJ_THRESH: RangeInclusive<f64> = 0.01..=1000.0;
    /// A rigid transform needs two points.
    pub const MIN_INLIERS: RangeInclusive<usize> = 2..=1_000_000;
    pub const MAX_FEATURES: RangeInclusive<usize> = 1..=10_000_000;
    /// Values below 1 would enlarge the scans for detection.
    pub const DOWNSCALE: RangeInclusive<f64> = 1.0..=64.0;
    pub const SHARPEN_POWER: RangeInclusive<f64> = 0.0..=100.0;
    /// 0 means all cores.
    pub const JOBS: RangeInclusive<usize> = 0..=1024;
    /// Megabytes; 16 TB at most.
    pub const MAX_MEMORY_MB: RangeInclusive<u64> = 64..=16 << 20;
}

fn in_range<T: PartialOrd + std::fmt::Display>(
    name: &'static str,
    v: T,
    r: &RangeInclusive<T>,
) -> Result<()> {
    if r.contains(&v) {
        Ok(())
    } else {
        Err(StitchError::InvalidOption {
            name,
            value: v.to_string(),
            min: r.start().to_string(),
            max: r.end().to_string(),
        })
    }
}

impl StitchOptions {
    /// Checks every numeric option against [`limits`] (Я-3).
    pub fn validate(&self) -> Result<()> {
        in_range("match-ratio", self.match_ratio, &limits::MATCH_RATIO)?;
        in_range("reproj-thresh", self.reproj_thresh, &limits::REPROJ_THRESH)?;
        in_range("min-inliers", self.min_inliers, &limits::MIN_INLIERS)?;
        in_range("max-features", self.max_features, &limits::MAX_FEATURES)?;
        if let Downscale::Factor(f) = self.downscale {
            in_range("downscale", f, &limits::DOWNSCALE)?;
        }
        in_range("sharpen-power", self.sharpen_power, &limits::SHARPEN_POWER)?;
        in_range("jobs", self.jobs, &limits::JOBS)?;
        if let Some(mb) = self.max_memory_mb {
            in_range("max-memory", mb, &limits::MAX_MEMORY_MB)?;
        }
        Ok(())
    }
}

/// Whether `dest` may be written (К-5): never over one of `inputs`, and
/// over any other existing file only with `overwrite`.
pub fn check_destination(dest: &Path, inputs: &[PathBuf], overwrite: bool) -> Result<()> {
    if std::fs::symlink_metadata(dest).is_err() {
        return Ok(());
    }
    if let Ok(d) = std::fs::canonicalize(dest) {
        if inputs
            .iter()
            .any(|i| std::fs::canonicalize(i).is_ok_and(|c| c == d))
        {
            return Err(StitchError::OutputIsInput(dest.to_path_buf()));
        }
    }
    if overwrite {
        Ok(())
    } else {
        Err(StitchError::OutputExists(dest.to_path_buf()))
    }
}

/// Pipeline stage reported to an [`Observer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Features,
    Matching,
    Layout { group: usize, groups: usize },
    Compositing { group: usize, groups: usize },
    Saving { group: usize, groups: usize },
}

/// Progress and cancellation hooks (TZ F-14). Called from worker
/// threads, so implementations must be `Sync`.
pub trait Observer: Sync {
    fn progress(&self, _stage: Stage, _done: usize, _total: usize) {}
    /// Polled between tiles and pairs; return true to stop.
    fn is_cancelled(&self) -> bool {
        false
    }
    /// A file was written.
    fn written(&self, _path: &Path) {}
    /// Largest size of the preview wanted of a group's result, if any
    /// (Ш-8).
    fn preview_size(&self, _group: usize) -> Option<(usize, usize)> {
        None
    }
    /// That preview, made while blending; called after [`Self::written`].
    fn preview(&self, _path: &Path, _img: Rgb8) {}
}

/// Observer that ignores everything.
pub struct NoObserver;
impl Observer for NoObserver {}

fn check(obs: &dyn Observer) -> Result<()> {
    if obs.is_cancelled() {
        Err(StitchError::Cancelled)
    } else {
        Ok(())
    }
}

/// How often a waiting thread looks whether the user cancelled (Я-5).
const POLL: Duration = Duration::from_millis(50);

/// Results of a thread doing steps that cannot be interrupted, such as
/// OpenCV's SIFT. Waiting ends as soon as the user cancels (Я-5); the
/// step under way then finishes in the background and is dropped, see
/// [`wait_for_abandoned`].
struct Waiting<R> {
    thread: Option<std::thread::JoinHandle<()>>,
    results: Option<mpsc::Receiver<R>>,
}

impl<R> Waiting<R> {
    fn new(thread: std::thread::JoinHandle<()>, results: mpsc::Receiver<R>) -> Self {
        Waiting {
            thread: Some(thread),
            results: Some(results),
        }
    }

    fn next(&mut self, obs: &dyn Observer) -> Result<R> {
        let stopped = || std::io::Error::other("worker thread stopped");
        let results = self.results.as_ref().ok_or_else(stopped)?;
        loop {
            check(obs)?;
            match results.recv_timeout(POLL) {
                Ok(r) => return Ok(r),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if let Some(Err(panic)) = self.thread.take().map(|t| t.join()) {
                        std::panic::resume_unwind(panic);
                    }
                    return Err(stopped().into());
                }
            }
        }
    }
}

impl<R> Drop for Waiting<R> {
    fn drop(&mut self) {
        // The thread notices this at its next result.
        self.results = None;
        if let Some(t) = self.thread.take() {
            ABANDONED
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(t);
        }
    }
}

/// One such step on a thread of its own.
fn interruptible<R: Send + 'static>(
    obs: &dyn Observer,
    f: impl FnOnce() -> Result<R> + Send + 'static,
) -> Result<R> {
    check(obs)?;
    let (tx, rx) = mpsc::sync_channel(1);
    let thread = std::thread::Builder::new().spawn(move || {
        let _ = tx.send(f());
    })?;
    Waiting::new(thread, rx).next(obs)?
}

/// Threads that may still be running: ending normally, or finishing a
/// step after a cancellation.
static ABANDONED: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());

/// Wait until every step abandoned by a cancellation has ended, or until
/// `give_up` returns true. A program must call this before it exits:
/// OpenCV crashes when it is unloaded while still computing.
pub fn wait_for_abandoned(give_up: impl Fn() -> bool) {
    loop {
        {
            let mut left = ABANDONED.lock().unwrap_or_else(PoisonError::into_inner);
            for t in left.extract_if(.., |t| t.is_finished()) {
                let _ = t.join();
            }
            if left.is_empty() {
                return;
            }
        }
        if give_up() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// After a failure, wait for the step still running: the caller is likely
/// to exit with the error message. A cancelled run is not held up (Я-5).
fn settle<T>(r: Result<T>, obs: &dyn Observer) -> Result<T> {
    if matches!(&r, Err(e) if !matches!(e, StitchError::Cancelled)) {
        wait_for_abandoned(|| obs.is_cancelled());
    }
    r
}

/// Decoded tiles kept from the registration for blending (Ш-4). A tile
/// is handed out once.
#[derive(Default)]
pub struct KeptTiles(Vec<Mutex<Option<Arc<Mat>>>>);

impl KeptTiles {
    fn new(n: usize) -> KeptTiles {
        KeptTiles((0..n).map(|_| Mutex::new(None)).collect())
    }

    /// How many tiles are held now.
    pub fn count(&self) -> usize {
        (0..self.0.len())
            .filter(|&k| self.slot(k).is_some_and(|s| s.is_some()))
            .count()
    }

    fn slot(&self, k: usize) -> Option<std::sync::MutexGuard<'_, Option<Arc<Mat>>>> {
        Some(
            self.0
                .get(k)?
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    fn put(&self, k: usize, img: Arc<Mat>) {
        if let Some(mut s) = self.slot(k) {
            *s = Some(img);
        }
    }

    fn peek(&self, k: usize) -> Option<Arc<Mat>> {
        self.slot(k)?.clone()
    }

    fn take(&self, k: usize) -> Option<Arc<Mat>> {
        self.slot(k)?.take()
    }
}

/// `stitched.tiff` next to the first input, or `stitched_2.tiff`, ... -
/// never an existing file (TZ F-11).
pub fn default_output_path(inputs: &[PathBuf]) -> PathBuf {
    let first = inputs
        .first()
        .map(PathBuf::as_path)
        .unwrap_or(Path::new("."));
    let first = dunce::canonicalize(first).unwrap_or_else(|_| first.to_path_buf());
    let folder = first.parent().map(Path::to_path_buf).unwrap_or_default();
    let candidate = folder.join("stitched.tiff");
    if !candidate.exists() {
        return candidate;
    }
    (2..)
        .map(|n| folder.join(format!("stitched_{n}.tiff")))
        .find(|p| !p.exists())
        .unwrap_or(candidate)
}

/// `<stem>_partN<ext>` for disconnected group N (1-based).
pub fn part_path(output: &Path, n: usize) -> PathBuf {
    let stem = output
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = output
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    output.with_file_name(format!("{stem}_part{n}{ext}"))
}

/// Size and sample depth of an input tile.
#[derive(Clone, Copy, Debug)]
pub struct TileInfo {
    pub size: Size,
    pub depth: Depth,
    /// RGB or RGBA rather than grey (К-2).
    pub color: bool,
}

/// Result of the registration stage: tile metadata and every accepted
/// pairwise edge, sorted by `(i, j)`.
#[derive(Clone, Debug)]
pub struct Registration {
    pub tiles: Vec<TileInfo>,
    /// Resolution and colour profile of each tile (Я-1).
    pub meta: Vec<ScanMeta>,
    pub feature_counts: Vec<usize>,
    /// Links confirmed by the pixel check (К-1); the only ones used.
    pub edges: Vec<Edge>,
    /// Links over a blank or tiny overlap: neither confirmed nor refuted,
    /// so not used, and reported to the user.
    pub unreliable: Vec<Edge>,
    /// Pixel check of every link found from features, sorted by `(i, j)`.
    pub checks: Vec<LinkCheck>,
    /// Tiles searched a second time at twice the resolution (Ш-1).
    pub refined: Vec<usize>,
    pub pairs: PairCounts,
}

/// How many pairs were matched in full, and why (Ш-3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PairCounts {
    /// Every pair of tiles.
    pub all: usize,
    /// Chosen by the pair selection.
    pub selected: usize,
    /// Pairs between groups, matched because the selected pairs left
    /// several groups.
    pub between_groups: usize,
}

/// One link found from features and what the pixel check said of it.
#[derive(Clone, Debug)]
pub struct LinkCheck {
    pub i: usize,
    pub j: usize,
    pub num_inliers: usize,
    pub model: crate::Rigid,
    pub check: verify::Check,
}

/// Layout of one connected group of tiles.
#[derive(Clone, Debug)]
pub struct GroupLayout {
    pub members: Vec<usize>,
    pub edges: Vec<Edge>,
    /// Final poses (after bundle adjustment and auto-orient).
    pub poses: Poses,
    /// Quarter-turn applied by auto-orient, in degrees.
    pub auto_orient_deg: u32,
    pub layout: Layout,
}

/// Read and decode a tile without its alpha channel.
fn decode(path: &Path) -> Result<(Mat, bool, ScanMeta)> {
    let (img, meta) = image::load_with_meta(path)?;
    let color = image::is_color(&img);
    Ok((image::drop_alpha(img)?, color, meta))
}

fn working_copy(gray: Mat, factor: f64) -> Result<Mat> {
    if factor == 1.0 {
        Ok(gray)
    } else {
        image::downscale(&gray, factor)
    }
}

/// Decode one scan and make its grey copies: the 1/8 one for the pixel
/// check and the working one, reduced by what `downscale` gives for its
/// size; also its thumbnail if the window wants one. The pixels are kept
/// if `keep` agrees to their size in bytes and the reduction. The results
/// go into `scans`.
fn prepare(
    path: &Path,
    stamp: Option<Stamp>,
    downscale: Downscale,
    scans: &Scans,
    keep: impl FnOnce(u64, f64) -> bool,
) -> Result<()> {
    // Only the reduction has changed.
    if let (Some(img), Some(info)) = (scans.pixels(path), scans.info(path)) {
        let factor = downscale.factor_for(info.size);
        let small = timings::time(Step::Features, || {
            working_copy(image::to_gray_u8(&img)?, factor)
        })?;
        scans.put_small(path, stamp, (small, factor));
        return Ok(());
    }
    let (img, meta) = match image::load_with_meta(path) {
        Ok(r) => r,
        Err(e) => {
            scans.put_failure(path, stamp, e.to_string());
            return Err(e);
        }
    };
    if let Some(size) = scans.thumb_size(path) {
        scans.thumb_ready(path, preview::shrunk(&img, size)?);
    }
    let color = image::is_color(&img);
    let img = image::drop_alpha(img)?;
    let info = TileInfo {
        size: image::size_of(&img),
        depth: Depth::of(&img),
        color,
    };
    let factor = downscale.factor_for(info.size);
    let bytes = (img.total() * img.elem_size()?) as u64;
    timings::time(Step::Features, || {
        let gray = image::to_gray_u8(&img)?;
        let kept = keep(bytes, factor).then(|| Arc::new(img));
        // К-1: a 1/8 copy for the pixel check, whatever --downscale.
        let check = Thumb::new(&gray)?;
        let small = working_copy(gray, factor)?;
        let decoded = Decoded { info, meta, check };
        scans.put_decoded(path, stamp, decoded, (small, factor), kept);
        Ok(())
    })
}

/// Features on a grey working copy of a tile of `size`.
fn features_of(small: &Mat, size: Size, detector: Detector, max: usize) -> Result<Features> {
    timings::time(Step::Features, || {
        let mut f = detect(small, detector, max)?;
        // The copy's size is rounded, so its true scale is taken from it.
        f.scale = [
            size.w as f64 / f64::from(small.cols().max(1)),
            size.h as f64 / f64::from(small.rows().max(1)),
        ];
        Ok(f)
    })
}

/// Everything the detection stage finds out about the tiles.
#[derive(Default)]
struct Detected {
    features: Vec<Features>,
    tiles: Vec<TileInfo>,
    meta: Vec<ScanMeta>,
    /// Pixel-check copies.
    thumbs: Vec<Thumb>,
    /// Reduction of each tile's working copy.
    factors: Vec<f64>,
    kept: KeptTiles,
}

/// Most memory the pixels of scans may take while the program waits for
/// the user to press "Stitch" (Ш-8).
pub const AHEAD_PIXELS: u64 = 1 << 30;

/// Who wants the features.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// A stitch: the first error ends it.
    Stitch,
    /// The window, before the user asks for a stitch: what cannot be done
    /// is left for the stitch to report. Keeps at most so many bytes of
    /// pixels.
    Ahead { pixels: u64 },
}

/// Ш-7, in two steps. Decoding and reducing, single-threaded inside, run
/// for as many tiles at once as the memory budget allows. SIFT, whose
/// pyramid is many times the working copy, then runs one tile at a time
/// with OpenCV's threads: on s12 several tiles at once saved 0.4 s of
/// 1.0 s and took 3 GB more. What the budget leaves after both holds
/// decoded tiles for blending (Ш-4). Only what `scans` does not have yet
/// is computed (Ш-8); `searched(k)` follows each tile in order.
fn complete(
    paths: &[PathBuf],
    p: &StitchOptions,
    obs: &dyn Observer,
    scans: &Arc<Scans>,
    purpose: Purpose,
    mut searched: impl FnMut(usize) -> Result<()>,
) -> Result<()> {
    let limit = match purpose {
        Purpose::Stitch => None,
        Purpose::Ahead { pixels } => Some(pixels),
    };
    let ahead = limit.is_some();
    let stamps = scans.begin(paths);
    if limit.is_some_and(|l| scans.held() > l) {
        // Left by a cancelled stitch, whose own limit is the memory budget.
        scans.drop_pixels();
    }
    let search = Search {
        detector: p.detector,
        max: p.max_features,
        downscale: p.downscale,
    };
    let missing: Vec<Missing> = paths.iter().map(|q| scans.missing(q, &search)).collect();
    let mut todo: Vec<usize> = (0..paths.len())
        .filter(|&k| missing[k] != Missing::Nothing && !(ahead && scans.has_failed(&paths[k])))
        .collect();

    if !todo.is_empty() {
        // Needs come from the headers, before anything is decoded. A tile
        // whose header is not understood counts as the largest known one.
        let sizes: Vec<Option<Size>> = todo
            .iter()
            .map(|&k| match scans.info(&paths[k]) {
                Some(i) => Some(i.size),
                None => memory::header_size(&paths[k]),
            })
            .collect();
        let need = |f: fn(Size, f64) -> u64| -> Vec<u64> {
            let known: Vec<Option<u64>> = sizes
                .iter()
                .map(|s| s.map(|s| f(s, p.downscale.factor_for(s))))
                .collect();
            let largest = known.iter().flatten().copied().max().unwrap_or(0);
            known.iter().map(|n| n.unwrap_or(largest)).collect()
        };
        let largest = |v: &[u64]| v.iter().copied().max().unwrap_or(0);
        let decode_needs = need(memory::decode_need);
        let copies: u64 = need(memory::work_bytes).iter().sum();
        let sift_needs: Vec<u64> = need(memory::sift_need)
            .iter()
            .map(|n| n.saturating_add(copies))
            .collect();
        // Pixels kept earlier are part of the budget. They only save time,
        // so they go first when it is short.
        let held = scans.held();
        let total = memory::budget_holding(p.max_memory_mb, held);
        let budget =
            if largest(&sift_needs).max(largest(&decode_needs)) > total.saturating_sub(held) {
                scans.drop_pixels();
                total
            } else {
                total - held
            };
        let too_much = |k: usize, need: u64| StitchError::NotEnoughMemory {
            path: paths[todo[k]].clone(),
            need,
            budget,
        };
        let at_once = memory::concurrent_tiles(budget, &sift_needs, 1)
            .map_err(|k| too_much(k, sift_needs[k]))
            .and_then(|_| {
                memory::concurrent_tiles(budget, &decode_needs, rayon::current_num_threads())
                    .map_err(|k| too_much(k, decode_needs[k]))
            });
        let at_once = match at_once {
            Ok(n) => n,
            // Thumbnails are still wanted.
            Err(_) if ahead => 1,
            Err(e) => return Err(e),
        };
        info!(
            "{}",
            t!(
                "pipeline.log.tiles_at_once",
                n = at_once,
                budget = budget / (1 << 20)
            )
        );
        let busy = largest(&sift_needs).max(largest(&decode_needs).saturating_mul(at_once as u64));
        let mut to_keep = budget.saturating_sub(busy);
        if let Some(limit) = limit {
            to_keep = to_keep.min(limit.saturating_sub(scans.held()));
        }
        let kept_bytes = Arc::new(Mutex::new(0u64));
        let one = |&k: &usize| {
            let (path, stamp, downscale) = (paths[k].clone(), stamps[k], p.downscale);
            let (scans, kept_bytes) = (Arc::clone(scans), Arc::clone(&kept_bytes));
            let done = interruptible(obs, move || {
                prepare(&path, stamp, downscale, &scans, |bytes, factor| {
                    // A scan small enough to be searched at full size
                    // decodes in a fraction of the time its search takes:
                    // not worth the memory during a stitch.
                    if !ahead && factor <= 1.0 {
                        return false;
                    }
                    let mut total = kept_bytes.lock().unwrap_or_else(PoisonError::into_inner);
                    let fits = total.saturating_add(bytes) <= to_keep;
                    if fits {
                        *total += bytes;
                    }
                    fits
                })
            });
            match done {
                Err(e) if !ahead || matches!(e, StitchError::Cancelled) => Err(e),
                _ => Ok(()),
            }
        };
        let to_prepare: Vec<usize> = todo
            .iter()
            .copied()
            .filter(|&k| missing[k] == Missing::Copy)
            .collect();
        if at_once == 1 {
            to_prepare.iter().try_for_each(one)?;
        } else if !to_prepare.is_empty() {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(at_once)
                .build()
                .map_err(|e| StitchError::Io(std::io::Error::other(e)))?;
            // Several tiles at once, each with OpenCV on one thread, so the
            // thread count stays within --jobs.
            cv_threads::set(1);
            pool.install(|| {
                use rayon::prelude::*;
                to_prepare.par_iter().try_for_each(one)
            })?;
        }
        // Decoding is over; its buffers are not needed for the pyramids.
        flatstitch_simd::release_free_memory();
        if ahead {
            let mut fits = sift_needs.iter().map(|&n| n <= budget);
            todo.retain(|_| fits.next().unwrap_or(false));
        }
    }

    cv_threads::set(rayon::current_num_threads());
    // One thread takes the tiles in turn: OpenCV itself uses all cores.
    let (send, results) = mpsc::channel();
    let list: Vec<(PathBuf, Option<Stamp>)> = todo
        .iter()
        .map(|&k| (paths[k].clone(), stamps[k]))
        .collect();
    let store = Arc::clone(scans);
    let thread = std::thread::Builder::new().spawn(move || {
        for (path, stamp) in list {
            // Nobody listens any more after a cancellation.
            if send
                .send(search_one(&path, stamp, &search, &store))
                .is_err()
            {
                return;
            }
        }
    })?;
    let mut waiting = Waiting::new(thread, results);
    let mut todo = todo.into_iter().peekable();
    for k in 0..paths.len() {
        if todo.next_if_eq(&k).is_some() {
            match waiting.next(obs)? {
                Err(e) if !ahead => return Err(e),
                _ => {}
            }
        }
        searched(k)?;
    }
    Ok(())
}

/// Features of one scan whose working copy is ready. The result is stored
/// even if the caller has stopped waiting.
fn search_one(path: &Path, stamp: Option<Stamp>, s: &Search, scans: &Scans) -> Result<()> {
    // The same file given twice.
    if scans.missing(path, s) == Missing::Nothing {
        return Ok(());
    }
    let (small, factor, info) = scans
        .take_small(path)
        .ok_or_else(|| StitchError::CannotRead(path.to_path_buf()))?;
    let f = features_of(&small, info.size, s.detector, s.max)?;
    scans.put_found(path, stamp, (s.detector, s.max, factor), f);
    Ok(())
}

/// Everything the registration needs to know about the tiles.
fn detect_all(
    paths: &[PathBuf],
    p: &StitchOptions,
    obs: &dyn Observer,
    scans: &Arc<Scans>,
) -> Result<Detected> {
    let mut out = Detected {
        kept: KeptTiles::new(paths.len()),
        ..Detected::default()
    };
    complete(paths, p, obs, scans, Purpose::Stitch, |k| {
        check(obs)?;
        let t = scans
            .tile(&paths[k])
            .ok_or_else(|| StitchError::CannotRead(paths[k].clone()))?;
        obs.progress(Stage::Features, k + 1, paths.len());
        log_feature_count(paths, k, &t.features);
        out.features.push(t.features);
        out.tiles.push(t.decoded.info);
        out.meta.push(t.decoded.meta);
        out.thumbs.push(t.decoded.check);
        out.factors.push(t.factor);
        if let Some(img) = t.pixels {
            out.kept.put(k, img);
        }
        Ok(())
    })?;
    Ok(out)
}

/// Ш-8: decode `paths` and look for their features before the user asks
/// for a stitch, into `scans`. Errors are not reported here, except for
/// unreadable files to the thumbnails' receiver; the stitch finds the
/// rest itself. Must not run at the same time as a stitch: cancel it and
/// wait until it returns.
pub fn search_ahead(
    paths: &[PathBuf],
    p: &StitchOptions,
    scans: &Arc<Scans>,
    obs: &dyn Observer,
) -> Result<()> {
    p.validate()?;
    wait_for_abandoned(|| obs.is_cancelled());
    check(obs)?;
    let r = with_jobs(p.jobs, || {
        let purpose = Purpose::Ahead {
            pixels: AHEAD_PIXELS,
        };
        complete(paths, p, obs, scans, purpose, |_| Ok(()))
    });
    flatstitch_simd::release_free_memory();
    r
}

fn file_name(paths: &[PathBuf], k: usize) -> String {
    paths[k]
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn log_feature_count(paths: &[PathBuf], i: usize, f: &Features) {
    info!(
        "{}",
        t!(
            "pipeline.log.feature_count",
            i = i,
            name = file_name(paths, i),
            n = f.points.len()
        )
    );
}

/// The factor for a second search at about twice the resolution (Ш-1),
/// a whole number like the auto factor, or `None` when the tile was
/// already searched at full size.
fn finer(factor: f64) -> Option<f64> {
    (factor > 1.0).then(|| (factor / 2.0).floor().max(1.0))
}

/// Tiles worth a second search (Ш-1): every tile without a confirmed
/// link and, when the links leave several groups, every tile outside the
/// largest one. Only tiles that were searched on a reduced copy.
fn tiles_to_refine(n: usize, edges: &[Edge], factors: &[f64]) -> Vec<usize> {
    let groups = connected_components(n, edges);
    if groups.len() < 2 {
        return Vec::new();
    }
    let largest = groups
        .iter()
        .enumerate()
        .max_by_key(|(k, g)| (g.len(), std::cmp::Reverse(*k)))
        .map(|(k, _)| k)
        .unwrap_or(0);
    let mut out: Vec<usize> = groups
        .iter()
        .enumerate()
        .filter(|&(k, g)| k != largest || g.len() == 1)
        .flat_map(|(_, g)| g.iter().copied())
        .filter(|&t| finer(factors[t]).is_some())
        .collect();
    out.sort_unstable();
    out
}

/// Links the pixel check confirmed.
fn confirmed_edges(c: &[(Edge, verify::Check)]) -> Vec<Edge> {
    c.iter()
        .filter(|(_, k)| k.verdict == Verdict::Confirmed)
        .map(|(e, _)| e.clone())
        .collect()
}

/// Ш-3: the pairs worth matching in full. One tile's strongest features
/// are matched with all of the other tile's, and the model they agree on
/// must be confirmed by the pixels with NCC of at least 0.3; trying both
/// directions keeps more weak overlaps (s30: 84 of 89 true links against
/// 80) at the same cost. A blank overlap cannot be judged and stays a
/// candidate, so it is still reported (К-1).
fn select_pairs(
    pairs: &[(usize, usize)],
    feats: &[Features],
    thumbs: &[Thumb],
    p: &StitchOptions,
    obs: &dyn Observer,
) -> Vec<(usize, usize)> {
    use rayon::prelude::*;
    if p.pair_selection == 0 || p.detector != Detector::Sift {
        return pairs.to_vec();
    }
    let strongest: Vec<Strongest> = feats
        .par_iter()
        .map(|f| Strongest::of(f, p.pair_selection))
        .collect();
    let q = QuickParams::default();
    pairs
        .par_iter()
        .copied()
        .filter(|&(i, j)| {
            let looks_linked = |a: usize, b: usize| {
                quick_model(&strongest[a], &feats[a], &feats[b], &q).is_some_and(|m| {
                    let c = verify::check(&thumbs[a], &thumbs[b], &m);
                    c.verdict == Verdict::Unreliable || c.ncc >= PAIR_SELECTION_NCC
                })
            };
            // Я-5: the caller checks again and drops the cut list.
            !obs.is_cancelled() && (looks_linked(i, j) || looks_linked(j, i))
        })
        .collect()
}

/// Match `pairs` and check every link found by its pixels (К-1).
fn match_and_check(
    pairs: &[(usize, usize)],
    feats: &[Features],
    thumbs: &[Thumb],
    pp: &PairParams,
    obs: &dyn Observer,
) -> Result<Vec<(Edge, verify::Check)>> {
    let edges = timings::time(Step::Matching, || {
        register_pairs(feats, pairs, pp, &|done, total, _| {
            obs.progress(Stage::Matching, done, total);
            !obs.is_cancelled()
        })
    })?;
    Ok(timings::time(Step::Verify, || {
        verify::check_edges(thumbs, edges)
    }))
}

/// Run `f` on a thread pool sized by `jobs` (0 = all cores), with
/// OpenCV limited to the same number of threads (Ш-7). The caller's
/// `tracing` subscriber (possibly thread-local, as in the GUI job) stays
/// in effect inside the pool - but only on the thread running `f`:
/// events logged inside parallel iterators would not reach it.
pub fn with_jobs<R: Send>(jobs: usize, f: impl FnOnce() -> R + Send) -> R {
    let mut builder = rayon::ThreadPoolBuilder::new();
    if jobs > 0 {
        builder = builder.num_threads(jobs);
    }
    flatstitch_simd::return_large_blocks();
    let _restore = cv_threads::Restore::later();
    cv_threads::set(jobs);
    let dispatch = tracing::dispatcher::get_default(|d| d.clone());
    match builder.build() {
        Ok(pool) => pool.install(|| tracing::dispatcher::with_default(&dispatch, f)),
        Err(_) => f(),
    }
}

/// Stage 1: features of every tile and all-pairs registration.
pub fn register(inputs: &[PathBuf], p: &StitchOptions, obs: &dyn Observer) -> Result<Registration> {
    register_keeping(inputs, p, obs).map(|(reg, _)| reg)
}

/// [`register`], also returning the decoded tiles that fit the memory
/// budget, for [`render_group_with`].
pub fn register_keeping(
    inputs: &[PathBuf],
    p: &StitchOptions,
    obs: &dyn Observer,
) -> Result<(Registration, KeptTiles)> {
    register_with(inputs, p, obs, &Arc::default())
}

/// [`register_keeping`], using what `scans` already has.
fn register_with(
    inputs: &[PathBuf],
    p: &StitchOptions,
    obs: &dyn Observer,
    scans: &Arc<Scans>,
) -> Result<(Registration, KeptTiles)> {
    p.validate()?;
    if inputs.len() < 2 {
        return Err(StitchError::NeedTwoImages);
    }
    let n = inputs.len();
    info!("{}", t!("pipeline.log.loading_features", n = n));
    let Detected {
        features: mut feats,
        tiles,
        meta,
        thumbs,
        mut factors,
        kept,
    } = detect_all(inputs, p, obs, scans)?;

    info!(
        "{}",
        t!("pipeline.log.comparing_pairs", n = n * (n - 1) / 2)
    );
    let pp = PairParams {
        detector: p.detector,
        ratio: p.match_ratio,
        reproj_thresh: p.reproj_thresh,
        min_inliers: p.min_inliers,
    };
    if p.detector == Detector::Sift {
        let kernel = flatstitch_simd::kernel(128);
        tracing::debug!("{}", t!("registration.log.kernel", kernel = kernel));
    }
    let pairs: Vec<(usize, usize)> = (0..n)
        .flat_map(|i| (i + 1..n).map(move |j| (i, j)))
        .collect();
    let selected = timings::time(Step::PairSelection, || {
        select_pairs(&pairs, &feats, &thumbs, p, obs)
    });
    check(obs)?;
    info!(
        "{}",
        t!(
            "pipeline.log.pairs_selected",
            n = selected.len(),
            total = pairs.len()
        )
    );
    let mut checked = match_and_check(&selected, &feats, &thumbs, &pp, obs)?;
    let mut counts = PairCounts {
        all: pairs.len(),
        selected: selected.len(),
        between_groups: 0,
    };

    // Ш-3: the selection may miss a weak overlap. If the links leave
    // several groups, every pair between groups is matched in full.
    let groups = connected_components(n, &confirmed_edges(&checked));
    if groups.len() > 1 {
        let mut group_of = vec![0; n];
        for (g, members) in groups.iter().enumerate() {
            for &k in members {
                group_of[k] = g;
            }
        }
        let tried: std::collections::HashSet<(usize, usize)> = selected.iter().copied().collect();
        let between: Vec<(usize, usize)> = pairs
            .iter()
            .copied()
            .filter(|&(i, j)| group_of[i] != group_of[j] && !tried.contains(&(i, j)))
            .collect();
        if !between.is_empty() {
            info!(
                "{}",
                t!(
                    "pipeline.log.pairs_between_groups",
                    groups = groups.len(),
                    n = between.len()
                )
            );
            counts.between_groups = between.len();
            checked.extend(match_and_check(&between, &feats, &thumbs, &pp, obs)?);
            checked.sort_by_key(|(e, _)| (e.i, e.j));
        }
    }

    // Ш-1: a tile left out at the working resolution is searched again at
    // twice the resolution, and its unconfirmed pairs matched again.
    let confirmed = confirmed_edges;
    // A finer copy costs about four times the memory: tiles that would
    // not fit the budget keep their first search.
    let budget = memory::budget(p.max_memory_mb);
    let refined: Vec<usize> = tiles_to_refine(n, &confirmed(&checked), &factors)
        .into_iter()
        .filter(|&k| {
            finer(factors[k]).is_some_and(|f| memory::tile_need(tiles[k].size, f) <= budget)
        })
        .collect();
    if !refined.is_empty() {
        let names = refined
            .iter()
            .map(|&k| file_name(inputs, k))
            .collect::<Vec<_>>()
            .join(", ");
        info!("{}", t!("pipeline.log.refining", names = names));
        for &k in &refined {
            let factor = finer(factors[k]).unwrap_or(1.0);
            let (path, img) = (inputs[k].clone(), kept.peek(k));
            let (detector, max) = (p.detector, p.max_features);
            let f = interruptible(obs, move || {
                let (small, size) = {
                    let img = match img {
                        Some(img) => img,
                        None => Arc::new(decode(&path)?.0),
                    };
                    let small = working_copy(image::to_gray_u8(&img)?, factor)?;
                    (small, image::size_of(&img))
                };
                features_of(&small, size, detector, max)
            })?;
            log_feature_count(inputs, k, &f);
            feats[k] = f;
            factors[k] = factor;
        }
        let linked: std::collections::HashSet<(usize, usize)> =
            confirmed(&checked).iter().map(|e| (e.i, e.j)).collect();
        let again: Vec<(usize, usize)> = pairs
            .iter()
            .copied()
            .filter(|&(i, j)| {
                (refined.contains(&i) || refined.contains(&j)) && !linked.contains(&(i, j))
            })
            .collect();
        checked.retain(|(e, _)| !again.contains(&(e.i, e.j)));
        checked.extend(match_and_check(&again, &feats, &thumbs, &pp, obs)?);
        checked.sort_by_key(|(e, _)| (e.i, e.j));
    }
    drop(thumbs);
    let feature_counts = feats.iter().map(|f| f.points.len()).collect();
    // Logged after sorting, so the output does not depend on scheduling.
    for (e, _) in &checked {
        info!(
            "{}",
            t!(
                "registration.log.inliers",
                i = e.i,
                j = e.j,
                n = e.num_inliers
            )
        );
    }
    let name = |k: usize| file_name(inputs, k);
    let (mut edges, mut unreliable, mut checks) = (Vec::new(), Vec::new(), Vec::new());
    // Logged here, on the caller's thread, so the GUI sees the warnings.
    for (e, c) in checked {
        let ncc = format!("{:.2}", c.ncc);
        match c.verdict {
            Verdict::Confirmed => {
                info!(
                    "{}",
                    t!(
                        "registration.log.link_confirmed",
                        i = e.i,
                        j = e.j,
                        ncc = ncc
                    )
                );
            }
            Verdict::Rejected => {
                info!(
                    "{}",
                    t!(
                        "registration.log.link_rejected",
                        i = e.i,
                        j = e.j,
                        ncc = ncc
                    )
                );
            }
            Verdict::Unreliable => {
                warn!(
                    "{}",
                    t!(
                        "pipeline.warning.unreliable_link",
                        a = name(e.i),
                        b = name(e.j)
                    )
                );
            }
        }
        checks.push(LinkCheck {
            i: e.i,
            j: e.j,
            num_inliers: e.num_inliers,
            model: e.model,
            check: c,
        });
        match c.verdict {
            Verdict::Confirmed => edges.push(e),
            Verdict::Unreliable => unreliable.push(e),
            Verdict::Rejected => {}
        }
    }
    if edges.is_empty() {
        return Err(StitchError::NoMatches);
    }
    let reg = Registration {
        tiles,
        meta,
        feature_counts,
        edges,
        unreliable,
        checks,
        refined,
        pairs: counts,
    };
    Ok((reg, kept))
}

/// Stage 2: connected groups, spanning tree, bundle adjustment,
/// auto-orient and canvas for each group.
pub fn layout_groups(reg: &Registration, p: &StitchOptions) -> Vec<GroupLayout> {
    let n = reg.tiles.len();
    let groups = connected_components(n, &reg.edges);
    if groups.len() > 1 {
        let sizes = groups
            .iter()
            .map(|g| g.len().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        warn!(
            "{}",
            t!(
                "pipeline.warning.disconnected_groups",
                n = groups.len(),
                sizes = sizes
            )
        );
    }
    let shapes: Vec<Size> = reg.tiles.iter().map(|t| t.size).collect();
    groups
        .into_iter()
        .enumerate()
        .map(|(gi, members)| {
            let edges: Vec<Edge> = reg
                .edges
                .iter()
                .filter(|e| members.contains(&e.i) && members.contains(&e.j))
                .cloned()
                .collect();
            let local_ref = members[0];
            let tree = max_spanning_tree(n, &edges);
            let mut poses = initial_poses(n, &tree, local_ref);
            if p.bundle_adjustment && members.len() > 2 {
                info!(
                    "{}",
                    t!(
                        "registration.log.bundle_adjust_start",
                        n_images = poses.len() - 1,
                        n_edges = edges.len()
                    )
                );
                poses = bundle_adjust(n, &edges, &poses, local_ref, &BundleParams::default());
            }
            let mut auto_orient_deg = 0;
            if p.auto_orient {
                let (oriented, deg) = snap_output_orientation(&poses, &members);
                poses = oriented;
                auto_orient_deg = deg;
                if deg != 0 {
                    info!("{}", t!("pipeline.log.auto_oriented", degrees = deg));
                }
            }
            let layout = compute_canvas(&shapes, &poses);
            info!(
                "{}",
                t!(
                    "pipeline.log.canvas_size",
                    i = gi + 1,
                    w = layout.size.w,
                    h = layout.size.h,
                    n = members.len()
                )
            );
            GroupLayout {
                members,
                edges,
                poses,
                auto_orient_deg,
                layout,
            }
        })
        .collect()
}

/// Resolution and colour profile of a group's result (Я-1), with a
/// warning when the scans disagree. Resolutions within 1 % are equal: a
/// scanner may state 300 dpi in one file and 118 per cm in another.
fn output_meta(reg: &Registration, g: &GroupLayout, color: bool, names: &[PathBuf]) -> ScanMeta {
    // The first tile is the one the others are laid out against.
    let known: Vec<(usize, [f64; 2])> = g
        .members
        .iter()
        .filter_map(|&k| Some((k, reg.meta[k].dpi?)))
        .collect();
    let dpi = known.first().map(|&(k, d)| {
        let close = |a: f64, b: f64| (a - b).abs() <= 0.01 * a.max(b);
        let other = known
            .iter()
            .find(|(_, e)| !close(d[0], e[0]) || !close(d[1], e[1]));
        if let Some(&(j, e)) = other {
            let show = |d: [f64; 2]| {
                if close(d[0], d[1]) {
                    format!("{:.0}", d[0])
                } else {
                    format!("{:.0}x{:.0}", d[0], d[1])
                }
            };
            warn!(
                "{}",
                t!(
                    "pipeline.warning.different_dpi",
                    a = file_name(names, k),
                    dpi_a = show(d),
                    b = file_name(names, j),
                    dpi_b = show(e)
                )
            );
        }
        // A tile laid sideways has its axes swapped in the result.
        let sideways = g
            .poses
            .get(&k)
            .is_some_and(|q| q.theta().sin().abs() > std::f64::consts::FRAC_1_SQRT_2);
        if sideways {
            [d[1], d[0]]
        } else {
            d
        }
    });

    // One profile for all, of the result's colour space, or none.
    let profile = |k: usize| reg.meta[k].icc.as_deref();
    let first = profile(g.members[0]);
    let same = g.members.iter().all(|&k| profile(k) == first);
    let space: &[u8] = if color { b"RGB " } else { b"GRAY" };
    let fits = first.is_none_or(|i| icc_space(i) == Some(space));
    if !same || !fits {
        warn!("{}", t!("pipeline.warning.icc_dropped"));
    }
    let icc = reg.meta[g.members[0]].icc.clone();
    ScanMeta {
        dpi,
        icc: icc.filter(|_| same && fits),
    }
}

/// A group's tiles while it is rendered: taken from the registration or
/// decoded when the first band needs them, freed after the last (Ш-4).
struct TileSource<'a> {
    inputs: &'a [PathBuf],
    reg: &'a Registration,
    members: &'a [usize],
    kept: &'a KeptTiles,
    /// Pixels and the number of bands still to come, per group member.
    slots: Vec<Mutex<(Option<Arc<Mat>>, usize)>>,
    obs: &'a dyn Observer,
}

impl TileSource<'_> {
    fn get(&self, m: usize) -> Result<Arc<Mat>> {
        // Other bands wanting the same tile wait here for one decoding.
        let mut slot = self.slots[m].lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(img) = &slot.0 {
            return Ok(Arc::clone(img));
        }
        let k = self.members[m];
        let img = match self.kept.take(k) {
            Some(img) => img,
            None => {
                let path = self.inputs[k].clone();
                let img = interruptible(self.obs, move || Ok(decode(&path)?.0))?;
                let info = &self.reg.tiles[k];
                if image::size_of(&img) != info.size || Depth::of(&img) != info.depth {
                    // Replaced on disk since the registration.
                    return Err(StitchError::CannotRead(self.inputs[k].clone()));
                }
                Arc::new(img)
            }
        };
        slot.0 = Some(Arc::clone(&img));
        Ok(img)
    }

    /// A band has finished with its tiles.
    fn release(&self, tiles: &[usize]) {
        for &m in tiles {
            let mut slot = self.slots[m].lock().unwrap_or_else(PoisonError::into_inner);
            slot.1 = slot.1.saturating_sub(1);
            if slot.1 == 0 {
                slot.0 = None;
            }
        }
    }
}

/// Stage 3: blend one group and write it to `dest`.
pub fn render_group(
    inputs: &[PathBuf],
    reg: &Registration,
    g: &GroupLayout,
    group: (usize, usize),
    dest: &Path,
    p: &StitchOptions,
    obs: &dyn Observer,
) -> Result<()> {
    render_group_with(inputs, reg, &KeptTiles::default(), g, group, dest, p, obs)
}

/// [`render_group`] using the tiles kept by [`register_keeping`].
#[allow(clippy::too_many_arguments)] // the stages' results and their context
pub fn render_group_with(
    inputs: &[PathBuf],
    reg: &Registration,
    kept: &KeptTiles,
    g: &GroupLayout,
    (gi, ng): (usize, usize),
    dest: &Path,
    p: &StitchOptions,
    obs: &dyn Observer,
) -> Result<()> {
    check(obs)?;
    let transparent = p.background == Background::Transparent;
    // К-2: one format for the whole group, decided before blending: the
    // deepest samples, and colour if any tile has it.
    let tiles = || g.members.iter().map(|&i| &reg.tiles[i]);
    let depth = if tiles().any(|t| t.depth == Depth::U16) {
        Depth::U16
    } else {
        Depth::U8
    };
    let color = tiles().any(|t| t.color);
    let options = BlendOptions {
        colors: if color { 3 } else { 1 },
        depth,
        alpha: transparent,
        power: p.sharpen_power as f32,
        // Under transparency uncovered pixels are still white beneath
        // alpha 0, so viewers that ignore alpha show what v1.0 did.
        black: p.background == Background::Black,
        interpolation: p.interpolation,
    };
    let placed: Vec<(Size, crate::Rigid)> = g
        .members
        .iter()
        .map(|k| (reg.tiles[*k].size, g.layout.affine[k]))
        .collect();
    let plan = Plan::new(&placed, g.layout.size);
    let size = plan.size();
    let frac = plan.gaps as f64 / (size.w * size.h).max(1) as f64;
    if frac > 0.003 && !transparent {
        warn!(
            "{}",
            t!(
                "pipeline.warning.gap_pixels",
                pixels = plan.gaps,
                percent = format!("{:.1}", 100.0 * frac)
            )
        );
    }
    let meta = output_meta(reg, g, color, inputs);

    // As many bands at once as threads and memory allow.
    let band_bytes = plan.band_bytes(&options).max(1);
    let budget = memory::budget(p.max_memory_mb);
    let threads = rayon::current_num_threads();
    let workers = usize::try_from(budget / band_bytes)
        .unwrap_or(usize::MAX)
        .clamp(1, threads);
    info!(
        "{}",
        t!(
            "pipeline.log.memory_estimate",
            mb = (band_bytes * workers as u64).div_ceil(1 << 20)
        )
    );

    let spec = TiffSpec {
        size,
        channels: options.channels(),
        bits: if depth == Depth::U16 { 16 } else { 8 },
        has_alpha: transparent,
        compression: p.compression,
        dpi: meta.dpi,
        icc: meta.icc.as_deref(),
    };
    let big = spec.needs_big();
    if big {
        info!("{}", t!("io.log.bigtiff"));
    }

    let bands = plan.bands();
    let needed: Vec<Vec<usize>> = (0..bands).map(|b| plan.tiles_of(b)).collect();
    let mut uses = vec![0; g.members.len()];
    for &m in needed.iter().flatten() {
        uses[m] += 1;
    }
    let source = TileSource {
        inputs,
        reg,
        members: &g.members,
        kept,
        slots: uses.into_iter().map(|n| Mutex::new((None, n))).collect(),
        obs,
    };
    let renderer = Renderer {
        plan: &plan,
        options,
        tile: &|m| source.get(m),
    };
    let strip_bytes = spec.row_bytes() * spec.rows_per_strip();
    // Ш-8: the preview is summed up band by band; reading the finished
    // file back for it took longer than the stitch itself.
    let shrink = obs.preview_size(gi).and_then(|max| {
        let samples = Samples {
            channels: options.channels(),
            wide: depth == Depth::U16,
            over_white: false,
        };
        Shrink::new((size.w, size.h), max, samples)
    });
    let mut preview = shrink.as_ref().map(Shrink::start);
    let compositing = Stage::Compositing {
        group: gi,
        groups: ng,
    };
    let saving = Stage::Saving {
        group: gi,
        groups: ng,
    };

    // Я-4: under a temporary name until complete; dropped on any error.
    let file = PendingFile::create(dest)?;
    let mut writer = writer_on(&file, spec, big)?;
    timings::time(Step::Render, || {
        // Bands take one thread each.
        cv_threads::set(1);
        ordered::run(
            bands,
            workers,
            2 * workers,
            || (Scratch::default(), Vec::new(), Packer::new(p.compression)),
            |(scratch, pixels, packer), b| {
                timings::time(Step::Composite, || renderer.band(b, scratch, pixels))?;
                source.release(&needed[b]);
                let part: Option<Part> = shrink.as_ref().map(|s| s.rows(b * BAND_ROWS, pixels));
                timings::time(Step::Save, || {
                    let strips = pixels.chunks(strip_bytes.max(1));
                    let strips = strips
                        .map(|s| packer.pack(s))
                        .collect::<std::io::Result<Vec<_>>>()?;
                    Ok((strips, part))
                })
            },
            |b, (strips, part)| {
                if let (Some(s), Some(total), Some(part)) = (&shrink, &mut preview, &part) {
                    s.add(total, part);
                }
                for s in &strips {
                    writer.strip(s)?;
                }
                obs.progress(compositing, b + 1, bands);
                Ok(())
            },
            || obs.is_cancelled(),
        )
    })?;
    check(obs)?;
    obs.progress(saving, 0, 1);
    writer.finish()?;
    // The file may have appeared while the scans were being stitched.
    check_destination(dest, inputs, p.overwrite)?;
    file.commit()?;
    info!("{}", t!("pipeline.log.saved", path = dest.display()));
    obs.progress(saving, 1, 1);
    obs.written(dest);
    if let (Some(s), Some(total)) = (&shrink, &preview) {
        obs.preview(dest, s.finish(total));
    }
    Ok(())
}

/// Stitch `inputs` into `output`. With several disconnected groups one
/// `<stem>_partN` file per group is written. Returns the written paths.
pub fn stitch(
    inputs: &[PathBuf],
    output: &Path,
    p: &StitchOptions,
    obs: &dyn Observer,
) -> Result<Vec<PathBuf>> {
    stitch_with(inputs, output, p, obs, &Arc::default())
}

/// [`stitch`], using what `scans` already has and adding to it (Ш-8). The
/// result is the same.
pub fn stitch_with(
    inputs: &[PathBuf],
    output: &Path,
    p: &StitchOptions,
    obs: &dyn Observer,
    scans: &Arc<Scans>,
) -> Result<Vec<PathBuf>> {
    p.validate()?;
    // Refuse a forbidden name before the slow part, and every part file
    // before the first is written.
    check_destination(output, inputs, p.overwrite)?;
    // Not on top of what a cancelled run is still computing.
    wait_for_abandoned(|| obs.is_cancelled());
    check(obs)?;
    let result = with_jobs(p.jobs, || {
        let (reg, kept) = register_with(inputs, p, obs, scans)?;
        let groups = timings::time(Step::Layout, || layout_groups(&reg, p));
        let ng = groups.len();
        if ng > 1 {
            for gi in 0..ng {
                check_destination(&part_path(output, gi + 1), inputs, p.overwrite)?;
            }
        }
        let mut written = Vec::with_capacity(ng);
        for (gi, g) in groups.iter().enumerate() {
            obs.progress(
                Stage::Layout {
                    group: gi,
                    groups: ng,
                },
                1,
                1,
            );
            let dest = if ng == 1 {
                output.to_path_buf()
            } else {
                part_path(output, gi + 1)
            };
            render_group_with(inputs, &reg, &kept, g, (gi, ng), &dest, p, obs)?;
            written.push(dest);
        }
        Ok(written)
    });
    settle(result, obs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The program exits after an error, and must not do so while
    /// OpenCV is computing.
    #[test]
    fn a_failure_waits_for_the_running_step() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let run = |e: StitchError| {
            let done = Arc::new(AtomicBool::new(false));
            let d = Arc::clone(&done);
            let (tx, rx) = mpsc::channel::<()>();
            let t = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                d.store(true, Ordering::SeqCst);
                drop(tx);
            });
            drop(Waiting::new(t, rx));
            assert!(settle(Err::<(), _>(e), &NoObserver).is_err());
            done.load(Ordering::SeqCst)
        };
        assert!(run(StitchError::NeedTwoImages));
        assert!(!run(StitchError::Cancelled));
    }

    /// Ш-8: a stitch may keep as many pixels as its memory budget allows.
    /// Cancelled, it must not leave them to a program that only waits.
    #[test]
    fn cancelled_stitch_leaves_no_more_than_the_limit() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/grid4_rgb8");
        let paths: Vec<PathBuf> = (0..4).map(|k| dir.join(format!("tile_0{k}.png"))).collect();
        if !paths.iter().all(|p| p.exists()) {
            eprintln!("skipped: run tests/tools/gen_fixtures.py first");
            return;
        }
        let p = StitchOptions {
            downscale: Downscale::Factor(2.0),
            ..StitchOptions::default()
        };
        let scans = Arc::<Scans>::default();
        let one = 820 * 620 * 3;
        // Cancelled at the first tile, and again when all are searched.
        for stop_at in [0, 3] {
            let r = complete(&paths, &p, &NoObserver, &scans, Purpose::Stitch, |k| {
                if k == stop_at {
                    Err(StitchError::Cancelled)
                } else {
                    Ok(())
                }
            });
            assert!(matches!(r, Err(StitchError::Cancelled)));
            wait_for_abandoned(|| false);
            assert_eq!(scans.held(), 4 * one, "nothing to limit");
            let ahead = Purpose::Ahead { pixels: 2 * one };
            complete(&paths, &p, &NoObserver, &scans, ahead, |_| Ok(())).unwrap();
            assert!(scans.held() <= 2 * one, "{} bytes held", scans.held());
            scans.keep_only(&[]);
        }
    }

    #[test]
    fn auto_factor() {
        let f = |w, h| Downscale::Auto.factor_for(Size { w, h });
        assert_eq!(f(2480, 3508), 2.0); // A4, 300 dpi
        assert_eq!(f(4960, 7016), 4.0); // A4, 600 dpi
        assert_eq!(f(1240, 1754), 1.0); // 2.2 Mp
        assert_eq!(f(100, 100), 1.0);
        assert_eq!(
            Downscale::Factor(2.5).factor_for(Size { w: 10, h: 10 }),
            2.5
        );
        assert_eq!(finer(4.0), Some(2.0));
        assert_eq!(finer(3.0), Some(1.0));
        assert_eq!(finer(2.5), Some(1.0));
        assert_eq!(finer(1.0), None);
        assert_eq!("AUTO".parse::<Downscale>(), Ok(Downscale::Auto));
        assert_eq!("2".parse::<Downscale>(), Ok(Downscale::Factor(2.0)));
        assert!("x".parse::<Downscale>().is_err());
    }

    /// Ш-1: tiles outside the largest group, and lone tiles, are searched
    /// again; tiles already at full size are not.
    #[test]
    fn which_tiles_are_refined() {
        let edge = |i, j| Edge {
            i,
            j,
            model: crate::Rigid::identity(),
            num_inliers: 20,
            src_pts: Vec::new(),
            dst_pts: Vec::new(),
        };
        let f = [2.0; 6];
        assert!(tiles_to_refine(3, &[edge(0, 1), edge(1, 2)], &f[..3]).is_empty());
        // {0,1,2} {3,4} {5}
        let e = [edge(0, 1), edge(1, 2), edge(3, 4)];
        assert_eq!(tiles_to_refine(6, &e, &f), vec![3, 4, 5]);
        assert_eq!(
            tiles_to_refine(6, &e, &[2.0, 2.0, 2.0, 1.0, 2.0, 1.0]),
            vec![4]
        );
        // Two lone tiles: both.
        assert_eq!(tiles_to_refine(2, &[], &[4.0, 4.0]), vec![0, 1]);
    }

    #[test]
    fn destination_rules() {
        let d = std::env::temp_dir().join(format!("fs-dest-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let scan = d.join("scan.png");
        let old = d.join("old.tiff");
        std::fs::write(&scan, b"x").unwrap();
        std::fs::write(&old, b"x").unwrap();
        let inputs = vec![scan.clone()];
        let other_spelling = d.join(".").join("scan.png");
        assert!(check_destination(&d.join("new.tiff"), &inputs, false).is_ok());
        assert!(matches!(
            check_destination(&old, &inputs, false),
            Err(StitchError::OutputExists(_))
        ));
        assert!(check_destination(&old, &inputs, true).is_ok());
        for overwrite in [false, true] {
            assert!(matches!(
                check_destination(&other_spelling, &inputs, overwrite),
                Err(StitchError::OutputIsInput(_))
            ));
        }
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn option_limits() {
        assert!(StitchOptions::default().validate().is_ok());
        for bad in [
            StitchOptions {
                downscale: Downscale::Factor(f64::NAN),
                ..Default::default()
            },
            StitchOptions {
                downscale: Downscale::Factor(0.0),
                ..Default::default()
            },
            StitchOptions {
                match_ratio: f64::INFINITY,
                ..Default::default()
            },
            StitchOptions {
                min_inliers: 0,
                ..Default::default()
            },
            StitchOptions {
                sharpen_power: -1.0,
                ..Default::default()
            },
        ] {
            assert!(matches!(
                bad.validate(),
                Err(StitchError::InvalidOption { .. })
            ));
        }
    }

    #[test]
    fn part_names() {
        assert_eq!(
            part_path(Path::new("/a/out.tiff"), 2),
            PathBuf::from("/a/out_part2.tiff")
        );
        assert_eq!(part_path(Path::new("out"), 1), PathBuf::from("out_part1"));
    }

    #[test]
    fn default_output_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("fs-defout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("a.png");
        std::fs::write(&input, b"x").unwrap();
        let inputs = vec![input];
        let first = default_output_path(&inputs);
        assert_eq!(first.file_name().unwrap(), "stitched.tiff");
        std::fs::write(&first, b"x").unwrap();
        assert_eq!(
            default_output_path(&inputs).file_name().unwrap(),
            "stitched_2.tiff"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
