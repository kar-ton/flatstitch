//! Canvas layout: size, per-tile affine matrices and bounding boxes.

use crate::geometry::{Point, Rigid};
use crate::graph::Poses;

/// Width x height of a tile or canvas in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub w: usize,
    pub h: usize,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub size: Size,
    /// Shift applied so every canvas coordinate is >= 0.
    pub offset: Point,
    /// Per tile (same indexing as the poses): local pixel -> canvas pixel.
    pub affine: std::collections::BTreeMap<usize, Rigid>,
}

fn corners(s: Size) -> [Point; 4] {
    let (w, h) = (s.w as f64, s.h as f64);
    [
        Point::new(0.0, 0.0),
        Point::new(w, 0.0),
        Point::new(w, h),
        Point::new(0.0, h),
    ]
}

/// Canvas covering every posed tile (`shapes[k]` is tile k's size).
pub fn compute_canvas(shapes: &[Size], poses: &Poses) -> Layout {
    let (mut min, mut max) = (
        Point::repeat(f64::INFINITY),
        Point::repeat(f64::NEG_INFINITY),
    );
    for (&k, pose) in poses {
        for c in corners(shapes[k]) {
            let p = pose.apply(&c);
            min = min.inf(&p);
            max = max.sup(&p);
        }
    }
    let offset = -min;
    let size = Size {
        w: (max.x - min.x).ceil() as usize + 1,
        h: (max.y - min.y).ceil() as usize + 1,
    };
    let affine = poses
        .iter()
        .map(|(&k, p)| {
            (
                k,
                Rigid {
                    r: p.r,
                    t: p.t + offset,
                },
            )
        })
        .collect();
    Layout {
        size,
        offset,
        affine,
    }
}

/// Canvas bounding box `(x0, y0, x1, y1)` (x1/y1 exclusive) that a tile
/// of size `shape` covers once mapped by `affine`, clipped to the canvas.
pub fn tile_bbox(shape: Size, affine: &Rigid, canvas: Size) -> (usize, usize, usize, usize) {
    let (mut min, mut max) = (
        Point::repeat(f64::INFINITY),
        Point::repeat(f64::NEG_INFINITY),
    );
    for c in corners(shape) {
        let p = affine.apply(&c);
        min = min.inf(&p);
        max = max.sup(&p);
    }
    let clamp = |v: f64, hi: usize| v.max(0.0).min(hi as f64) as usize;
    (
        clamp(min.x.floor(), canvas.w),
        clamp(min.y.floor(), canvas.h),
        clamp(max.x.ceil(), canvas.w),
        clamp(max.y.ceil(), canvas.h),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_side_by_side_tiles() {
        let shapes = [Size { w: 100, h: 50 }, Size { w: 100, h: 50 }];
        let poses: Poses = [
            (0, Rigid::identity()),
            (1, Rigid::from_angle(0.0, 80.0, -10.0)),
        ]
        .into();
        let l = compute_canvas(&shapes, &poses);
        assert_eq!(l.size, Size { w: 181, h: 61 });
        assert_eq!(l.offset, Point::new(0.0, 10.0));
        assert_eq!(
            tile_bbox(shapes[1], &l.affine[&1], l.size),
            (80, 0, 180, 50)
        );
    }
}
