//! Pairwise registration of tile pairs (port of `register_pair` /
//! `register_all_pairs`).

use rayon::prelude::*;

use crate::error::{Result, StitchError};
use crate::features::{match_descriptors, Descriptors, Detector, Features};
use crate::geometry::{Point, Rigid};
use crate::graph::Edge;
use crate::ransac::{estimate_rigid, RansacParams};
use crate::timings::{self, Step};

#[derive(Clone, Debug)]
pub struct PairParams {
    pub detector: Detector,
    pub ratio: f64,
    /// RANSAC threshold in full-size pixels (Ш-1), whatever copy the
    /// features were found on.
    pub reproj_thresh: f64,
    pub min_inliers: usize,
}

/// Register tile `i` against tile `j`: the model maps i's pixel
/// coordinates to j's, full size. `None` when there are too few matches
/// or inliers.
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
    // Each tile may have been reduced by its own factor (Ш-1), so the fit
    // runs in full-size coordinates.
    let pt = |f: &Features, k: usize| {
        let q = f.full_size(k);
        Point::new(q[0], q[1])
    };
    let src: Vec<Point> = matches.iter().map(|&(a, _)| pt(fi, a)).collect();
    let dst: Vec<Point> = matches.iter().map(|&(_, b)| pt(fj, b)).collect();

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
    let keep = |v: Vec<Point>| -> Vec<Point> {
        v.into_iter()
            .zip(&res.inlier_mask)
            .filter_map(|(q, &m)| m.then_some(q))
            .collect()
    };
    Ok(Some(Edge {
        i,
        j,
        model: res.model,
        num_inliers: res.num_inliers,
        src_pts: keep(src),
        dst_pts: keep(dst),
    }))
}

/// Quick look at a pair for the pair selection (Ш-3).
#[derive(Clone, Debug)]
pub struct QuickParams {
    pub ratio: f64,
    /// RANSAC threshold, full-size pixels.
    pub reproj_thresh: f64,
    pub min_inliers: usize,
    pub max_iters: usize,
}

impl Default for QuickParams {
    /// The values the pair selection was measured with.
    fn default() -> Self {
        QuickParams {
            ratio: 0.8,
            reproj_thresh: 4.0,
            min_inliers: 4,
            max_iters: 500,
        }
    }
}

/// The strongest features of a tile as one descriptor block, for
/// [`quick_model`].
pub struct Strongest {
    idx: Vec<usize>,
    desc: Vec<u8>,
    cols: usize,
}

impl Strongest {
    /// The `n` strongest features of `f`; empty unless SIFT.
    pub fn of(f: &Features, n: usize) -> Strongest {
        match &f.descriptors {
            Descriptors::Sift { cols, data } => {
                let idx = f.strongest(n);
                let mut desc = Vec::with_capacity(idx.len() * cols);
                for &k in &idx {
                    desc.extend_from_slice(&data[k * cols..(k + 1) * cols]);
                }
                Strongest {
                    idx,
                    desc,
                    cols: *cols,
                }
            }
            _ => Strongest {
                idx: Vec::new(),
                desc: Vec::new(),
                cols: 0,
            },
        }
    }
}

/// Model of tile i against tile j from i's strongest features matched
/// with all of j's (Ш-3); `None` when they do not agree on one.
pub fn quick_model(si: &Strongest, fi: &Features, fj: &Features, q: &QuickParams) -> Option<Rigid> {
    let Descriptors::Sift { cols, data } = &fj.descriptors else {
        return None;
    };
    if si.cols != *cols || si.idx.len() < 2 || fj.points.len() < 2 {
        return None;
    }
    let matches: Vec<(usize, usize)> = flatstitch_simd::knn2(&si.desc, data, *cols)
        .into_iter()
        .enumerate()
        .filter(|(_, k)| {
            k.second != u32::MAX && f64::from(k.best_dist) < q.ratio * f64::from(k.second_dist)
        })
        .map(|(a, k)| (si.idx[a], k.best as usize))
        .collect();
    if matches.len() <= q.min_inliers {
        return None;
    }
    let pt = |f: &Features, k: usize| {
        let p = f.full_size(k);
        Point::new(p[0], p[1])
    };
    let src: Vec<Point> = matches.iter().map(|&(a, _)| pt(fi, a)).collect();
    let dst: Vec<Point> = matches.iter().map(|&(_, b)| pt(fj, b)).collect();
    let rp = RansacParams {
        reproj_thresh: q.reproj_thresh,
        min_inliers: q.min_inliers,
        max_iters: q.max_iters,
        ..RansacParams::default()
    };
    estimate_rigid(&src, &dst, &rp)
        .filter(|r| r.num_inliers >= q.min_inliers)
        .map(|r| r.model)
}

/// Register `pairs` in parallel. Edges come back sorted by `(i, j)`
/// whatever the scheduling. `on_pair` is called after each pair with the
/// number finished so far; returning `false` cancels.
pub fn register_pairs(
    feats: &[Features],
    pairs: &[(usize, usize)],
    p: &PairParams,
    on_pair: &(dyn Fn(usize, usize, Option<&Edge>) -> bool + Sync),
) -> Result<Vec<Edge>> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::Descriptors;
    use crate::rng::Pcg32;

    /// `n` random SIFT-like descriptors, far enough apart to match only
    /// themselves.
    fn descriptors(n: usize, rng: &mut Pcg32) -> Descriptors {
        let data = (0..n * 128).map(|_| (rng.next_u32() % 256) as u8).collect();
        Descriptors::Sift { cols: 128, data }
    }

    /// Ш-1: `reproj_thresh` is in full-size pixels. On a copy reduced 4
    /// times, a third of the matches are off by 2 working pixels = 8
    /// full-size pixels, beyond the 3 px threshold: they must not count.
    #[test]
    fn threshold_is_in_full_size_pixels() {
        let mut rng = Pcg32::new(7);
        let n = 60;
        let desc = descriptors(n, &mut rng);
        let points: Vec<[f32; 2]> = (0..n)
            .map(|k| [10.0 + 7.0 * (k % 10) as f32, 10.0 + 9.0 * (k / 10) as f32])
            .collect();
        let shifted: Vec<[f32; 2]> = points
            .iter()
            .enumerate()
            .map(|(k, q)| [q[0] + 20.0 + if k % 3 == 1 { 2.0 } else { 0.0 }, q[1] + 5.0])
            .collect();
        let fi = Features {
            points,
            strength: Vec::new(),
            descriptors: desc.clone(),
            scale: [4.0, 4.0],
        };
        let fj = Features {
            points: shifted,
            strength: Vec::new(),
            descriptors: desc,
            scale: [4.0, 4.0],
        };
        let p = PairParams {
            detector: Detector::Sift,
            ratio: 0.75,
            reproj_thresh: 3.0,
            min_inliers: 12,
        };
        let e = register_pair(0, 1, &fi, &fj, &p).unwrap().unwrap();
        assert_eq!(e.num_inliers, n - n / 3, "{:?}", e.model);
        assert!((e.model.t.x - 80.0).abs() < 1e-6 && (e.model.t.y - 20.0).abs() < 1e-6);
        // Inlier coordinates come back in full-size pixels too: working
        // pixel 10 is centred on full-size (10 + 0.5) · 4 − 0.5 (Я-2).
        assert!((e.src_pts[0].x - 41.5).abs() < 1e-6);
    }
}
