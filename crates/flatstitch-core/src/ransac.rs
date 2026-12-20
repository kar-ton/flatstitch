//! RANSAC around the 2-point rigid fit (port of `estimate_rigid_ransac`).

use crate::geometry::{kabsch, Point, Rigid};
use crate::rng::Pcg32;

#[derive(Clone, Debug)]
pub struct RansacParams {
    pub reproj_thresh: f64,
    pub max_iters: usize,
    pub min_inliers: usize,
    pub confidence: f64,
    pub seed: u64,
}

impl Default for RansacParams {
    fn default() -> Self {
        RansacParams {
            reproj_thresh: 3.0,
            max_iters: 3000,
            min_inliers: 8,
            confidence: 0.999,
            seed: 12345,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RansacResult {
    pub model: Rigid,
    pub inlier_mask: Vec<bool>,
    pub num_inliers: usize,
}

/// Adaptive-RANSAC bound: samples needed so that, with `confidence`, at
/// least one sample was all inliers given the inlier ratio so far.
pub fn iters_needed(inlier_ratio: f64, sample_size: i32, confidence: f64) -> usize {
    if inlier_ratio <= 0.0 {
        return i32::MAX as usize;
    }
    let w = inlier_ratio.powi(sample_size);
    if w >= 1.0 {
        return 1;
    }
    let denom = (-w).ln_1p();
    if denom == 0.0 {
        return i32::MAX as usize;
    }
    ((-confidence).ln_1p() / denom).ceil().max(0.0) as usize
}

fn allclose(a: &Point, b: &Point) -> bool {
    // numpy.allclose defaults: |a - b| <= atol + rtol * |b|
    let close = |x: f64, y: f64| (x - y).abs() <= 1e-8 + 1e-5 * y.abs();
    close(a.x, b.x) && close(a.y, b.y)
}

fn inliers(model: &Rigid, src: &[Point], dst: &[Point], thresh: f64) -> Vec<bool> {
    src.iter()
        .zip(dst)
        .map(|(s, d)| (model.apply(s) - d).norm() < thresh)
        .collect()
}

fn subset(pts: &[Point], mask: &[bool]) -> Vec<Point> {
    pts.iter()
        .zip(mask)
        .filter(|(_, &m)| m)
        .map(|(p, _)| *p)
        .collect()
}

/// Robust rigid fit `src -> dst`; `None` when too few inliers.
pub fn estimate_rigid(src: &[Point], dst: &[Point], p: &RansacParams) -> Option<RansacResult> {
    let n = src.len();
    if n < 2 || dst.len() != n {
        return None;
    }
    let mut rng = Pcg32::new(p.seed);
    let mut best_mask: Option<Vec<bool>> = None;
    let mut best_count: isize = -1;
    let mut dynamic_cap = p.max_iters;
    let mut it = 0;
    while it < p.max_iters.min(dynamic_cap) {
        it += 1;
        let idx = rng.choose_distinct(n, 2);
        let (a, b) = (idx[0], idx[1]);
        if allclose(&src[a], &src[b]) {
            continue;
        }
        let model = kabsch(&[src[a], src[b]], &[dst[a], dst[b]]);
        let mask = inliers(&model, src, dst, p.reproj_thresh);
        let count = mask.iter().filter(|&&m| m).count() as isize;
        if count > best_count {
            best_count = count;
            best_mask = Some(mask);
            dynamic_cap = p
                .max_iters
                .min(iters_needed(count as f64 / n as f64, 2, p.confidence));
        }
    }
    let best_mask = best_mask?;
    if (best_count as usize) < p.min_inliers {
        return None;
    }

    // Refine on all inliers, re-check once more, refit if still >= 2.
    let mut model = kabsch(&subset(src, &best_mask), &subset(dst, &best_mask));
    let mask = inliers(&model, src, dst, p.reproj_thresh);
    let count = mask.iter().filter(|&&m| m).count();
    if count >= 2 {
        model = kabsch(&subset(src, &mask), &subset(dst, &mask));
    }
    Some(RansacResult {
        model,
        inlier_mask: mask,
        num_inliers: count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Pcg32;

    #[test]
    fn finds_model_despite_outliers() {
        let truth = Rigid::from_angle(0.02, 310.0, -4.5);
        let mut rng = Pcg32::new(7);
        let mut src = Vec::new();
        let mut dst = Vec::new();
        for k in 0..400 {
            let p = Point::new(rng.below(800) as f64, rng.below(600) as f64);
            src.push(p);
            if k % 3 == 0 {
                dst.push(Point::new(rng.below(800) as f64, rng.below(600) as f64));
            // outlier
            } else {
                let jitter = Point::new((rng.below(100) as f64 - 50.0) / 100.0, 0.0);
                dst.push(truth.apply(&p) + jitter);
            }
        }
        let r = estimate_rigid(&src, &dst, &RansacParams::default()).expect("model");
        assert!((r.model.theta() - 0.02).abs() < 1e-3, "{}", r.model.theta());
        assert!((r.model.t - truth.t).norm() < 1.0);
        assert!(
            r.num_inliers >= 260 && r.num_inliers <= 270,
            "{}",
            r.num_inliers
        );
    }

    #[test]
    fn iteration_bound() {
        assert_eq!(iters_needed(1.0, 2, 0.999), 1);
        assert_eq!(iters_needed(0.0, 2, 0.999), i32::MAX as usize);
        assert_eq!(iters_needed(0.5, 2, 0.999), 25);
    }
}
