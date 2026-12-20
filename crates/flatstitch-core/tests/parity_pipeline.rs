//! End-to-end parity with the Python reference (TZ T-1 ... T-5) on the
//! synthetic fixtures: same edges and groups, final poses within
//! tolerance, canvas within 1 px, output image PSNR and coverage, TIFF
//! layout. Fixtures come from tests/tools/gen_fixtures.py, references
//! from tests/tools/make_golden.py; the test is skipped without them.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use flatstitch_core::pipeline::{layout_groups, part_path, register, render_group, with_jobs};
use flatstitch_core::{NoObserver, StitchOptions};
use serde::Deserialize;
use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::Tag;

#[derive(Deserialize)]
struct Golden {
    inputs: Vec<String>,
    features: Vec<usize>,
    edges: Vec<GoldenEdge>,
    groups: Vec<GoldenGroup>,
    outputs: Vec<GoldenOutput>,
}

#[derive(Deserialize)]
struct GoldenEdge {
    i: usize,
    j: usize,
    inliers: usize,
    theta_deg: f64,
    tx: f64,
    ty: f64,
}

#[derive(Deserialize)]
struct GoldenGroup {
    members: Vec<usize>,
    auto_orient_deg: u32,
    final_poses: BTreeMap<String, GoldenPose>,
    canvas: [usize; 2],
}

#[derive(Deserialize)]
struct GoldenPose {
    theta_deg: f64,
    tx: f64,
    ty: f64,
}

#[derive(Deserialize)]
struct GoldenOutput {
    file: String,
    shape: Vec<usize>,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Tiff {
    w: usize,
    h: usize,
    channels: usize,
    extra: Vec<u16>,
    photometric: u16,
    compression: u16,
    data: Vec<f64>,
    max: f64,
}

fn read_tiff(p: &Path) -> Tiff {
    let mut d = Decoder::new(File::open(p).unwrap()).unwrap();
    let (w, h) = d.dimensions().unwrap();
    let spp = d.get_tag_u32(Tag::SamplesPerPixel).unwrap_or(1) as usize;
    let extra = d.get_tag_u16_vec(Tag::ExtraSamples).unwrap_or_default();
    let photometric = d.get_tag_u32(Tag::PhotometricInterpretation).unwrap() as u16;
    let compression = d.get_tag_u32(Tag::Compression).unwrap() as u16;
    let (data, max) = match d.read_image().unwrap() {
        DecodingResult::U8(v) => (v.into_iter().map(f64::from).collect(), 255.0),
        DecodingResult::U16(v) => (v.into_iter().map(f64::from).collect(), 65535.0),
        _ => panic!("unexpected sample type in {}", p.display()),
    };
    Tiff {
        w: w as usize,
        h: h as usize,
        channels: spp,
        extra,
        photometric,
        compression,
        data,
        max,
    }
}

/// PSNR over pixels covered in both images (colour channels only), and
/// the share of pixels whose coverage agrees. Compared on the common
/// top-left region, since sizes may differ by 1 px.
fn compare(a: &Tiff, b: &Tiff) -> (f64, f64) {
    let (w, h) = (a.w.min(b.w), a.h.min(b.h));
    let c = a.channels;
    let alpha = !a.extra.is_empty();
    let colour = if alpha { c - 1 } else { c };
    let (mut se, mut n, mut agree) = (0.0, 0usize, 0usize);
    for y in 0..h {
        for x in 0..w {
            let ia = (y * a.w + x) * c;
            let ib = (y * b.w + x) * c;
            let (ca, cb) = if alpha {
                (a.data[ia + c - 1] > 0.0, b.data[ib + c - 1] > 0.0)
            } else {
                (true, true)
            };
            if ca == cb {
                agree += 1;
            }
            if ca && cb {
                for ch in 0..colour {
                    let d = a.data[ia + ch] - b.data[ib + ch];
                    se += d * d;
                    n += 1;
                }
            }
        }
    }
    let mse = se / n.max(1) as f64;
    let psnr = if mse == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (a.max * a.max / mse).log10()
    };
    (psnr, agree as f64 / (w * h) as f64)
}

fn angle_diff(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

fn check_set(name: &str, out_dir: &Path) -> Vec<String> {
    let g: Golden = serde_json::from_str(
        &std::fs::read_to_string(root().join("tests/golden").join(name).join("golden.json"))
            .unwrap(),
    )
    .unwrap();
    let fixtures = root().join("tests/fixtures").join(name);
    let inputs: Vec<PathBuf> = g.inputs.iter().map(|f| fixtures.join(f)).collect();
    let p = StitchOptions::default();
    let mut report = Vec::new();

    let (reg, groups) = with_jobs(0, || {
        let reg = register(&inputs, &p, &NoObserver).unwrap();
        let groups = layout_groups(&reg, &p);
        (reg, groups)
    });

    // Feature counts: informative only (OpenCV versions may differ).
    let feat_dev = reg
        .feature_counts
        .iter()
        .zip(&g.features)
        .map(|(&a, &b)| (a as f64 - b as f64).abs() / b.max(1) as f64)
        .fold(0.0, f64::max);
    report.push(format!(
        "{name}: features max rel. dev {:.2}%",
        100.0 * feat_dev
    ));

    // T-1: same edges and groups.
    let ours: Vec<(usize, usize)> = reg.edges.iter().map(|e| (e.i, e.j)).collect();
    let theirs: Vec<(usize, usize)> = g.edges.iter().map(|e| (e.i, e.j)).collect();
    assert_eq!(ours, theirs, "{name}: edge set differs (T-1)");
    let (mut d_th, mut d_t, mut d_in) = (0.0f64, 0.0f64, 0.0f64);
    for (e, ge) in reg.edges.iter().zip(&g.edges) {
        d_th = d_th.max(angle_diff(e.model.theta().to_degrees(), ge.theta_deg));
        d_t = d_t.max((e.model.t.x - ge.tx).abs().max((e.model.t.y - ge.ty).abs()));
        d_in = d_in.max((e.num_inliers as f64 - ge.inliers as f64).abs() / ge.inliers as f64);
    }
    report.push(format!(
        "{name}: pairwise edges dθ {d_th:.4}°, dt {d_t:.4} px, inliers rel. dev {:.1}%",
        100.0 * d_in
    ));
    let members: Vec<Vec<usize>> = groups.iter().map(|x| x.members.clone()).collect();
    let gmembers: Vec<Vec<usize>> = g.groups.iter().map(|x| x.members.clone()).collect();
    assert_eq!(members, gmembers, "{name}: groups differ (T-1)");

    // T-2 / T-5: final poses, canvas, auto-orient.
    let ng = groups.len();
    for (gi, (ours, gg)) in groups.iter().zip(&g.groups).enumerate() {
        assert_eq!(
            ours.auto_orient_deg, gg.auto_orient_deg,
            "{name}: auto-orient (T-5)"
        );
        let (mut dth, mut dt) = (0.0f64, 0.0f64);
        for (k, gp) in &gg.final_poses {
            let pose = ours.poses[&k.parse::<usize>().unwrap()];
            dth = dth.max(angle_diff(pose.theta().to_degrees(), gp.theta_deg));
            dt = dt.max((pose.t.x - gp.tx).abs().max((pose.t.y - gp.ty).abs()));
        }
        report.push(format!(
            "{name}[{gi}]: final poses dθ {dth:.4}°, dt {dt:.4} px"
        ));
        assert!(dth <= 0.01, "{name}: final pose angle off by {dth}° (T-2)");
        assert!(dt <= 0.1, "{name}: final pose shift off by {dt} px (T-2)");
        let [cw, ch] = gg.canvas;
        let s = ours.layout.size;
        assert!(
            s.w.abs_diff(cw) <= 1 && s.h.abs_diff(ch) <= 1,
            "{name}: canvas {}x{} vs {cw}x{ch} (T-2)",
            s.w,
            s.h
        );

        // T-3 / T-4: render and compare with the reference TIFF.
        let out = out_dir.join(name).join("stitched.tiff");
        let dest = if ng == 1 {
            out.clone()
        } else {
            part_path(&out, gi + 1)
        };
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        with_jobs(0, || {
            render_group(&inputs, &reg, ours, (gi, ng), &dest, &p, &NoObserver)
        })
        .unwrap();
        let gout = &g.outputs[gi];
        assert_eq!(
            dest.file_name().unwrap().to_string_lossy(),
            gout.file,
            "{name}: part name (T-5)"
        );
        let a = read_tiff(&dest);
        let b = read_tiff(&root().join("tests/golden").join(name).join(&gout.file));
        let gch = gout.shape.get(2).copied().unwrap_or(1);
        assert_eq!(a.channels, gch, "{name}: channels (T-4)");
        assert_eq!(a.channels, b.channels, "{name}: channels (T-4)");
        assert_eq!(a.max, b.max, "{name}: sample depth (T-4)");
        assert_eq!(a.extra, b.extra, "{name}: ExtraSamples (T-4)");
        assert_eq!(a.photometric, b.photometric, "{name}: Photometric (T-4)");
        assert_eq!(a.compression, b.compression, "{name}: Compression (T-4)");
        assert!(
            a.w.abs_diff(b.w) <= 1 && a.h.abs_diff(b.h) <= 1,
            "{name}: output size"
        );
        let (psnr, agree) = compare(&a, &b);
        report.push(format!(
            "{name}[{gi}]: {}x{} vs {}x{}, PSNR {psnr:.1} dB, coverage agreement {:.3}%",
            a.w,
            a.h,
            b.w,
            b.h,
            100.0 * agree
        ));
        assert!(psnr >= 45.0, "{name}: PSNR {psnr:.2} dB < 45 (T-3)");
        assert!(
            agree >= 0.999,
            "{name}: coverage agreement {agree} < 99.9% (T-3)"
        );
    }
    report
}

#[test]
fn pipeline_matches_python_reference() {
    let golden = root().join("tests/golden");
    let fixtures = root().join("tests/fixtures");
    if !golden.is_dir() || !fixtures.is_dir() {
        eprintln!("skipped: run tests/tools/gen_fixtures.py and make_golden.py first");
        return;
    }
    let mut sets: Vec<String> = std::fs::read_dir(&golden)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("golden.json").is_file() && fixtures.join(e.file_name()).is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    sets.sort();
    assert!(!sets.is_empty());
    let out_dir = std::env::temp_dir().join(format!("flatstitch-parity-{}", std::process::id()));
    for name in &sets {
        for line in check_set(name, &out_dir) {
            eprintln!("{line}");
        }
    }
    std::fs::remove_dir_all(&out_dir).ok();
}
