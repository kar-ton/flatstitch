//! Checks against the known truth (TZ 2.1, §7): tile poses from
//! `truth.json` written by tests/tools/gen_fixtures.py (П-1), and the
//! defects К-1 ... К-3 on the same small fixtures.
//!
//! Tests that fail on the current code are marked `#[ignore = "К-N"]`;
//! the stage that fixes defect К-N removes the mark. Run them with
//! `cargo test --release -p flatstitch-core --test truth -- --include-ignored`.
//! Without tests/fixtures every test here is skipped.

use std::fs::File;
use std::path::{Path, PathBuf};

use flatstitch_core::geometry::Point;
use flatstitch_core::pipeline::{layout_groups, register, Registration};
use flatstitch_core::{stitch, Downscale, NoObserver, Rigid, StitchOptions};
use opencv::core::{Mat, Rect, Scalar, Vector, CV_16U};
use opencv::prelude::*;
use opencv::{core, imgcodecs, imgproc};
use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::Tag;

/// П-1: largest deviation of a tile corner from the truth, in pixels.
const MAX_ERROR_PX: f64 = 0.15;
/// A link is false when it puts a tile corner further off than this.
const FALSE_LINK_PX: f64 = 10.0;

fn fixtures() -> Option<PathBuf> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures");
    if d.join("grid4_rgb8/truth.json").is_file() {
        Some(d)
    } else {
        eprintln!("skipped: run tests/tools/gen_fixtures.py first");
        None
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("flatstitch-truth-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn sorted_files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .collect();
    v.sort();
    v
}

/// Poses of a truth.json, in file order: tile pixel -> base drawing.
fn truth_poses(path: &Path) -> Vec<Rigid> {
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["tiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            assert_eq!(
                t["rot90_ccw"].as_u64(),
                Some(0),
                "rot90 sets are not covered"
            );
            let p = &t["pose_in_base"];
            let f = |k: &str| p[k].as_f64().unwrap();
            Rigid::from_angle(f("theta_deg").to_radians(), f("tx"), f("ty"))
        })
        .collect()
}

fn corners(reg: &Registration, k: usize) -> [Point; 4] {
    let s = reg.tiles[k].size;
    let (w, h) = (s.w as f64, s.h as f64);
    [
        Point::new(0.0, 0.0),
        Point::new(w, 0.0),
        Point::new(w, h),
        Point::new(0.0, h),
    ]
}

/// Largest corner distance after the best rigid alignment of the two
/// point sets (as tests/bench/check_accuracy.py does).
fn aligned_error(a: &[Point], b: &[Point]) -> f64 {
    let n = a.len() as f64;
    let ca = a.iter().sum::<Point>() / n;
    let cb = b.iter().sum::<Point>() / n;
    let (mut cross, mut dot) = (0.0, 0.0);
    for (p, q) in a.iter().zip(b) {
        let (p, q) = (p - ca, q - cb);
        cross += p.x * q.y - p.y * q.x;
        dot += p.dot(&q);
    }
    let r = Rigid::from_angle(cross.atan2(dot), 0.0, 0.0);
    a.iter()
        .zip(b)
        .map(|(p, q)| (r.apply(&(p - ca)) - (q - cb)).norm())
        .fold(0.0, f64::max)
}

/// Registers and lays out `inputs`, `truth[k]` being the true pose of
/// input k (None: unknown, e.g. another drawing). Returns
/// (worst corner error, false links, links, group members).
fn accuracy(inputs: &[PathBuf], truth: &[Rigid]) -> (f64, usize, usize, Vec<Vec<usize>>) {
    let (a, _) = accuracy_with(inputs, truth, &StitchOptions::default());
    a
}

/// [`accuracy`] with options `p`; also the registration.
#[allow(clippy::type_complexity)]
fn accuracy_with(
    inputs: &[PathBuf],
    truth: &[Rigid],
    p: &StitchOptions,
) -> ((f64, usize, usize, Vec<Vec<usize>>), Registration) {
    let reg = register(inputs, p, &NoObserver).unwrap();
    let groups = layout_groups(&reg, p);
    let mut worst = 0.0f64;
    for g in &groups {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for &k in &g.members {
            for c in corners(&reg, k) {
                a.push(g.poses[&k].apply(&c));
                b.push(truth[k].apply(&c));
            }
        }
        worst = worst.max(aligned_error(&a, &b));
    }
    let false_links = reg
        .edges
        .iter()
        .filter(|e| {
            // The edge maps i's pixels to j's.
            let want = truth[e.i].then(&truth[e.j].inverse());
            corners(&reg, e.i).iter().any(|c| {
                let d = e.model.apply(c) - want.apply(c);
                d.x.abs().max(d.y.abs()) > FALSE_LINK_PX
            })
        })
        .count();
    let members = groups.iter().map(|g| g.members.clone()).collect();
    let links = reg.edges.len();
    ((worst, false_links, links, members), reg)
}

fn check_set(name: &str, ext: &str) {
    let Some(fx) = fixtures() else { return };
    let dir = fx.join(name);
    let inputs = sorted_files(&dir, ext);
    let truth = truth_poses(&dir.join("truth.json"));
    let (worst, bad, links, groups) = accuracy(&inputs, &truth);
    eprintln!("{name}: error {worst:.3} px, false links {bad} of {links}, groups {groups:?}");
    assert_eq!(groups.len(), 1, "{name}: groups {groups:?}");
    assert_eq!(bad, 0, "{name}: {bad} false links of {links}");
    assert!(
        worst <= MAX_ERROR_PX,
        "{name}: error {worst:.3} px > {MAX_ERROR_PX}"
    );
}

#[test]
fn accuracy_grid4_rgb8() {
    check_set("grid4_rgb8", "png");
}

/// Fails through К-1: false links pull the layout off by 0.6 px.
#[test]
fn accuracy_grid9_gray16() {
    check_set("grid9_gray16", "tif");
}

/// Ш-1: at 1/8 the weakest overlaps of grid9_gray16 give no link and the
/// group splits. Searching the tiles left out again at 1/4 must join it.
#[test]
fn weak_overlap_searched_again_at_twice_the_resolution() {
    let Some(fx) = fixtures() else { return };
    let dir = fx.join("grid9_gray16");
    let inputs = sorted_files(&dir, "tif");
    let truth = truth_poses(&dir.join("truth.json"));
    let p = StitchOptions {
        downscale: Downscale::Factor(8.0),
        ..Default::default()
    };
    let ((worst, bad, links, groups), reg) = accuracy_with(&inputs, &truth, &p);
    let refined = &reg.refined;
    eprintln!("1/8: error {worst:.3} px, links {links}, groups {groups:?}, refined {refined:?}");
    assert!(!refined.is_empty());
    assert_eq!(groups.len(), 1, "groups {groups:?}");
    assert_eq!(bad, 0);
    // At 1/8 a tile is 95 × 77 px: links found there are good to a few
    // pixels only (3.5 px before the half-pixel fix Я-2, 2.7 px after).
    assert!(worst <= 5.0, "error {worst:.3} px");
}

/// Ш-3: with only 15 strongest features the pair selection misses weak
/// overlaps of grid9_gray16 and the selected pairs leave several groups.
/// Matching every pair between groups in full must join them again.
#[test]
fn pair_selection_does_not_split_a_group() {
    let Some(fx) = fixtures() else { return };
    let dir = fx.join("grid9_gray16");
    let inputs = sorted_files(&dir, "tif");
    let truth = truth_poses(&dir.join("truth.json"));
    let p = StitchOptions {
        pair_selection: 15,
        ..Default::default()
    };
    let ((worst, bad, links, groups), reg) = accuracy_with(&inputs, &truth, &p);
    eprintln!(
        "15 features: pairs {:?}, links {links}, groups {groups:?}, error {worst:.3} px",
        reg.pairs
    );
    assert!(reg.pairs.selected < reg.pairs.all);
    assert!(reg.pairs.between_groups > 0, "{:?}", reg.pairs);
    assert_eq!(groups.len(), 1, "groups {groups:?}");
    assert_eq!(bad, 0);
    assert!(
        worst <= MAX_ERROR_PX,
        "error {worst:.3} px > {MAX_ERROR_PX}"
    );
}

/// Я-2: grid4_rgb8 with tile_01 turned by 180° (an exact pixel flip, so
/// its true pose is known), against the same set unturned. Features found
/// on a reduced copy must map back to the pixel centres of the full scan;
/// otherwise the turned tile is shifted (before the fix: 0.55 px at full
/// size, 1.06 px at 1/4). At 1/4 the 155 × 205 px copy itself limits the
/// accuracy, so there the turned set is compared with the unturned one.
#[test]
fn turned_tile_on_reduced_copies() {
    let Some(fx) = fixtures() else { return };
    let src = fx.join("grid4_rgb8");
    let truth = truth_poses(&src.join("truth.json"));
    let mut turned_truth = truth.clone();
    let d = temp_dir("q2");
    for (k, f) in sorted_files(&src, "png").iter().enumerate() {
        let img = read(f);
        let out = d.join(f.file_name().unwrap());
        if k == 1 {
            let mut turned = Mat::default();
            core::rotate(&img, &mut turned, core::ROTATE_180).unwrap();
            write(&out, &turned);
            let (w, h) = (img.cols() as f64, img.rows() as f64);
            let flip = Rigid::from_angle(std::f64::consts::PI, w - 1.0, h - 1.0);
            turned_truth[k] = flip.then(&truth[k]);
        } else {
            write(&out, &img);
        }
    }
    let turned = sorted_files(&d, "png");
    let plain = sorted_files(&src, "png");
    let error = |inputs: &[PathBuf], truth: &[Rigid], factor: f64| {
        let p = StitchOptions {
            downscale: Downscale::Factor(factor),
            ..Default::default()
        };
        let ((worst, bad, _, groups), _) = accuracy_with(inputs, truth, &p);
        assert_eq!((bad, groups.len()), (0, 1), "factor {factor}");
        worst
    };
    let mut report = Vec::new();
    for factor in [1.0, 2.0, 4.0] {
        report.push((
            factor,
            error(&turned, &turned_truth, factor),
            error(&plain, &truth, factor),
        ));
    }
    std::fs::remove_dir_all(&d).ok();
    eprintln!("factor, error turned, error unturned (px): {report:?}");
    for &(factor, turned, plain) in &report {
        if factor <= 2.0 {
            assert!(turned <= MAX_ERROR_PX, "factor {factor}: {report:?}");
        }
        assert!(turned <= plain + 0.05, "factor {factor}: {report:?}");
    }
}

#[test]
fn accuracy_pair_rgba() {
    check_set("pair_rgba", "png");
}

/// Two unrelated drawings (one without lettering): two groups, each
/// placed exactly.
#[test]
fn accuracy_disconnected() {
    let Some(fx) = fixtures() else { return };
    let dir = fx.join("disconnected");
    let inputs = sorted_files(&dir, "png");
    let mut truth = truth_poses(&dir.join("truth_g0.json"));
    truth.extend(truth_poses(&dir.join("truth_g1.json")));
    let (worst, _, links, groups) = accuracy(&inputs, &truth);
    eprintln!("disconnected: error {worst:.3} px, links {links}, groups {groups:?}");
    assert_eq!(groups, vec![vec![0, 1], vec![2, 3]]);
    assert!(
        worst <= MAX_ERROR_PX,
        "error {worst:.3} px > {MAX_ERROR_PX}"
    );
}

/// К-1: three unrelated drawings, all with the same lettering, two scans
/// each, must give three groups and no link between them.
#[test]
fn k1_unrelated_drawings_stay_apart() {
    let Some(fx) = fixtures() else { return };
    let inputs = vec![
        fx.join("grid4_rgb8/tile_00.png"),
        fx.join("grid4_rgb8/tile_01.png"),
        fx.join("pair_rgba/tile_00.png"),
        fx.join("pair_rgba/tile_01.png"),
        fx.join("disconnected/g0_tile_00.png"),
        fx.join("disconnected/g0_tile_01.png"),
    ];
    let p = StitchOptions::default();
    let reg = register(&inputs, &p, &NoObserver).unwrap();
    let groups: Vec<Vec<usize>> = layout_groups(&reg, &p)
        .into_iter()
        .map(|g| g.members)
        .collect();
    let cross: Vec<(usize, usize, usize)> = reg
        .edges
        .iter()
        .filter(|e| e.i / 2 != e.j / 2)
        .map(|e| (e.i, e.j, e.num_inliers))
        .collect();
    assert_eq!(
        groups,
        vec![vec![0, 1], vec![2, 3], vec![4, 5]],
        "links between drawings (i, j, inliers): {cross:?}"
    );
}

struct Image {
    w: usize,
    h: usize,
    channels: usize,
    data: Vec<f64>,
    max: f64,
}

fn read_tiff(p: &Path) -> Image {
    let mut d = Decoder::new(File::open(p).unwrap()).unwrap();
    let (w, h) = d.dimensions().unwrap();
    let channels = d.get_tag_u32(Tag::SamplesPerPixel).unwrap_or(1) as usize;
    let (data, max) = match d.read_image().unwrap() {
        DecodingResult::U8(v) => (v.into_iter().map(f64::from).collect(), 255.0),
        DecodingResult::U16(v) => (v.into_iter().map(f64::from).collect(), 65535.0),
        _ => panic!("unexpected sample type in {}", p.display()),
    };
    Image {
        w: w as usize,
        h: h as usize,
        channels,
        data,
        max,
    }
}

impl Image {
    /// Brightness 0...255 of pixel (x, y): luminance of RGB (as
    /// OpenCV's RGB2GRAY in check_defects.py), or the grey value.
    fn luma(&self, x: usize, y: usize) -> f64 {
        let i = (y * self.w + x) * self.channels;
        let d = &self.data[i..];
        let v = if self.channels >= 3 {
            0.299 * d[0] + 0.587 * d[1] + 0.114 * d[2]
        } else {
            d[0]
        };
        v * 255.0 / self.max
    }

    /// Brightness 0...255 of pixel (x, y): mean of the colour channels
    /// (as check_defects.py measures the seam).
    fn gray(&self, x: usize, y: usize) -> f64 {
        let i = (y * self.w + x) * self.channels;
        let colour = if self.channels >= 3 { 3 } else { 1 };
        let s: f64 = self.data[i..i + colour].iter().sum();
        s / colour as f64 * 255.0 / self.max
    }
}

fn write(path: &Path, m: &Mat) {
    assert!(imgcodecs::imwrite(path, m, &Vector::new()).unwrap());
}

fn read(path: &Path) -> Mat {
    imgcodecs::imread(path, imgcodecs::IMREAD_UNCHANGED).unwrap()
}

fn convert(m: &Mat, code: i32) -> Mat {
    let mut out = Mat::default();
    imgproc::cvt_color(m, &mut out, code, 0, core::AlgorithmHint::ALGO_HINT_DEFAULT).unwrap();
    out
}

fn to_16bit(m: &Mat) -> Mat {
    let mut out = Mat::default();
    m.convert_to(&mut out, CV_16U, 257.0, 0.0).unwrap();
    out
}

fn stitch_dir(dir: &Path, out: &Path) {
    let inputs = sorted_files(dir, "png");
    stitch(&inputs, out, &StitchOptions::default(), &NoObserver).unwrap();
}

/// К-2 (П-4): a grey, 16-bit or RGBA tile among 8-bit RGB ones, first
/// or second, gives the same picture as all-RGB input.
#[test]
fn k2_mixed_formats() {
    let Some(fx) = fixtures() else { return };
    let src: Vec<Mat> = sorted_files(&fx.join("grid4_rgb8"), "png")
        .iter()
        .map(|p| read(p))
        .collect();
    let root = temp_dir("k2");
    let write_set = |name: &str, tiles: &[Mat]| {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        for (k, t) in tiles.iter().enumerate() {
            write(&d.join(format!("tile_{k:02}.png")), t);
        }
        d
    };
    let ref_out = root.join("ref.tiff");
    stitch_dir(&write_set("ref", &src), &ref_out);
    let reference = read_tiff(&ref_out);

    type Conv = fn(&Mat) -> Mat;
    let kinds: [(&str, Conv); 4] = [
        ("gray", |m| convert(m, imgproc::COLOR_BGR2GRAY)),
        ("16-bit", to_16bit),
        ("RGBA", |m| convert(m, imgproc::COLOR_BGR2BGRA)),
        ("gray 16-bit", |m| {
            to_16bit(&convert(m, imgproc::COLOR_BGR2GRAY))
        }),
    ];
    let mut bad = Vec::new();
    for (label, f) in kinds {
        for pos in 0..2 {
            let name = format!("{}_{pos}", label.replace(' ', "_"));
            let tiles: Vec<Mat> = src
                .iter()
                .enumerate()
                .map(|(k, m)| if k == pos { f(m) } else { m.clone() })
                .collect();
            let dir = write_set(&name, &tiles);
            let out = root.join(format!("{name}.tiff"));
            let what = format!("{label} at {}", pos + 1);
            let run = std::panic::catch_unwind(|| stitch_dir(&dir, &out));
            if run.is_err() || !out.is_file() {
                bad.push(format!("{what}: failed"));
                continue;
            }
            let got = read_tiff(&out);
            let (w, h) = (got.w.min(reference.w), got.h.min(reference.h));
            let mut sum = 0.0;
            for y in 0..h {
                for x in 0..w {
                    sum += (got.luma(x, y) - reference.luma(x, y)).abs();
                }
            }
            let diff = sum / (w * h) as f64;
            if diff > 2.0 {
                bad.push(format!("{what}: mean difference {diff:.0} levels"));
            }
        }
    }
    std::fs::remove_dir_all(&root).ok();
    assert!(bad.is_empty(), "{}", bad.join("; "));
}

/// К-3 (П-3): two untilted tiles, the second 20 levels darker. Across
/// the seam the brightness must change smoothly: at most 3 levels
/// between neighbouring columns, 50 px away from the overlap corners.
#[test]
#[ignore = "К-3"]
fn k3_seam_without_tilt_is_smooth() {
    let Some(fx) = fixtures() else { return };
    let base = read(&fx.join("grid4_rgb8/tile_00.png"));
    let (bw, bh) = (base.cols(), base.rows());
    // Overlap x = 300...500.
    let a = Mat::roi(&base, Rect::new(0, 0, 500, bh))
        .unwrap()
        .try_clone()
        .unwrap();
    let right = Mat::roi(&base, Rect::new(300, 0, bw - 300, bh))
        .unwrap()
        .try_clone()
        .unwrap();
    let mut b = Mat::default();
    core::subtract(&right, &Scalar::all(20.0), &mut b, &core::no_array(), -1).unwrap();
    let dir = temp_dir("k3");
    write(&dir.join("a.png"), &a);
    write(&dir.join("b.png"), &b);
    let out = dir.join("out.tiff");
    stitch(
        &[dir.join("a.png"), dir.join("b.png")],
        &out,
        &StitchOptions::default(),
        &NoObserver,
    )
    .unwrap();
    let got = read_tiff(&out);
    let base = {
        let m = convert(&base, imgproc::COLOR_BGR2RGB);
        let data: Vec<f64> = m
            .data_bytes()
            .unwrap()
            .iter()
            .map(|&v| f64::from(v))
            .collect();
        Image {
            w: bw as usize,
            h: bh as usize,
            channels: 3,
            data,
            max: 255.0,
        }
    };
    std::fs::remove_dir_all(&dir).ok();
    assert!(
        got.w.abs_diff(base.w) <= 1 && got.h.abs_diff(base.h) <= 1,
        "canvas {}x{} vs drawing {}x{}",
        got.w,
        got.h,
        base.w,
        base.h
    );

    let (x0, x1) = (250, 550);
    let (mut worst, mut at) = (0.0f64, (0, 0));
    let mut y = 50;
    while y + 30 <= base.h.min(got.h) - 50 {
        // Median darkening per column, paper only: on dark lines a
        // 20-level darkening is clipped at 0.
        let mut col = Vec::new();
        for x in x0..x1 {
            let mut d: Vec<f64> = (y..y + 30)
                .filter(|&yy| base.gray(x, yy) > 100.0)
                .map(|yy| base.gray(x, yy) - got.gray(x, yy))
                .collect();
            col.push(if d.len() < 10 {
                None
            } else {
                d.sort_by(f64::total_cmp);
                let m = d.len() / 2;
                Some(if d.len() % 2 == 1 {
                    d[m]
                } else {
                    0.5 * (d[m - 1] + d[m])
                })
            });
        }
        for (k, w) in col.windows(2).enumerate() {
            if let [Some(p), Some(q)] = w {
                let step = (q - p).abs();
                if step > worst {
                    worst = step;
                    at = (x0 + k + 1, y);
                }
            }
        }
        y += 30;
    }
    eprintln!("К-3: largest step {worst:.1} levels at x, y = {at:?}");
    assert!(
        worst <= 3.0,
        "step of {worst:.1} levels (max 3) at x, y = {at:?}"
    );
}
