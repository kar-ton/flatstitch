//! Output auto-orientation (port of `snap_output_orientation`).
//!
//! The layout inherits the reference tile's orientation; if that tile was
//! the one placed sideways on the glass, the whole sheet comes out
//! sideways. Most sheets are placed upright, so the majority quarter-turn
//! among the tiles is taken as the document's true orientation and the
//! whole layout is rotated by a common multiple of 90 degrees. Ties go to
//! 0 (leave the layout untouched); only exact quarter turns are applied,
//! so this adds no resampling at all.

use crate::geometry::{rotation, Rigid};
use crate::graph::Poses;

/// Returns the re-oriented poses and the applied angle in degrees
/// (0, 90, 180 or 270; 0 means nothing changed).
pub fn snap_output_orientation(poses: &Poses, group: &[usize]) -> (Poses, u32) {
    if group.is_empty() {
        return (poses.clone(), 0);
    }
    let mut counts = [0usize; 4];
    for idx in group {
        let Some(p) = poses.get(idx) else { continue };
        let q = (p.theta().to_degrees() / 90.0).round_ties_even() as i64;
        counts[q.rem_euclid(4) as usize] += 1;
    }
    // Majority wins; on equal counts 0 wins, otherwise the first in
    // 0/90/180/270 order (same as Python's max over the dict).
    let key = |q: usize| (counts[q], q == 0);
    let mut best = 0;
    for q in 1..4 {
        if key(q) > key(best) {
            best = q;
        }
    }
    if best == 0 {
        return (poses.clone(), 0);
    }
    let fix = Rigid {
        r: rotation(-((best * 90) as f64).to_radians()),
        t: nalgebra::Vector2::zeros(),
    };
    let out = poses.iter().map(|(&k, p)| (k, p.then(&fix))).collect();
    (out, (360 - best as u32 * 90) % 360)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    fn poses(angles: &[f64]) -> Poses {
        angles
            .iter()
            .enumerate()
            .map(|(k, &a)| (k, Rigid::from_angle(a, k as f64 * 10.0, 0.0)))
            .collect()
    }

    #[test]
    fn all_upright_is_untouched() {
        let p = poses(&[0.0, 0.01, -0.02]);
        let (out, deg) = snap_output_orientation(&p, &[0, 1, 2]);
        assert_eq!(deg, 0);
        assert_eq!(out, p);
    }

    #[test]
    fn sideways_reference_is_corrected() {
        // Reference (identity) is the odd one out: others sit at -90 deg
        // relative to it, so the canvas must turn by +90 (Python: 90).
        let p = poses(&[0.0, -FRAC_PI_2 + 0.01, -FRAC_PI_2, -FRAC_PI_2 - 0.004]);
        let (out, deg) = snap_output_orientation(&p, &[0, 1, 2, 3]);
        assert_eq!(deg, 90);
        assert!((out[&1].theta()).abs() < 0.02);
        assert!((out[&0].theta() - FRAC_PI_2).abs() < 1e-12);
    }

    #[test]
    fn tie_prefers_zero() {
        let p = poses(&[0.0, FRAC_PI_2]);
        assert_eq!(snap_output_orientation(&p, &[0, 1]).1, 0);
    }
}
