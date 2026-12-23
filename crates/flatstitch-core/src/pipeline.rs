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
use opencv::prelude::*;
use tracing::{info, warn};

use crate::bundle::{bundle_adjust, BundleParams};
use crate::canvas::{compute_canvas, Layout, Size};
use crate::compositor::{bytes_per_pixel, finalize, Interpolation, StreamingCompositor};
use crate::error::{Result, StitchError};
use crate::features::{detect, Detector, Features};
use crate::graph::{connected_components, initial_poses, max_spanning_tree, Edge, Poses};
use crate::image::{self, Depth};
use crate::orient::snap_output_orientation;
use crate::register::{register_all_pairs, PairParams};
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

/// Parameters, with the v1.1.0 defaults.
#[derive(Clone, Debug)]
pub struct StitchOptions {
    pub detector: Detector,
    pub match_ratio: f64,
    pub reproj_thresh: f64,
    pub min_inliers: usize,
    pub max_features: usize,
    pub downscale: f64,
    pub bundle_adjustment: bool,
    pub sharpen_power: f64,
    pub compression: Compression,
    /// Accepted for CLI compatibility. As in v1.1.0, each group is laid
    /// out relative to its own first tile.
    pub ref_index: usize,
    pub background: Background,
    pub interpolation: Interpolation,
    pub auto_orient: bool,
    /// Worker threads; 0 means all cores.
    pub jobs: usize,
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
            max_features: 8000,
            downscale: 1.0,
            bundle_adjustment: true,
            sharpen_power: 6.0,
            compression: Compression::Lzw,
            ref_index: 0,
            background: Background::Transparent,
            interpolation: Interpolation::Cubic,
            auto_orient: true,
            jobs: 0,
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
        in_range("downscale", self.downscale, &limits::DOWNSCALE)?;
        in_range("sharpen-power", self.sharpen_power, &limits::SHARPEN_POWER)?;
        in_range("jobs", self.jobs, &limits::JOBS)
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

fn detect_all(
    paths: &[PathBuf],
    p: &StitchOptions,
    obs: &dyn Observer,
) -> Result<(Vec<Features>, Vec<TileInfo>, Vec<Thumb>)> {
    // Sequential on purpose: SIFT's scale pyramid is many times the size
    // of the tile, so detecting tiles concurrently would multiply peak
    // memory (TZ N-2). OpenCV parallelises SIFT internally anyway.
    let done = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<(Features, TileInfo, Thumb)> = paths
        .iter()
        .map(|path| {
            check(obs)?;
            let img = timings::time(Step::Decode, || image::load_image(path))?;
            let info = TileInfo {
                size: image::size_of(&img),
                depth: Depth::of(&img),
                color: image::is_color(&img),
            };
            let (f, thumb) = timings::time(Step::Features, || {
                let gray = image::to_gray_u8(&img)?;
                drop(img);
                // К-1: a 1/8 copy for the pixel check, whatever --downscale.
                let thumb = Thumb::new(&gray)?;
                let gray = image::downscale(&gray, p.downscale)?;
                Ok::<_, StitchError>((detect(&gray, p.detector, p.max_features)?, thumb))
            })?;
            let k = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            obs.progress(Stage::Features, k, paths.len());
            Ok((f, info, thumb))
        })
        .collect::<Result<_>>()?;
    for (i, (f, _, _)) in results.iter().enumerate() {
        let name = paths[i]
            .file_name()
            .map(|s| s.to_string_lossy())
            .unwrap_or_default();
        info!(
            "{}",
            t!(
                "pipeline.log.feature_count",
                i = i,
                name = name,
                n = f.points.len()
            )
        );
    }
    let mut out = (Vec::new(), Vec::new(), Vec::new());
    for (f, info, thumb) in results {
        out.0.push(f);
        out.1.push(info);
        out.2.push(thumb);
    }
    Ok(out)
}

/// Run `f` on a thread pool sized by `jobs` (0 = all cores). The
/// caller's `tracing` subscriber (possibly thread-local, as in the GUI
/// job) stays in effect inside the pool - but only on the thread running
/// `f`: events logged inside parallel iterators would not reach it.
pub fn with_jobs<R: Send>(jobs: usize, f: impl FnOnce() -> R + Send) -> R {
    let mut builder = rayon::ThreadPoolBuilder::new();
    if jobs > 0 {
        builder = builder.num_threads(jobs);
    }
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
    let (feats, tiles, thumbs) = detect_all(inputs, p, obs)?;
    let feature_counts = feats.iter().map(|f| f.points.len()).collect();

    info!(
        "{}",
        t!("pipeline.log.comparing_pairs", n = n * (n - 1) / 2)
    );
    let pp = PairParams {
        detector: p.detector,
        ratio: p.match_ratio,
        reproj_thresh: p.reproj_thresh,
        min_inliers: p.min_inliers,
        coord_scale: p.downscale,
    };
    let edges = timings::time(Step::Matching, || {
        register_all_pairs(&feats, &pp, &|done, total, _| {
            obs.progress(Stage::Matching, done, total);
            !obs.is_cancelled()
        })
    })?;
    // Logged after sorting, so the output does not depend on scheduling.
    for e in &edges {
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
    let checked = timings::time(Step::Verify, || verify::check_edges(&thumbs, edges));
    drop(thumbs);
    let name = |k: usize| {
        inputs[k]
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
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
                downscale: f64::NAN,
                ..Default::default()
            },
            StitchOptions {
                downscale: 0.0,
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
