//! Prints tile poses and pair links as JSON for `tests/bench/check_accuracy.py`.
//! `edges` are the links used; `candidates` are all links found from
//! features with their pixel check: `[i, j, inliers, theta, tx, ty, ncc,
//! overlap, std_i, std_j, verdict]`. `refined`: tiles searched again at
//! twice the resolution (Ш-1). `pairs`: `[all, selected, between groups]`
//! (Ш-3). `residuals`: for each link used, how far apart the layout puts
//! its matched points, and how far apart they are with the link's own
//! transform, px: `[i, j, points, layout rms, layout max, own rms]` (П-9).
//!
//! Usage: `poses <folder or mask> [downscale=2] [max_features=2000] [min_inliers=40]
//! [reproj_thresh=3] [ba=0] [pair_selection=500] [jobs=0]`. Options left out keep the program's defaults.

use flatstitch_core::geometry::Point;
use flatstitch_core::graph::Edge;
use flatstitch_core::inputs::gather_input_paths;
use flatstitch_core::pipeline::{layout_groups, register, with_jobs, StitchOptions};
use flatstitch_core::NoObserver;

fn distances(e: &Edge, between: impl Fn(&Point, &Point) -> Point) -> Vec<f64> {
    let pairs = e.src_pts.iter().zip(&e.dst_pts);
    pairs
        .map(|(s, d)| between(s, d))
        .map(|v| v.x.hypot(v.y))
        .collect()
}

fn rms(d: &[f64]) -> f64 {
    (d.iter().map(|v| v * v).sum::<f64>() / d.len().max(1) as f64).sqrt()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (folder, rest) = args
        .split_first()
        .expect("usage: poses <folder or mask> [key=value]");
    let mut p = StitchOptions::default();
    for kv in rest {
        let (k, v) = kv.split_once('=').expect("options look like key=value");
        match k {
            "downscale" => p.downscale = v.parse().expect("downscale"),
            "max_features" => p.max_features = v.parse().expect("max_features"),
            "min_inliers" => p.min_inliers = v.parse().expect("min_inliers"),
            "reproj_thresh" => p.reproj_thresh = v.parse().expect("reproj_thresh"),
            "ba" => p.bundle_adjustment = v != "0",
            "pair_selection" => p.pair_selection = v.parse().expect("pair_selection"),
            "jobs" => p.jobs = v.parse().expect("jobs"),
            _ => panic!("unknown option {k}"),
        }
    }
    let inputs = gather_input_paths(std::slice::from_ref(folder));
    let start = std::time::Instant::now();
    let (reg, groups) = with_jobs(p.jobs, || {
        let reg = register(&inputs, &p, &NoObserver).expect("registration");
        let groups = layout_groups(&reg, &p);
        (reg, groups)
    });
    let seconds = start.elapsed().as_secs_f64();
    let residuals: Vec<_> = groups
        .iter()
        .flat_map(|g| {
            g.edges.iter().map(|e| {
                let (pi, pj) = (&g.poses[&e.i], &g.poses[&e.j]);
                let layout = distances(e, |s, d| pi.apply(s) - pj.apply(d));
                let own = distances(e, |s, d| e.model.apply(s) - d);
                let max = layout.iter().copied().fold(0.0, f64::max);
                serde_json::json!([e.i, e.j, layout.len(), rms(&layout), max, rms(&own)])
            })
        })
        .collect();
    let groups: Vec<_> = groups
        .iter()
        .map(|g| {
            g.members
                .iter()
                .map(|k| {
                    let q = &g.poses[k];
                    serde_json::json!([k, q.theta(), q.t.x, q.t.y])
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let edges: Vec<_> = reg
        .edges
        .iter()
        .map(|e| {
            let m = &e.model;
            serde_json::json!([e.i, e.j, e.num_inliers, m.theta(), m.t.x, m.t.y])
        })
        .collect();
    // Every link found from features, with the pixel check (К-1).
    let candidates: Vec<_> = reg
        .checks
        .iter()
        .map(|c| {
            let m = &c.model;
            let k = &c.check;
            serde_json::json!([
                c.i,
                c.j,
                c.num_inliers,
                m.theta(),
                m.t.x,
                m.t.y,
                k.ncc,
                k.overlap,
                k.std_i,
                k.std_j,
                format!("{:?}", k.verdict)
            ])
        })
        .collect();
    let files: Vec<_> = inputs.iter().map(|p| p.to_string_lossy()).collect();
    println!(
        "{}",
        serde_json::json!({
            "seconds": seconds,
            "files": files,
            "groups": groups,
            "edges": edges,
            "candidates": candidates,
            "refined": reg.refined,
            "residuals": residuals,
            "pairs": [reg.pairs.all, reg.pairs.selected, reg.pairs.between_groups]
        })
    );
}
