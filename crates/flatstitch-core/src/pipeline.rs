//! End to end: features, all-pairs registration, layout per connected
//! group, streaming composite, TIFF (port of `pipeline.py`).
//!
//! Each tile is decoded twice: once for features (then freed) and once,
//! one at a time, while compositing. Peak memory is the canvas plus one
//! tile, independent of the tile count (TZ F-8).

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use flatstitch_i18n::t;
use opencv::core::Mat;
use opencv::prelude::*;
use tracing::{info, warn};

use crate::bundle::{bundle_adjust, BundleParams};
use crate::canvas::{compute_canvas, Layout, Size};
use crate::compositor::{bytes_per_pixel, finalize, Interpolation, StreamingCompositor};
use crate::error::{Result, StitchError};
use crate::features::{detect, Detector, Features};
use crate::graph::{connected_components, initial_poses, max_spanning_tree, Edge, Poses};
use crate::image::{self, Depth};
use crate::memory;
use crate::orient::snap_output_orientation;
use crate::register::{quick_model, register_pairs, PairParams, QuickParams, Strongest};
use crate::tiff_out::{save_tiff, Compression};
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
            compression: Compression::Lzw,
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

/// A decoded tile reduced to what feature detection needs (Ш-7).
struct Prepared {
    info: TileInfo,
    thumb: Thumb,
    /// Grey working copy, reduced by `factor`.
    small: Mat,
    factor: f64,
}

/// Decode one tile and make its grey copies: the 1/8 one for the pixel
/// check and the working one, reduced by `factor` or by what
/// `p.downscale` gives for its size.
fn prepare(path: &Path, p: &StitchOptions, factor: Option<f64>) -> Result<Prepared> {
    let img = timings::time(Step::Decode, || image::load_image(path))?;
    let info = TileInfo {
        size: image::size_of(&img),
        depth: Depth::of(&img),
        color: image::is_color(&img),
    };
    let factor = factor.unwrap_or_else(|| p.downscale.factor_for(info.size));
    timings::time(Step::Features, || {
        let gray = image::to_gray_u8(&img)?;
        drop(img);
        // К-1: a 1/8 copy for the pixel check, whatever --downscale.
        let thumb = Thumb::new(&gray)?;
        let small = image::downscale(&gray, factor)?;
        Ok(Prepared {
            info,
            thumb,
            small,
            factor,
        })
    })
}

/// Features of a prepared tile, in its working copy's coordinates.
fn features_of(t: &Prepared, p: &StitchOptions) -> Result<Features> {
    timings::time(Step::Features, || {
        let mut f = detect(&t.small, p.detector, p.max_features)?;
        // The copy's size is rounded, so its true scale is taken from it.
        f.scale = [
            t.info.size.w as f64 / f64::from(t.small.cols().max(1)),
            t.info.size.h as f64 / f64::from(t.small.rows().max(1)),
        ];
        Ok(f)
    })
}

/// Features, tile metadata, pixel-check copies and reduction factors of
/// every tile.
type Detected = (Vec<Features>, Vec<TileInfo>, Vec<Thumb>, Vec<f64>);

/// Ш-7, in two steps. Decoding and reducing, single-threaded inside, run
/// for as many tiles at once as the memory budget allows. SIFT, whose
/// pyramid is many times the working copy, then runs one tile at a time
/// with OpenCV's threads: on s12 several tiles at once saved 0.4 s of
/// 1.0 s and took 3 GB more.
fn detect_all(paths: &[PathBuf], p: &StitchOptions, obs: &dyn Observer) -> Result<Detected> {
    // Needs come from the headers, before anything is decoded. A tile
    // whose header is not understood counts as the largest known one.
    let sizes: Vec<Option<Size>> = paths.iter().map(|q| memory::header_size(q)).collect();
    let need = |f: fn(Size, f64) -> u64| -> Vec<u64> {
        let known: Vec<Option<u64>> = sizes
            .iter()
            .map(|s| s.map(|s| f(s, p.downscale.factor_for(s))))
            .collect();
        let largest = known.iter().flatten().copied().max().unwrap_or(0);
        known.iter().map(|n| n.unwrap_or(largest)).collect()
    };
    let decode_needs = need(memory::decode_need);
    let kept: u64 = need(memory::work_bytes).iter().sum();
    let sift_needs: Vec<u64> = need(memory::sift_need)
        .iter()
        .map(|n| n.saturating_add(kept))
        .collect();
    let budget = memory::budget(p.max_memory_mb);
    let too_much = |k: usize, need: u64| StitchError::NotEnoughMemory {
        path: paths[k].clone(),
        need,
        budget,
    };
    if let Err(k) = memory::concurrent_tiles(budget, &sift_needs, 1) {
        return Err(too_much(k, sift_needs[k]));
    }
    let at_once = memory::concurrent_tiles(budget, &decode_needs, rayon::current_num_threads())
        .map_err(|k| too_much(k, decode_needs[k]))?;
    info!(
        "{}",
        t!(
            "pipeline.log.tiles_at_once",
            n = at_once,
            budget = budget / (1 << 20)
        )
    );

    let prepared: Vec<Prepared> = {
        let one = |path: &PathBuf| {
            check(obs)?;
            prepare(path, p, None)
        };
        if at_once == 1 {
            paths.iter().map(one).collect::<Result<_>>()?
        } else {
            let pool = rayon::ThreadPoolBuilder::new()
                .num_threads(at_once)
                .build()
                .map_err(|e| StitchError::Io(std::io::Error::other(e)))?;
            // Several tiles at once, each with OpenCV on one thread, so the
            // thread count stays within --jobs.
            let _single = OpenCvThreads::set(1);
            pool.install(|| {
                use rayon::prelude::*;
                paths.par_iter().map(one).collect::<Result<_>>()
            })?
        }
    };
    let mut out: Detected = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (k, t) in prepared.into_iter().enumerate() {
        check(obs)?;
        let f = features_of(&t, p)?;
        obs.progress(Stage::Features, k + 1, paths.len());
        log_feature_count(paths, k, &f);
        out.0.push(f);
        out.1.push(t.info);
        out.2.push(t.thumb);
        out.3.push(t.factor);
    }
    Ok(out)
}

/// Sets OpenCV's thread count and restores the previous one when dropped.
/// The setting is process-wide.
struct OpenCvThreads(Option<i32>);

impl OpenCvThreads {
    /// `n` threads; 0 means OpenCV's default (all cores).
    fn set(n: usize) -> OpenCvThreads {
        let before = opencv::core::get_num_threads().ok();
        let n = if n == 0 {
            -1
        } else {
            i32::try_from(n).unwrap_or(i32::MAX)
        };
        // Failing to set it only costs speed.
        let _ = opencv::core::set_num_threads(n);
        OpenCvThreads(before)
    }
}

impl Drop for OpenCvThreads {
    fn drop(&mut self) {
        if let Some(n) = self.0 {
            let _ = opencv::core::set_num_threads(n);
        }
    }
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
            looks_linked(i, j) || looks_linked(j, i)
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
    let _opencv = OpenCvThreads::set(jobs);
    let dispatch = tracing::dispatcher::get_default(|d| d.clone());
    match builder.build() {
        Ok(pool) => pool.install(|| tracing::dispatcher::with_default(&dispatch, f)),
        Err(_) => f(),
    }
}

/// Stage 1: features of every tile and all-pairs registration.
pub fn register(inputs: &[PathBuf], p: &StitchOptions, obs: &dyn Observer) -> Result<Registration> {
    p.validate()?;
    if inputs.len() < 2 {
        return Err(StitchError::NeedTwoImages);
    }
    let n = inputs.len();
    info!("{}", t!("pipeline.log.loading_features", n = n));
    let (mut feats, tiles, thumbs, mut factors) = detect_all(inputs, p, obs)?;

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
        select_pairs(&pairs, &feats, &thumbs, p)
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
            check(obs)?;
            let factor = finer(factors[k]);
            let t = prepare(&inputs[k], p, factor)?;
            let f = features_of(&t, p)?;
            log_feature_count(inputs, k, &f);
            feats[k] = f;
            factors[k] = t.factor;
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
    Ok(Registration {
        tiles,
        feature_counts,
        edges,
        unreliable,
        checks,
        refined,
        pairs: counts,
    })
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

/// Stage 3: composite one group and write it to `dest`.
pub fn render_group(
    inputs: &[PathBuf],
    reg: &Registration,
    g: &GroupLayout,
    (gi, ng): (usize, usize),
    dest: &Path,
    p: &StitchOptions,
    obs: &dyn Observer,
) -> Result<()> {
    let size = g.layout.size;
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
    // Under transparency uncovered pixels are still white beneath alpha 0,
    // so viewers that ignore alpha show what v1.0 did.
    let fill = if p.background == Background::Black {
        0.0
    } else {
        depth.max_value()
    };

    let mut comp: Option<StreamingCompositor> = None;
    for (k, &idx) in g.members.iter().enumerate() {
        check(obs)?;
        let img = timings::time(Step::Decode, || {
            image::conform(image::load_image(&inputs[idx])?, depth, color)
        })?;
        let c = match comp.as_mut() {
            Some(c) => c,
            None => {
                let ch = img.channels() as usize;
                let est = (size.w as u64 * size.h as u64 * bytes_per_pixel(ch, transparent) as u64)
                    as f64
                    / (1024.0 * 1024.0);
                info!(
                    "{}",
                    t!("pipeline.log.memory_estimate", mb = format!("{est:.0}"))
                );
                comp.insert(StreamingCompositor::new(
                    size,
                    ch,
                    p.sharpen_power as f32,
                    fill,
                    p.interpolation,
                )?)
            }
        };
        timings::time(Step::Composite, || c.add_tile(&img, &g.layout.affine[&idx]))?;
        obs.progress(
            Stage::Compositing {
                group: gi,
                groups: ng,
            },
            k + 1,
            g.members.len(),
        );
    }
    let Some(comp) = comp else { return Ok(()) };
    let (img, gaps) = timings::time(Step::Finalize, || {
        finalize(comp.finish(), depth, transparent)
    })?;
    let total = (img.size.w * img.size.h).max(1);
    let frac = gaps as f64 / total as f64;
    if frac > 0.003 && !transparent {
        warn!(
            "{}",
            t!(
                "pipeline.warning.gap_pixels",
                pixels = gaps,
                percent = format!("{:.1}", 100.0 * frac)
            )
        );
    }

    check(obs)?;
    obs.progress(
        Stage::Saving {
            group: gi,
            groups: ng,
        },
        0,
        1,
    );
    check_destination(dest, inputs, p.overwrite)?;
    if timings::time(Step::Save, || save_tiff(dest, &img, p.compression))? {
        info!("{}", t!("io.log.bigtiff"));
    }
    drop(img);
    info!("{}", t!("pipeline.log.saved", path = dest.display()));
    obs.progress(
        Stage::Saving {
            group: gi,
            groups: ng,
        },
        1,
        1,
    );
    obs.written(dest);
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
    p.validate()?;
    // Refuse a forbidden name before the slow part, and every part file
    // before the first is written.
    check_destination(output, inputs, p.overwrite)?;
    with_jobs(p.jobs, || {
        let reg = register(inputs, p, obs)?;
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
            render_group(inputs, &reg, g, (gi, ng), &dest, p, obs)?;
            written.push(dest);
        }
        Ok(written)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
