//! Feature detection and matching (port of `features.py`). Matches only
//! supply correspondences; the model fitted to them is rigid.

use std::str::FromStr;

use opencv::core::{self, DMatch, KeyPoint, Mat, Vector, CV_32F, CV_8U};
use opencv::features::{BFMatcher, ORB_ScoreType, ORB, SIFT};
use opencv::prelude::*;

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
    Float {
        cols: usize,
        data: Vec<f32>,
    },
    Binary {
        cols: usize,
        data: Vec<u8>,
    },
}

impl Descriptors {
    pub fn rows(&self) -> usize {
        match self {
            Descriptors::Empty => 0,
            Descriptors::Float { cols, data } => data.len() / cols.max(&1),
            Descriptors::Binary { cols, data } => data.len() / cols.max(&1),
        }
    }

    fn from_mat(m: &Mat) -> Result<Self> {
        if m.empty() || m.rows() == 0 {
            return Ok(Descriptors::Empty);
        }
        let cols = m.cols() as usize;
        Ok(match m.depth() {
            CV_32F => Descriptors::Float {
                cols,
                data: m.data_typed::<f32>()?.to_vec(),
            },
            CV_8U => Descriptors::Binary {
                cols,
                data: m.data_typed::<u8>()?.to_vec(),
            },
            _ => {
                let mut f = Mat::default();
                m.convert_to(&mut f, CV_32F, 1.0, 0.0)?;
                Descriptors::Float {
                    cols,
                    data: f.data_typed::<f32>()?.to_vec(),
                }
            }
        })
    }
}

/// Keypoint positions and their descriptors for one tile.
#[derive(Clone, Debug)]
pub struct Features {
    /// Positions in the working copy the features were found on.
    pub points: Vec<[f32; 2]>,
    pub descriptors: Descriptors,
    /// Size of the full tile over size of the working copy, per axis
    /// (Ш-1): `[1, 1]` when detection ran at full size.
    pub scale: [f64; 2],
}

impl Default for Features {
    fn default() -> Self {
        Features {
            points: Vec::new(),
            descriptors: Descriptors::Empty,
            scale: [1.0, 1.0],
        }
    }
}

impl Features {
    /// Keypoint `k` in full-size tile coordinates.
    pub fn full_size(&self, k: usize) -> [f64; 2] {
        let q = self.points[k];
        [
            f64::from(q[0]) * self.scale[0],
            f64::from(q[1]) * self.scale[1],
        ]
    }
}

/// Detect and describe features on an 8-bit grayscale image. The result
/// has scale `[1, 1]`: the caller sets it when `gray` is a reduced copy.
pub fn detect(gray: &Mat, detector: Detector, max_features: usize) -> Result<Features> {
    let n = i32::try_from(max_features).unwrap_or(i32::MAX);
    let mut kps = Vector::<KeyPoint>::new();
    let mut desc = Mat::default();
    match detector {
        Detector::Sift => {
            let mut d = SIFT::create(n, 3, 0.04, 10.0, 1.6, false)?;
            d.detect_and_compute(gray, &core::no_array(), &mut kps, &mut desc, false)?;
        }
        Detector::Orb => {
            let mut d = ORB::create(n, 1.2, 8, 31, 0, 2, ORB_ScoreType::HARRIS_SCORE, 31, 20)?;
            d.detect_and_compute(gray, &core::no_array(), &mut kps, &mut desc, false)?;
        }
    }
    let points = kps
        .iter()
        .map(|k| {
            let p = k.pt();
            [p.x, p.y]
        })
        .collect();
    Ok(Features {
        points,
        descriptors: Descriptors::from_mat(&desc)?,
        scale: [1.0, 1.0],
    })
}

/// kNN (k = 2) brute-force matching with Lowe's ratio test. Returns
/// `(query index in a, train index in b)` pairs in OpenCV's order.
pub fn match_descriptors(
    a: &Descriptors,
    b: &Descriptors,
    detector: Detector,
    ratio: f64,
) -> Result<Vec<(usize, usize)>> {
    if a.rows() < 2 || b.rows() < 2 {
        return Ok(Vec::new());
    }
    let mut knn = Vector::<Vector<DMatch>>::new();
    let norm = match detector {
        Detector::Orb => core::NORM_HAMMING,
        Detector::Sift => core::NORM_L2,
    };
    let matcher = BFMatcher::new(norm, false)?;
    match (a, b) {
        (Descriptors::Float { cols: ca, data: da }, Descriptors::Float { cols: cb, data: db }) => {
            let qa = Mat::new_rows_cols_with_data((da.len() / ca) as i32, *ca as i32, da)?;
            let tb = Mat::new_rows_cols_with_data((db.len() / cb) as i32, *cb as i32, db)?;
            matcher.knn_train_match(&qa, &tb, &mut knn, 2, &core::no_array(), false)?;
        }
        (
            Descriptors::Binary { cols: ca, data: da },
            Descriptors::Binary { cols: cb, data: db },
        ) => {
            let qa = Mat::new_rows_cols_with_data((da.len() / ca) as i32, *ca as i32, da)?;
            let tb = Mat::new_rows_cols_with_data((db.len() / cb) as i32, *cb as i32, db)?;
            matcher.knn_train_match(&qa, &tb, &mut knn, 2, &core::no_array(), false)?;
        }
        _ => return Ok(Vec::new()),
    }
    let mut good = Vec::new();
    for pair in knn.iter() {
        if pair.len() != 2 {
            continue;
        }
        let m = pair.get(0)?;
        let n = pair.get(1)?;
        // Python compares in double precision.
        if f64::from(m.distance) < ratio * f64::from(n.distance) {
            good.push((m.query_idx as usize, m.train_idx as usize));
        }
    }
    Ok(good)
}
