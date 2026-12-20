//! Global bundle adjustment of tile poses (port of `bundle_adjust`).
//!
//! Minimises, over every confirmed edge at once (not just the spanning
//! tree), the disagreement between where tile `i` and tile `j` place the
//! same correspondence on the canvas. Loops in the overlap graph are what
//! let this spread accumulated drift out instead of letting it build up
//! along one chain of tiles.
//!
//! Python solves this with `scipy.optimize.least_squares(loss="huber",
//! f_scale=2.0, method="trf")`. Here: Levenberg-Marquardt on the same
//! residuals with Huber weights refreshed every iteration (IRLS), which
//! has the same minimiser; parity is checked on the resulting poses.

use nalgebra::{DMatrix, DVector};

use crate::geometry::{Point, Rigid};
use crate::graph::{Edge, Poses};
use crate::rng::Pcg32;

#[derive(Clone, Debug)]
pub struct BundleParams {
    pub max_points_per_edge: usize,
    /// Huber scale in pixels (scipy `f_scale`).
    pub huber_scale: f64,
    pub max_iterations: usize,
}

impl Default for BundleParams {
    fn default() -> Self {
        BundleParams {
            max_points_per_edge: 200,
            huber_scale: 2.0,
            max_iterations: 200,
        }
    }
}

struct Block {
    i: usize,
    j: usize,
    src: Vec<Point>,
    dst: Vec<Point>,
}

/// Deterministic per-edge subsample: the seed depends only on the edge's
/// own (i, j), so the result does not depend on processing order/jobs.
fn subsample(e: &Edge, max: usize) -> (Vec<Point>, Vec<Point>) {
    if e.src_pts.len() <= max {
        return (e.src_pts.clone(), e.dst_pts.clone());
    }
    let mut rng = Pcg32::new((e.i as u64) * 100_003 + e.j as u64);
    let idx = rng.choose_distinct(e.src_pts.len(), max);
    (
        idx.iter().map(|&k| e.src_pts[k]).collect(),
        idx.iter().map(|&k| e.dst_pts[k]).collect(),
    )
}

/// Huber cost (scipy convention: 0.5 * C^2 * rho((f/C)^2) per component).
fn huber(f: f64, c: f64) -> f64 {
    let a = f.abs();
    if a <= c {
        0.5 * f * f
    } else {
        c * a - 0.5 * c * c
    }
}

fn huber_weight(f: f64, c: f64) -> f64 {
    let a = f.abs();
    if a <= c {
        1.0
    } else {
        c / a
    }
}

struct Problem<'a> {
    blocks: Vec<Block>,
    /// tile index -> parameter slot (None for the fixed reference)
    slot: &'a dyn Fn(usize) -> Option<usize>,
    n_params: usize,
    c: f64,
}

impl Problem<'_> {
    fn pose(&self, x: &DVector<f64>, k: usize) -> (f64, Rigid) {
        match (self.slot)(k) {
            None => (0.0, Rigid::identity()),
            Some(s) => {
                let th = x[3 * s];
                (th, Rigid::from_angle(th, x[3 * s + 1], x[3 * s + 2]))
            }
        }
    }

    fn cost(&self, x: &DVector<f64>) -> f64 {
        let mut cost = 0.0;
        for b in &self.blocks {
            let (_, pi) = self.pose(x, b.i);
            let (_, pj) = self.pose(x, b.j);
            for (s, d) in b.src.iter().zip(&b.dst) {
                let r = pi.apply(s) - pj.apply(d);
                cost += huber(r.x, self.c) + huber(r.y, self.c);
            }
        }
        cost
    }

    /// Weighted normal equations `(J^T W J, J^T W f)` at `x`.
    fn normal_equations(&self, x: &DVector<f64>) -> (DMatrix<f64>, DVector<f64>) {
        let n = self.n_params;
        let mut a = DMatrix::<f64>::zeros(n, n);
        let mut g = DVector::<f64>::zeros(n);
        for b in &self.blocks {
            let (thi, pi) = self.pose(x, b.i);
            let (thj, pj) = self.pose(x, b.j);
            let (si, ci) = thi.sin_cos();
            let (sj, cj) = thj.sin_cos();
            let slot_i = (self.slot)(b.i);
            let slot_j = (self.slot)(b.j);
            for (s, d) in b.src.iter().zip(&b.dst) {
                let r = pi.apply(s) - pj.apply(d);
                // d(R p)/d theta = [-sin*px - cos*py, cos*px - sin*py]
                let di = [-si * s.x - ci * s.y, ci * s.x - si * s.y];
                let dj = [-sj * d.x - cj * d.y, cj * d.x - sj * d.y];
                for comp in 0..2 {
                    let f = r[comp];
                    let w = huber_weight(f, self.c);
                    // Sparse Jacobian row: (+) wrt tile i, (-) wrt tile j.
                    let mut row: [(usize, f64); 6] = [(usize::MAX, 0.0); 6];
                    let mut len = 0;
                    if let Some(si_) = slot_i {
                        row[len] = (3 * si_, di[comp]);
                        row[len + 1] = (3 * si_ + 1 + comp, 1.0);
                        len += 2;
                    }
                    if let Some(sj_) = slot_j {
                        row[len] = (3 * sj_, -dj[comp]);
                        row[len + 1] = (3 * sj_ + 1 + comp, -1.0);
                        len += 2;
                    }
                    let row = &row[..len];
                    for &(cp, vp) in row {
                        g[cp] += w * vp * f;
                        for &(cq, vq) in row {
                            a[(cp, cq)] += w * vp * vq;
                        }
                    }
                }
            }
        }
        (a, g)
    }
}

/// Refine `initial` poses using every edge whose endpoints both have a
/// pose. The reference tile stays fixed at identity. Returns `initial`
/// unchanged when there is nothing to optimise.
pub fn bundle_adjust(
    n: usize,
    edges: &[Edge],
    initial: &Poses,
    ref_index: usize,
    p: &BundleParams,
) -> Poses {
    let order: Vec<usize> = (0..n)
        .filter(|k| *k != ref_index && initial.contains_key(k))
        .collect();
    let mut slots = vec![None; n];
    for (s, &k) in order.iter().enumerate() {
        slots[k] = Some(s);
    }
    let blocks: Vec<Block> = edges
        .iter()
        .filter(|e| initial.contains_key(&e.i) && initial.contains_key(&e.j))
        .map(|e| {
            let (src, dst) = subsample(e, p.max_points_per_edge);
            Block {
                i: e.i,
                j: e.j,
                src,
                dst,
            }
        })
        .collect();
    if blocks.is_empty() || order.is_empty() {
        return initial.clone();
    }
    let slot_fn = |k: usize| slots.get(k).copied().flatten();
    let prob = Problem {
        blocks,
        slot: &slot_fn,
        n_params: 3 * order.len(),
        c: p.huber_scale,
    };

    let mut x = DVector::<f64>::zeros(prob.n_params);
    for (s, &k) in order.iter().enumerate() {
        let pose = initial[&k];
        x[3 * s] = pose.theta();
        x[3 * s + 1] = pose.t.x;
        x[3 * s + 2] = pose.t.y;
    }

    tracing::debug!(
        n_images = order.len(),
        n_edges = prob.blocks.len(),
        "bundle adjustment start"
    );
    let mut cost = prob.cost(&x);
    let mut lambda = 1e-3;
    for _ in 0..p.max_iterations {
        let (a, g) = prob.normal_equations(&x);
        if g.amax() < 1e-10 {
            break;
        }
        let mut improved = false;
        for _ in 0..30 {
            let mut damped = a.clone();
            for d in 0..prob.n_params {
                damped[(d, d)] += lambda * a[(d, d)].max(1e-12);
            }
            let Some(chol) = damped.cholesky() else {
                lambda *= 10.0;
                continue;
            };
            let step = chol.solve(&(-&g));
            let x_new = &x + &step;
            let cost_new = prob.cost(&x_new);
            if cost_new < cost {
                let rel = (cost - cost_new) / cost.max(1e-300);
                let small_step = step.norm() <= 1e-10 * (x.norm() + 1e-10);
                x = x_new;
                cost = cost_new;
                lambda = (lambda / 3.0).max(1e-12);
                improved = true;
                if rel < 1e-12 || small_step {
                    return finish(&prob, &x, &order, ref_index);
                }
                break;
            }
            lambda *= 2.0;
        }
        if !improved {
            break;
        }
    }
    finish(&prob, &x, &order, ref_index)
}

fn finish(prob: &Problem<'_>, x: &DVector<f64>, order: &[usize], ref_index: usize) -> Poses {
    let mut out = Poses::new();
    out.insert(ref_index, Rigid::identity());
    for &k in order {
        out.insert(k, prob.pose(x, k).1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{initial_poses, max_spanning_tree, tests::synthetic_edges};

    #[test]
    fn removes_drift_injected_into_the_tree() {
        // 2x2 loop: 0-1, 1-3, 3-2, 2-0 plus a diagonal.
        let truth: Vec<Rigid> = [
            (0.0, 0.0, 0.0),
            (0.01, 700.0, 5.0),
            (-0.012, -4.0, 520.0),
            (0.004, 705.0, 518.0),
        ]
        .iter()
        .map(|&(a, x, y)| Rigid::from_angle(a, x, y))
        .collect();
        let mut edges = synthetic_edges(
            &truth,
            &[(0, 1, 100), (1, 3, 90), (2, 3, 80), (0, 2, 70), (0, 3, 20)],
        );
        // Corrupt the strongest tree edge a little (as noisy matching would).
        edges[0].model = edges[0].model.then(&Rigid::from_angle(0.002, 1.5, -1.0));
        let tree = max_spanning_tree(4, &edges);
        let init = initial_poses(4, &tree, 0);
        let refined = bundle_adjust(4, &edges, &init, 0, &BundleParams::default());
        let err = |poses: &Poses| {
            (0..4)
                .map(|k| (poses[&k].t - truth[k].t).norm())
                .fold(0.0, f64::max)
        };
        assert!(
            err(&refined) < err(&init),
            "BA must reduce drift: {} vs {}",
            err(&refined),
            err(&init)
        );
        assert!(refined[&0] == Rigid::identity());
    }

    #[test]
    fn exact_data_is_a_fixed_point() {
        let truth: Vec<Rigid> = (0..3)
            .map(|k| Rigid::from_angle(0.01 * k as f64, 600.0 * k as f64, 3.0))
            .collect();
        let truth: Vec<Rigid> = truth.iter().map(|t| t.then(&truth[0].inverse())).collect();
        let edges = synthetic_edges(&truth, &[(0, 1, 50), (1, 2, 50), (0, 2, 10)]);
        let init = initial_poses(3, &max_spanning_tree(3, &edges), 0);
        let refined = bundle_adjust(3, &edges, &init, 0, &BundleParams::default());
        for k in 0..3 {
            assert!((refined[&k].t - truth[k].t).norm() < 1e-6);
            assert!((refined[&k].theta() - truth[k].theta()).abs() < 1e-9);
        }
    }
}
