//! Ш-2: the integer matching kernel of `flatstitch-simd` must find the
//! same two nearest neighbours as OpenCV's `BFMatcher` (NORM_L2, k = 2),
//! in its AVX2, SSE2 and portable versions, on random descriptors with
//! ties and duplicates and on real SIFT descriptors of the fixtures.

use std::path::Path;

use opencv::core::{self, DMatch, KeyPoint, Mat, Vector, CV_32F, CV_8U};
use opencv::features::{BFMatcher, SIFT};
use opencv::prelude::*;
use opencv::{imgcodecs, imgproc};

use flatstitch_simd::{knn2_avx2, knn2_scalar, knn2_sse2, Knn2};

const DIM: usize = 128;

/// `(best, best distance, second, second distance)` from BFMatcher, with
/// the descriptors given as f32, as the program gave them before Ш-2.
fn bf_knn2(query: &[u8], train: &[u8]) -> Vec<(u32, f32, u32, f32)> {
    let f = |v: &[u8]| -> Mat {
        let data: Vec<f32> = v.iter().map(|&b| f32::from(b)).collect();
        Mat::new_rows_cols_with_data((v.len() / DIM) as i32, DIM as i32, &data)
            .unwrap()
            .try_clone()
            .unwrap()
    };
    let (q, t) = (f(query), f(train));
    let mut knn = Vector::<Vector<DMatch>>::new();
    BFMatcher::new(core::NORM_L2, false)
        .unwrap()
        .knn_train_match(&q, &t, &mut knn, 2, &core::no_array(), false)
        .unwrap();
    knn.iter()
        .map(|m| {
            let a = m.get(0).unwrap();
            let (si, sd) = m
                .get(1)
                .map(|b| (b.train_idx as u32, b.distance))
                .unwrap_or((u32::MAX, f32::MAX));
            (a.train_idx as u32, a.distance, si, sd)
        })
        .collect()
}

fn ours(k: &[Knn2]) -> Vec<(u32, f32, u32, f32)> {
    k.iter()
        .map(|k| (k.best, k.best_dist, k.second, k.second_dist))
        .collect()
}

fn check(name: &str, query: &[u8], train: &[u8]) {
    let want = bf_knn2(query, train);
    let scalar = ours(&knn2_scalar(query, train, DIM));
    let diff = |got: &[(u32, f32, u32, f32)]| {
        got.iter()
            .zip(&want)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(i, (a, b))| format!("query {i}: ours {a:?}, BFMatcher {b:?}"))
            .take(5)
            .collect::<Vec<_>>()
    };
    assert_eq!(scalar.len(), want.len());
    let d = diff(&scalar);
    assert!(d.is_empty(), "{name}, portable: {d:#?}");
    for (version, k) in [
        ("AVX2", knn2_avx2(query, train, DIM)),
        ("SSE2", knn2_sse2(query, train, DIM)),
    ] {
        match k {
            Some(k) => {
                let d = diff(&ours(&k));
                assert!(d.is_empty(), "{name}, {version}: {d:#?}");
            }
            None => eprintln!("{name}: no {version} on this processor"),
        }
    }
}

struct Lcg(u64);
impl Lcg {
    fn byte(&mut self) -> u8 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 56) as u8
    }
}

#[test]
fn random_descriptors_with_ties() {
    let mut r = Lcg(42);
    for levels in [2u8, 4, 255] {
        let mut train: Vec<u8> = (0..1000 * DIM).map(|_| r.byte() % levels).collect();
        // Exact duplicates, at the start and at the end of a block.
        let dup = train[..DIM * 3].to_vec();
        train.extend_from_slice(&dup);
        train[255 * DIM..256 * DIM].copy_from_slice(&dup[..DIM]);
        let mut query: Vec<u8> = (0..400 * DIM).map(|_| r.byte() % levels).collect();
        query[..DIM].copy_from_slice(&dup[..DIM]);
        check(&format!("random, {levels} levels"), &query, &train);
    }
}

/// Descriptors far apart, where neighbouring integer squares round to
/// the same f32 root and only the OpenCV tie rule gives the same answer.
#[test]
fn random_descriptors_far_apart() {
    let mut r = Lcg(7);
    let train: Vec<u8> = (0..600 * DIM)
        .map(|_| {
            if r.byte() < 128 {
                255 - r.byte() % 4
            } else {
                r.byte() % 4
            }
        })
        .collect();
    let query: Vec<u8> = (0..300 * DIM).map(|_| r.byte() % 4).collect();
    check("far apart", &query, &train);
}

/// A descriptor whose squared length is exactly `n`, by greedy squares.
fn with_square(mut n: u32) -> Vec<u8> {
    let mut v = vec![0u8; DIM];
    for x in v.iter_mut() {
        let r = (f64::from(n).sqrt() as u32).min(255);
        *x = r as u8;
        n -= r * r;
    }
    assert_eq!(n, 0, "no 128 squares sum to it");
    v
}

/// Two train descriptors whose squared distances to the query differ by
/// one but round to the same f32 root: BFMatcher keeps the earlier one as
/// nearest, though the later one is nearer in integers.
#[test]
fn neighbouring_squares_with_one_root() {
    let n = (4_200_000u32..)
        .find(|&n| (n as f32).sqrt() == ((n + 1) as f32).sqrt())
        .unwrap();
    let query = vec![0u8; DIM];
    let mut train = with_square(n + 1);
    train.extend(with_square(n));
    let want = bf_knn2(&query, &train);
    assert_eq!(want[0].0, 0, "BFMatcher keeps the earlier one: {want:?}");
    check("neighbouring squares", &query, &train);
}

fn fixture(name: &str) -> Option<Mat> {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/grid4_rgb8")
        .join(name);
    if !p.exists() {
        eprintln!("skipped: run tests/tools/gen_fixtures.py first");
        return None;
    }
    let img = imgcodecs::imread(p.to_str()?, imgcodecs::IMREAD_GRAYSCALE).ok()?;
    let mut g = Mat::default();
    imgproc::resize(
        &img,
        &mut g,
        core::Size::new(0, 0),
        1.0,
        1.0,
        imgproc::INTER_AREA,
    )
    .ok()?;
    Some(g)
}

fn sift(gray: &Mat, depth: i32) -> Mat {
    let mut s = SIFT::create_with_descriptor_type(2000, 3, 0.04, 10.0, 1.6, depth, false).unwrap();
    let mut kps = Vector::<KeyPoint>::new();
    let mut d = Mat::default();
    s.detect_and_compute(gray, &core::no_array(), &mut kps, &mut d, false)
        .unwrap();
    d
}

/// SIFT gives whole numbers 0…255 even as f32, and the same ones when
/// asked for bytes: storing them as u8 loses nothing.
#[test]
fn sift_descriptors_are_bytes() {
    let Some(g) = fixture("tile_00.png") else {
        return;
    };
    let f = sift(&g, CV_32F);
    let b = sift(&g, CV_8U);
    let f = f.data_typed::<f32>().unwrap();
    let b = b.data_typed::<u8>().unwrap();
    assert!(f.len() > 100 * DIM);
    assert_eq!(f.len(), b.len());
    for (x, y) in f.iter().zip(b) {
        assert_eq!(*x, f32::from(*y));
    }
}

#[test]
fn real_sift_descriptors() {
    let (Some(a), Some(b)) = (fixture("tile_00.png"), fixture("tile_01.png")) else {
        return;
    };
    let (a, b) = (sift(&a, CV_8U), sift(&b, CV_8U));
    let (a, b) = (a.data_typed::<u8>().unwrap(), b.data_typed::<u8>().unwrap());
    check("tile_00 against tile_01", a, b);
    check("tile_01 against tile_00", b, a);
    check("tile_00 against itself", a, a);
}
