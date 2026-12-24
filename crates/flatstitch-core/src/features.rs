//! Feature detection and matching (port of `features.py`). Matches only
//! supply correspondences; the model fitted to them is rigid. SIFT
//! descriptors are matched by the integer kernel of `flatstitch-simd`
//! (Ш-2), which finds exactly what OpenCV's `BFMatcher` finds.

use std::str::FromStr;

use opencv::core::{self, DMatch, KeyPoint, Mat, Vector, CV_8U};
use opencv::features::{BFMatcher, ORB_ScoreType, ORB, SIFT};
use opencv::prelude::*;

use crate::cv_threads;
use crate::error::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Detector {
    /// More accurate; the default.
    #[default]
    Sift,
    /// Faster, binary descriptors.
    Orb,
}

impl Detector {
    pub fn name(self) -> &'static str {
        match self {
            Detector::Sift => "sift",
            Detector::Orb => "orb",
        }
    }
}

impl FromStr for Detector {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "sift" => Ok(Detector::Sift),
            "orb" => Ok(Detector::Orb),
            other => Err(other.to_string()),
        }
    }
}

/// Descriptors held as plain Rust data, so features can be shared between
/// threads and dropped independently of OpenCV objects.
#[derive(Clone, Debug, Default)]
pub enum Descriptors {
    #[default]
    Empty,
    /// SIFT: whole numbers 0…255, compared by Euclidean distance. OpenCV
    /// gives the same values as `f32`; bytes lose nothing (Ш-2).
    Sift { cols: usize, data: Vec<u8> },
    /// ORB: bit strings, compared by Hamming distance.
    Binary { cols: usize, data: Vec<u8> },
}

impl Descriptors {
    pub fn rows(&self) -> usize {
        match self {
            Descriptors::Empty => 0,
            Descriptors::Sift { cols, data } | Descriptors::Binary { cols, data } => {
                data.len() / cols.max(&1)
            }
        }
    }

    fn from_mat(m: &Mat, detector: Detector) -> Result<Self> {
        if m.empty() || m.rows() == 0 {
            return Ok(Descriptors::Empty);
        }
        let cols = m.cols() as usize;
        let data = if m.depth() == CV_8U {
            m.data_typed::<u8>()?.to_vec()
        } else {
            let mut b = Mat::default();
            m.convert_to(&mut b, CV_8U, 1.0, 0.0)?;
            b.data_typed::<u8>()?.to_vec()
        };
        Ok(match detector {
            Detector::Sift => Descriptors::Sift { cols, data },
            Detector::Orb => Descriptors::Binary { cols, data },
        })
    }
}

/// Keypoint positions and their descriptors for one tile.
#[derive(Clone, Debug)]
pub struct Features {
    /// Positions in the working copy the features were found on.
    pub points: Vec<[f32; 2]>,
    /// Detector response of each feature: larger is stronger (Ш-3).
    pub strength: Vec<f32>,
    pub descriptors: Descriptors,
    /// Size of the full tile over size of the working copy, per axis
    /// (Ш-1): `[1, 1]` when detection ran at full size.
    pub scale: [f64; 2],
}

impl Default for Features {
    fn default() -> Self {
        Features {
            points: Vec::new(),
            strength: Vec::new(),
            descriptors: Descriptors::Empty,
            scale: [1.0, 1.0],
        }
    }
}

impl Features {
    /// Indices of the `n` strongest features, strongest first; equal
    /// ones keep the detector's order.
    pub fn strongest(&self, n: usize) -> Vec<usize> {
        let mut idx: Vec<usize> = (0..self.points.len()).collect();
        idx.sort_by(|&a, &b| {
            let s = |k: usize| self.strength.get(k).copied().unwrap_or(0.0);
            s(b).total_cmp(&s(a))
        });
        idx.truncate(n);
        idx
    }

    /// Keypoint `k` in full-size tile coordinates. Pixel x of a copy
    /// reduced s times covers full-size pixels s·x … s·x + s − 1, so its
    /// centre is (x + 0.5)·s − 0.5 (Я-2); plain x·s would shift a turned
    /// tile by about s − 1 pixels.
    pub fn full_size(&self, k: usize) -> [f64; 2] {
        let q = self.points[k];
        let f = |v: f32, s: f64| (f64::from(v) + 0.5) * s - 0.5;
        [f(q[0], self.scale[0]), f(q[1], self.scale[1])]
    }
}

/// Detect and describe features on an 8-bit grayscale image. The result
/// has scale `[1, 1]`: the caller sets it when `gray` is a reduced copy.
pub fn detect(gray: &Mat, detector: Detector, max_features: usize) -> Result<Features> {
    let n = i32::try_from(max_features).unwrap_or(i32::MAX);
    let mut kps = Vector::<KeyPoint>::new();
    let mut desc = Mat::default();
    let pool = cv_threads::in_use();
    match detector {
        Detector::Sift => {
            let mut d = SIFT::create_with_descriptor_type(n, 3, 0.04, 10.0, 1.6, CV_8U, false)?;
            d.detect_and_compute(gray, &core::no_array(), &mut kps, &mut desc, false)?;
        }
        Detector::Orb => {
            let mut d = ORB::create(n, 1.2, 8, 31, 0, 2, ORB_ScoreType::HARRIS_SCORE, 31, 20)?;
            d.detect_and_compute(gray, &core::no_array(), &mut kps, &mut desc, false)?;
        }
    }
    drop(pool);
    // SIFT's pyramid starts from a copy enlarged twice by bilinear
    // resizing, which maps enlarged pixel x' to x'/2 − 0.25, while OpenCV
    // returns x'/2: keypoints come out 0.25 px right of and below where
    // they are (Я-2). Correcting it here keeps the same features;
    // enable_precise_upscale also removes the shift but changes the
    // features, and made s12 and s30n less accurate (0.038 → 0.047 and
    // 0.042 → 0.065 px).
    let shift = match detector {
        Detector::Sift => 0.25,
        Detector::Orb => 0.0,
    };
    let points = kps
        .iter()
        .map(|k| {
            let p = k.pt();
            [p.x - shift, p.y - shift]
        })
        .collect();
    let strength = kps.iter().map(|k| k.response()).collect();
    Ok(Features {
        points,
        strength,
        descriptors: Descriptors::from_mat(&desc, detector)?,
        scale: [1.0, 1.0],
    })
}

/// kNN (k = 2) brute-force matching with Lowe's ratio test. Returns
/// `(query index in a, train index in b)` pairs in query order.
pub fn match_descriptors(
    a: &Descriptors,
    b: &Descriptors,
    _detector: Detector,
    ratio: f64,
) -> Result<Vec<(usize, usize)>> {
    if a.rows() < 2 || b.rows() < 2 {
        return Ok(Vec::new());
    }
    // Python compares in double precision.
    let passes = |best: f32, second: f32| f64::from(best) < ratio * f64::from(second);
    match (a, b) {
        (Descriptors::Sift { cols: ca, data: da }, Descriptors::Sift { cols: cb, data: db })
            if ca == cb =>
        {
            Ok(flatstitch_simd::knn2(da, db, *ca)
                .into_iter()
                .enumerate()
                .filter(|(_, k)| k.second != u32::MAX && passes(k.best_dist, k.second_dist))
                .map(|(i, k)| (i, k.best as usize))
                .collect())
        }
        (
            Descriptors::Binary { cols: ca, data: da },
            Descriptors::Binary { cols: cb, data: db },
        ) => {
            let qa = Mat::new_rows_cols_with_data((da.len() / ca) as i32, *ca as i32, da)?;
            let tb = Mat::new_rows_cols_with_data((db.len() / cb) as i32, *cb as i32, db)?;
            let mut knn = Vector::<Vector<DMatch>>::new();
            let _pool = cv_threads::in_use();
            BFMatcher::new(core::NORM_HAMMING, false)?.knn_train_match(
                &qa,
                &tb,
                &mut knn,
                2,
                &core::no_array(),
                false,
            )?;
            let mut good = Vec::new();
            for pair in knn.iter() {
                if pair.len() != 2 {
                    continue;
                }
                let m = pair.get(0)?;
                let n = pair.get(1)?;
                if passes(m.distance, n.distance) {
                    good.push((m.query_idx as usize, m.train_idx as usize));
                }
            }
            Ok(good)
        }
        _ => Ok(Vec::new()),
    }
}
