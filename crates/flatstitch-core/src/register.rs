//! Pairwise registration of every tile pair (port of `register_pair` /
//! `register_all_pairs`).

use rayon::prelude::*;

use crate::error::{Result, StitchError};
use crate::features::{match_descriptors, Detector, Features};
use crate::geometry::Point;
use crate::graph::Edge;
use crate::ransac::{estimate_rigid, RansacParams};
use crate::timings::{self, Step};

#[derive(Clone, Debug)]
pub struct PairParams {
    pub detector: Detector,
    pub ratio: f64,
    pub reproj_thresh: f64,
    pub min_inliers: usize,
    /// Downscale factor used before detection; coordinates are scaled
    /// back by it.
    pub coord_scale: f64,
}

/// Register tile `i` against tile `j`: the model maps i's pixel
/// coordinates to j's. `None` when there are too few matches or inliers.
pub fn register_pair(
    i: usize,
    j: usize,
    fi: &Features,
    fj: &Features,
    p: &PairParams,
) -> Result<Option<Edge>> {
    let matches = timings::time(Step::MatchPair, || {
        match_descriptors(&fi.descriptors, &fj.descriptors, p.detector, p.ratio)
    })?;
    if matches.len() < 8 {
        return Ok(None);
    }
    let pt = |q: [f32; 2]| Point::new(f64::from(q[0]), f64::from(q[1]));
    let src: Vec<Point> = matches.iter().map(|&(a, _)| pt(fi.points[a])).collect();
    let dst: Vec<Point> = matches.iter().map(|&(_, b)| pt(fj.points[b])).collect();

    let rp = RansacParams {
        reproj_thresh: p.reproj_thresh,
        ..RansacParams::default()
    };
    let Some(res) = timings::time(Step::Ransac, || estimate_rigid(&src, &dst, &rp)) else {
        return Ok(None);
    };
    if res.num_inliers < p.min_inliers {
        return Ok(None);
    }

    // Inlier coordinates are scaled in single precision, like the
    // float32 arrays of the Python version.
    let s = p.coord_scale as f32;
    let scale = |q: [f32; 2]| Point::new(f64::from(q[0] * s), f64::from(q[1] * s));
    let mut src_pts = Vec::with_capacity(res.num_inliers);
    let mut dst_pts = Vec::with_capacity(res.num_inliers);
    for (k, &(a, b)) in matches.iter().enumerate() {
        if res.inlier_mask[k] {
            src_pts.push(scale(fi.points[a]));
            dst_pts.push(scale(fj.points[b]));
        }
    }
    let mut model = res.model;
    if p.coord_scale != 1.0 {
        // Rotation is scale-invariant; translation scales with coordinates.
        model.t *= p.coord_scale;
    }
    Ok(Some(Edge {
        i,
        j,
        model,
        num_inliers: res.num_inliers,
        src_pts,
        dst_pts,
    }))
}

/// Register all `n·(n-1)/2` pairs in parallel. Edges come back sorted by
/// `(i, j)` whatever the scheduling. `on_pair` is called after each pair
/// with the number finished so far; returning `false` cancels.
pub fn register_all_pairs(
    feats: &[Features],
    p: &PairParams,
    on_pair: &(dyn Fn(usize, usize, Option<&Edge>) -> bool + Sync),
) -> Result<Vec<Edge>> {
    let n = feats.len();
    let pairs: Vec<(usize, usize)> = (0..n)
        .flat_map(|i| (i + 1..n).map(move |j| (i, j)))
        .collect();
    let done = std::sync::atomic::AtomicUsize::new(0);
    // Collecting into Result stops the remaining pairs early on error or
    // cancellation; order of the collected items follows `pairs`.
    let results: Vec<Option<Edge>> = pairs
        .par_iter()
        .map(|&(i, j)| {
            let r = register_pair(i, j, &feats[i], &feats[j], p)?;
            let k = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if !on_pair(k, pairs.len(), r.as_ref()) {
                return Err(StitchError::Cancelled);
            }
            Ok(r)
        })
        .collect::<Result<_>>()?;
    let mut edges: Vec<Edge> = results.into_iter().flatten().collect();
    edges.sort_by_key(|e| (e.i, e.j));
    Ok(edges)
}
