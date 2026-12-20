//! 2-D rigid transforms: `dst = R * src + t`, R a proper rotation.

use nalgebra::{Matrix2, Vector2};

pub type Point = Vector2<f64>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rigid {
    pub r: Matrix2<f64>,
    pub t: Vector2<f64>,
}

impl Rigid {
    pub fn identity() -> Self {
        Rigid {
            r: Matrix2::identity(),
            t: Vector2::zeros(),
        }
    }

    pub fn from_angle(theta: f64, tx: f64, ty: f64) -> Self {
        Rigid {
            r: rotation(theta),
            t: Vector2::new(tx, ty),
        }
    }

    /// Rotation angle in radians, `atan2(r10, r00)`.
    pub fn theta(&self) -> f64 {
        self.r[(1, 0)].atan2(self.r[(0, 0)])
    }

    pub fn apply(&self, p: &Point) -> Point {
        self.r * p + self.t
    }

    pub fn inverse(&self) -> Self {
        let r_inv = self.r.transpose();
        Rigid {
            r: r_inv,
            t: -(r_inv * self.t),
        }
    }

    /// Apply `self` first, then `then`: `then(self(p))`.
    pub fn then(&self, then: &Rigid) -> Self {
        Rigid {
            r: then.r * self.r,
            t: then.r * self.t + then.t,
        }
    }

    /// The 2x3 affine matrix `[R | t]`, row-major.
    pub fn affine(&self) -> [[f64; 3]; 2] {
        [
            [self.r[(0, 0)], self.r[(0, 1)], self.t.x],
            [self.r[(1, 0)], self.r[(1, 1)], self.t.y],
        ]
    }
}

pub fn rotation(theta: f64) -> Matrix2<f64> {
    let (s, c) = theta.sin_cos();
    Matrix2::new(c, -s, s, c)
}

/// Least-squares rigid transform (no scale) mapping `src` -> `dst`
/// (orthogonal Procrustes / Kabsch). In 2-D the optimal proper rotation
/// has the closed form `theta = atan2(sum(a x b), sum(a . b))` over the
/// centred point pairs, which is exactly what the SVD + reflection fix of
/// the Python version computes.
pub fn kabsch(src: &[Point], dst: &[Point]) -> Rigid {
    assert_eq!(src.len(), dst.len());
    assert!(!src.is_empty());
    let n = src.len() as f64;
    let sm = src.iter().sum::<Point>() / n;
    let dm = dst.iter().sum::<Point>() / n;
    let (mut cross, mut dot) = (0.0, 0.0);
    for (s, d) in src.iter().zip(dst) {
        let a = s - sm;
        let b = d - dm;
        cross += a.x * b.y - a.y * b.x;
        dot += a.x * b.x + a.y * b.y;
    }
    let r = rotation(cross.atan2(dot));
    Rigid { r, t: dm - r * sm }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kabsch_recovers_exact_transform() {
        let truth = Rigid::from_angle(0.3, 12.5, -7.0);
        let src: Vec<Point> = (0..20)
            .map(|k| Point::new(k as f64 * 3.1, (k * k) as f64 * 0.7 - 40.0))
            .collect();
        let dst: Vec<Point> = src.iter().map(|p| truth.apply(p)).collect();
        let est = kabsch(&src, &dst);
        assert!((est.theta() - 0.3).abs() < 1e-12);
        assert!((est.t - truth.t).norm() < 1e-9);
    }

    #[test]
    fn compose_and_invert() {
        let a = Rigid::from_angle(0.2, 1.0, 2.0);
        let b = Rigid::from_angle(-1.1, -3.0, 5.0);
        let p = Point::new(4.0, -2.0);
        assert!((a.then(&b).apply(&p) - b.apply(&a.apply(&p))).norm() < 1e-12);
        assert!((a.inverse().apply(&a.apply(&p)) - p).norm() < 1e-12);
    }
}
