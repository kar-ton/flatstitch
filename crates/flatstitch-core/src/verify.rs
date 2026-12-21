//! Pixel check of pairwise links (К-1): a link found from feature
//! matches is kept only if the two scans also agree where it says they
//! overlap. Compared on grey copies at 1/8 scale by normalised
//! cross-correlation (NCC).

use opencv::core::Mat;
use opencv::prelude::*;

use crate::error::Result;
use crate::geometry::Rigid;
use crate::graph::Edge;
use crate::image;

/// Scale of the copies the check runs on.
pub const SCALE: f64 = 8.0;
/// A link with a lower NCC is false (TZ 2.1, К-1). Measured with the
/// default options: true links 0.849 or more, false ones 0.116 or less
/// on s4…s30n, the fixtures and a set of real scans.
pub const MIN_NCC: f64 = 0.5;
/// Fewer overlapping pixels of the 1/8 copies than this cannot confirm
/// or refute a link.
pub const MIN_OVERLAP_PX: usize = 50;
/// Overlap whose standard deviation, on either scan, is below this many
/// grey levels is blank paper: it cannot confirm or refute a link. Paper
/// with scanner noise gives about 1 at 1/8 scale; the sparsest true
/// overlap SIFT could still link (one small label) gave 4.4, the bench
/// sets and real scans 16 or more.
pub const MIN_STD: f64 = 3.0;
/// Pixels this close to a copy's border are left out: area averaging
/// and interpolation make them unreliable.
const BORDER: usize = 2;

/// 8-bit grey copy of a tile at 1/[`SCALE`].
#[derive(Clone, Debug)]
pub struct Thumb {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Thumb {
    /// From the full-size 8-bit grey image. A tile under 8 px on a side
    /// gets an empty copy, which makes its links unreliable.
    pub fn new(gray: &Mat) -> Result<Thumb> {
        if f64::from(gray.cols().min(gray.rows())) < SCALE {
            return Ok(Thumb {
                w: 0,
                h: 0,
                px: Vec::new(),
            });
        }
        let small = image::downscale(gray, SCALE)?;
        Ok(Thumb {
            w: small.cols() as usize,
            h: small.rows() as usize,
            px: small.data_bytes()?.to_vec(),
        })
    }

    fn at(&self, x: usize, y: usize) -> f64 {
        f64::from(self.px[y * self.w + x])
    }

    /// Bilinear sample; `None` outside the inner area.
    fn sample(&self, u: f64, v: f64) -> Option<f64> {
        let lo = BORDER as f64;
        let hi_u = self.w.saturating_sub(BORDER + 1) as f64;
        let hi_v = self.h.saturating_sub(BORDER + 1) as f64;
        if !(u >= lo && v >= lo && u < hi_u && v < hi_v) {
            return None;
        }
        let (iu, iv) = (u as usize, v as usize);
        let (fu, fv) = (u - iu as f64, v - iv as f64);
        let top = self.at(iu, iv) * (1.0 - fu) + self.at(iu + 1, iv) * fu;
        let bottom = self.at(iu, iv + 1) * (1.0 - fu) + self.at(iu + 1, iv + 1) * fu;
        Some(top * (1.0 - fv) + bottom * fv)
    }
}

/// What the pixels say about a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The overlap matches: the link is used.
    Confirmed,
    /// The overlap does not match: the link is false and dropped.
    Rejected,
    /// The overlap is too small or blank to tell: the link is not used,
    /// and the user is warned.
    Unreliable,
}

/// Measurements of one link.
#[derive(Clone, Copy, Debug)]
pub struct Check {
    pub ncc: f64,
    /// Overlapping pixels of the 1/8 copies.
    pub overlap: usize,
    /// Standard deviation of each scan inside the overlap, grey levels.
    pub std_i: f64,
    pub std_j: f64,
    pub verdict: Verdict,
}

/// Compare tile `a` with tile `b` where `model` (full-size coordinates of
/// `a` to those of `b`) puts them on top of each other.
pub fn check(a: &Thumb, b: &Thumb, model: &Rigid) -> Check {
    // Pixel x of a copy covers full-size pixels SCALE·x … SCALE·x + SCALE − 1,
    // centred at SCALE·x + c with c = (SCALE − 1) / 2. So a copy pixel
    // maps to u = R·(x, y) + (R·(c, c) + t − (c, c)) / SCALE.
    let m = model.affine();
    let c = (SCALE - 1.0) / 2.0;
    let ox = (m[0][0] * c + m[0][1] * c + m[0][2] - c) / SCALE;
    let oy = (m[1][0] * c + m[1][1] * c + m[1][2] - c) / SCALE;
    let (mut n, mut sa, mut sb, mut saa, mut sbb, mut sab) = (0usize, 0.0, 0.0, 0.0, 0.0, 0.0);
    for y in BORDER..a.h.saturating_sub(BORDER) {
        for x in BORDER..a.w.saturating_sub(BORDER) {
            let (xf, yf) = (x as f64, y as f64);
            let u = m[0][0] * xf + m[0][1] * yf + ox;
            let v = m[1][0] * xf + m[1][1] * yf + oy;
            let Some(q) = b.sample(u, v) else { continue };
            let r = a.at(x, y);
            n += 1;
            sa += r;
            sb += q;
            saa += r * r;
            sbb += q * q;
            sab += r * q;
        }
    }
    let nf = n.max(1) as f64;
    let var_a = (saa - sa * sa / nf).max(0.0) / nf;
    let var_b = (sbb - sb * sb / nf).max(0.0) / nf;
    let cov = (sab - sa * sb / nf) / nf;
    let ncc = cov / (var_a * var_b).sqrt().max(1e-9);
    let (std_i, std_j) = (var_a.sqrt(), var_b.sqrt());
    let verdict = if n < MIN_OVERLAP_PX || std_i < MIN_STD || std_j < MIN_STD {
        Verdict::Unreliable
    } else if ncc >= MIN_NCC {
        Verdict::Confirmed
    } else {
        Verdict::Rejected
    };
    Check {
        ncc,
        overlap: n,
        std_i,
        std_j,
        verdict,
    }
}

/// Check every edge; returns them with their measurements, in order.
pub fn check_edges(thumbs: &[Thumb], edges: Vec<Edge>) -> Vec<(Edge, Check)> {
    use rayon::prelude::*;
    edges
        .into_par_iter()
        .map(|e| {
            let c = check(&thumbs[e.i], &thumbs[e.j], &e.model);
            (e, c)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thumb(w: usize, h: usize, f: impl Fn(usize, usize) -> u8) -> Thumb {
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                px.push(f(x, y));
            }
        }
        Thumb { w, h, px }
    }

    /// Deterministic pseudo-random texture.
    fn texture(x: usize, y: usize) -> u8 {
        let h = (x as u32).wrapping_mul(73_856_093) ^ (y as u32).wrapping_mul(19_349_663);
        (h.wrapping_mul(2_654_435_761) >> 24) as u8
    }

    #[test]
    fn true_false_and_blank_links() {
        // b is a shifted by 40 copy pixels (320 full-size pixels).
        let a = thumb(100, 80, texture);
        let b = thumb(100, 80, |x, y| texture(x + 40, y));
        let good = Rigid::from_angle(0.0, -320.0, 0.0);
        let c = check(&a, &b, &good);
        assert_eq!(c.verdict, Verdict::Confirmed, "{c:?}");
        assert!(c.ncc > 0.99);

        let wrong = Rigid::from_angle(0.0, -160.0, 48.0);
        assert_eq!(check(&a, &b, &wrong).verdict, Verdict::Rejected);

        // Blank paper with slight noise: neither confirmed nor rejected.
        let paper = |x: usize, y: usize| 240 + texture(x, y) / 128;
        let (pa, pb) = (
            thumb(100, 80, paper),
            thumb(100, 80, |x, y| paper(x + 7, y)),
        );
        assert_eq!(check(&pa, &pb, &good).verdict, Verdict::Unreliable);

        // No overlap at all.
        let apart = Rigid::from_angle(0.0, -5000.0, 0.0);
        assert_eq!(check(&a, &b, &apart).verdict, Verdict::Unreliable);

        // Tiny and empty copies.
        let tiny = thumb(2, 2, texture);
        let empty = thumb(0, 0, texture);
        assert_eq!(check(&tiny, &a, &good).verdict, Verdict::Unreliable);
        assert_eq!(check(&a, &empty, &good).verdict, Verdict::Unreliable);
        let small = Mat::new_rows_cols_with_default(
            5,
            40,
            opencv::core::CV_8UC1,
            opencv::core::Scalar::all(9.0),
        )
        .unwrap();
        assert!(Thumb::new(&small).unwrap().px.is_empty());
    }

    #[test]
    fn rotated_links() {
        // b is a turned by 90°: b(x, y) = a(w − 1 − y, x), so a pixel
        // (X, Y) of a lands at (Y, W − 1 − X) in b, at either scale.
        let (w, h) = (60usize, 40usize);
        let a = thumb(w, h, texture);
        let b = thumb(h, w, |x, y| texture(w - 1 - y, x));
        let w8 = (w as f64) * SCALE;
        let model = Rigid {
            r: crate::geometry::rotation(-std::f64::consts::FRAC_PI_2),
            t: nalgebra::Vector2::new(0.0, w8 - 1.0),
        };
        let c = check(&a, &b, &model);
        assert_eq!(c.verdict, Verdict::Confirmed, "{c:?}");
        assert!(c.ncc > 0.99, "{c:?}");
    }
}
