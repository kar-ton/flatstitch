//! Parity of the layout stages with the Python reference (TZ §8.2, T-1,
//! T-2, T-5): given exactly the edges and inlier correspondences Python
//! found (tests/golden/<set>/edges.json), the Rust pose graph, bundle
//! adjustment, auto-orient and canvas must reproduce Python's results
//! (tests/golden/<set>/golden.json).
//!
//! Golden data is produced by tests/tools/make_golden.py; when it is
//! missing the test is skipped with a note rather than failing.

use std::path::{Path, PathBuf};

use flatstitch_core::bundle::{bundle_adjust, BundleParams};
use flatstitch_core::canvas::{compute_canvas, Size};
use flatstitch_core::graph::{connected_components, initial_poses, max_spanning_tree, Edge, Poses};
use flatstitch_core::orient::snap_output_orientation;
use flatstitch_core::{Point, Rigid};
use nalgebra::{Matrix2, Vector2};
use serde::Deserialize;

#[derive(Deserialize)]
struct EdgesFile {
    shapes: Vec<[usize; 2]>,
    edges: Vec<RawEdge>,
}

#[derive(Deserialize)]
struct RawEdge {
    i: usize,
    j: usize,
    inliers: usize,
    r: [[f64; 2]; 2],
    t: [f64; 2],
    src: Vec<[f64; 2]>,
    dst: Vec<[f64; 2]>,
}

#[derive(Deserialize)]
struct Golden {
    groups: Vec<GoldenGroup>,
}

#[derive(Deserialize)]
struct GoldenGroup {
    members: Vec<usize>,
    tree: Vec<[usize; 2]>,
    initial_poses: std::collections::BTreeMap<String, GoldenPose>,
    ba_poses: std::collections::BTreeMap<String, GoldenPose>,
    auto_orient_deg: u32,
    final_poses: std::collections::BTreeMap<String, GoldenPose>,
    canvas: [usize; 2],
}

#[derive(Deserialize)]
struct GoldenPose {
    theta_deg: f64,
    tx: f64,
    ty: f64,
}

fn golden_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/golden")
}

fn load_edges(f: &EdgesFile) -> Vec<Edge> {
    let pts = |v: &[[f64; 2]]| v.iter().map(|p| Point::new(p[0], p[1])).collect::<Vec<_>>();
    f.edges
        .iter()
        .map(|e| Edge {
            i: e.i,
            j: e.j,
            model: Rigid {
                r: Matrix2::new(e.r[0][0], e.r[0][1], e.r[1][0], e.r[1][1]),
                t: Vector2::new(e.t[0], e.t[1]),
            },
            num_inliers: e.inliers,
            src_pts: pts(&e.src),
            dst_pts: pts(&e.dst),
        })
        .collect()
}

/// Largest (angle in degrees, translation in px) deviation between poses.
fn max_dev(rust: &Poses, py: &std::collections::BTreeMap<String, GoldenPose>) -> (f64, f64) {
    assert_eq!(rust.len(), py.len(), "different set of posed tiles");
    let mut worst = (0.0f64, 0.0f64);
    for (k, gp) in py {
        let rp = rust[&k.parse::<usize>().unwrap()];
        let mut dth = (rp.theta().to_degrees() - gp.theta_deg).rem_euclid(360.0);
        if dth > 180.0 {
            dth = 360.0 - dth;
        }
        let dt = (rp.t - Vector2::new(gp.tx, gp.ty)).norm();
        worst = (worst.0.max(dth), worst.1.max(dt));
    }
    worst
}

#[test]
fn layout_matches_python_reference() {
    let dir = golden_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        eprintln!(
            "SKIP: no golden data in {} (run tests/tools/make_golden.py)",
            dir.display()
        );
        return;
    };
    let mut sets: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("edges.json").is_file())
        .collect();
    sets.sort();
    assert!(
        !sets.is_empty(),
        "golden dir exists but holds no edges.json"
    );

    for set in sets {
        let name = set.file_name().unwrap().to_string_lossy().into_owned();
        let ef: EdgesFile =
            serde_json::from_str(&std::fs::read_to_string(set.join("edges.json")).unwrap())
                .unwrap();
        let golden: Golden =
            serde_json::from_str(&std::fs::read_to_string(set.join("golden.json")).unwrap())
                .unwrap();
        let n = ef.shapes.len();
        let shapes: Vec<Size> = ef
            .shapes
            .iter()
            .map(|s| Size { w: s[0], h: s[1] })
            .collect();
        let edges = load_edges(&ef);

        let groups = connected_components(n, &edges);
        let golden_members: Vec<&Vec<usize>> = golden.groups.iter().map(|g| &g.members).collect();
        assert_eq!(
            groups.iter().collect::<Vec<_>>(),
            golden_members,
            "{name}: groups (T-1)"
        );

        for (group, g) in groups.iter().zip(&golden.groups) {
            let set_: std::collections::HashSet<usize> = group.iter().copied().collect();
            let gedges: Vec<Edge> = edges
                .iter()
                .filter(|e| set_.contains(&e.i) && set_.contains(&e.j))
                .cloned()
                .collect();
            let tree = max_spanning_tree(n, &gedges);
            let pairs: Vec<[usize; 2]> = tree.iter().map(|e| [e.i, e.j]).collect();
            assert_eq!(pairs, g.tree, "{name}: spanning tree");

            let init = initial_poses(n, &tree, group[0]);
            let (dth, dt) = max_dev(&init, &g.initial_poses);
            assert!(
                dth < 1e-9 && dt < 1e-6,
                "{name}: initial poses differ ({dth} deg, {dt} px)"
            );

            let ba = if group.len() > 2 {
                bundle_adjust(n, &gedges, &init, group[0], &BundleParams::default())
            } else {
                init.clone()
            };
            let (dth, dt) = max_dev(&ba, &g.ba_poses);
            eprintln!("{name}: bundle adjustment vs Python: max {dth:.5} deg, {dt:.4} px");
            // T-2 tolerances. The per-edge subsample of 200 points differs
            // from numpy's (another PRNG), which is the main source of the
            // small residual difference here.
            assert!(
                dth <= 0.01 && dt <= 0.1,
                "{name}: BA poses beyond T-2 ({dth} deg, {dt} px)"
            );

            let (oriented, deg) = snap_output_orientation(&ba, group);
            assert_eq!(deg, g.auto_orient_deg, "{name}: auto-orient (T-5)");
            let (dth, dt) = max_dev(&oriented, &g.final_poses);
            assert!(
                dth <= 0.01 && dt <= 0.1,
                "{name}: final poses ({dth} deg, {dt} px)"
            );

            let layout = compute_canvas(&shapes, &oriented);
            let (cw, ch) = (layout.size.w as i64, layout.size.h as i64);
            assert!(
                (cw - g.canvas[0] as i64).abs() <= 1 && (ch - g.canvas[1] as i64).abs() <= 1,
                "{name}: canvas {cw}x{ch} vs {:?}",
                g.canvas
            );
        }
    }
}
