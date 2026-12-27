//! Ш-8: what the window relies on. The result's preview comes from the
//! bands being written; features found ahead are used, and the file is
//! the same as without them. The step counters are process-wide, so the tests
//! here that read them take turns. Skipped without tests/fixtures.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use flatstitch_core::features::Detector;
use flatstitch_core::pipeline::register;
use flatstitch_core::preview::{preview_rgb8, Rgb8};
use flatstitch_core::timings::{self, Step};
use flatstitch_core::{
    search_ahead, stitch, stitch_with, Background, Downscale, NoObserver, Observer, Scans,
    StitchError, StitchOptions,
};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    timings::enable();
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

fn decoded() -> u64 {
    calls(Step::Decode)
}

fn calls(step: Step) -> u64 {
    timings::snapshot()[step as usize].1
}

fn fixture(set: &str) -> Option<Vec<PathBuf>> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(set);
    let mut v: Vec<PathBuf> = std::fs::read_dir(&d)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    v.sort();
    if v.is_empty() {
        eprintln!("skipped: run tests/tools/gen_fixtures.py first");
        return None;
    }
    Some(v)
}

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("flatstitch-scans-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    d
}

const SIZE: (usize, usize) = (520, 380);

/// Wants a preview of the first group and keeps what it gets.
#[derive(Default)]
struct Previews(Mutex<Vec<(PathBuf, bool, Rgb8)>>);

impl Observer for Previews {
    fn preview_size(&self, group: usize) -> Option<(usize, usize)> {
        (group == 0).then_some(SIZE)
    }
    fn preview(&self, path: &Path, img: Rgb8) {
        let there = path.exists();
        self.0.lock().unwrap().push((path.to_owned(), there, img));
    }
}

/// The preview made of the bands is what reading the file gives, comes
/// when the file is complete, and needs no decoding.
#[test]
fn result_preview_comes_from_the_bands() {
    let _alone = alone();
    let dir = temp_dir("preview");
    for set in ["grid4_rgb8", "disconnected"] {
        let Some(inputs) = fixture(set) else { return };
        for background in [Background::Transparent, Background::Black] {
            let out = dir.join(format!("{set}-{}.tiff", background.name()));
            let p = StitchOptions {
                background,
                ..StitchOptions::default()
            };
            let obs = Previews::default();
            let written = stitch(&inputs, &out, &p, &obs).unwrap();
            let got = obs.0.into_inner().unwrap();
            assert_eq!(got.len(), 1, "{set}");
            let (path, there, img) = &got[0];
            assert_eq!(path, &written[0]);
            assert!(there, "the preview came before the file");
            let read = preview_rgb8(path, SIZE.0, SIZE.1).unwrap();
            assert_eq!((img.width, img.height), (read.width, read.height));
            let worst = img
                .data
                .iter()
                .zip(&read.data)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(worst <= Some(1), "{set}: {worst:?}");
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Reading an image for a preview counts as a decoding too: otherwise
/// the counts below would prove nothing.
#[test]
fn every_decoding_is_counted() {
    let _alone = alone();
    let Some(inputs) = fixture("grid4_rgb8") else {
        return;
    };
    let before = decoded();
    preview_rgb8(&inputs[0], 128, 96).unwrap();
    assert_eq!(decoded() - before, 1);
}

/// What a stitch that knows nothing in advance writes.
fn plain(dir: &Path, inputs: &[PathBuf], p: &StitchOptions) -> Vec<Vec<u8>> {
    read(stitch(inputs, &dir.join("plain.tiff"), p, &NoObserver).unwrap())
}

fn read(written: Vec<PathBuf>) -> Vec<Vec<u8>> {
    let all = written.iter().map(|p| std::fs::read(p).unwrap()).collect();
    for p in written {
        std::fs::remove_file(p).unwrap();
    }
    all
}

/// A stitch with `scans`; the files, decodings and feature steps.
fn with_scans(
    dir: &Path,
    inputs: &[PathBuf],
    p: &StitchOptions,
    scans: &Arc<Scans>,
) -> (Vec<Vec<u8>>, u64, u64) {
    let (d, f) = (decoded(), calls(Step::Features));
    let w = stitch_with(inputs, &dir.join("ahead.tiff"), p, &NoObserver, scans).unwrap();
    (read(w), decoded() - d, calls(Step::Features) - f)
}

type Thumbs = Arc<Mutex<Vec<(PathBuf, Result<Rgb8, String>)>>>;

fn scans_with_thumbs() -> (Arc<Scans>, Thumbs) {
    let thumbs = Thumbs::default();
    let t = Arc::clone(&thumbs);
    let scans = Scans::with_thumbs((128, 96), move |p, r| {
        t.lock().unwrap().push((p.to_owned(), r));
    });
    (Arc::new(scans), thumbs)
}

/// One decoding of each scan gives its thumbnail, features and the
/// pixels to blend; the stitch after it neither decodes nor searches.
#[test]
fn one_decoding_per_scan() {
    let _alone = alone();
    let Some(inputs) = fixture("grid4_rgb8") else {
        return;
    };
    let dir = temp_dir("once");
    let n = inputs.len() as u64;
    // Both reduced and full-size searches.
    for downscale in [Downscale::Auto, Downscale::Factor(2.0)] {
        let p = StitchOptions {
            downscale,
            ..StitchOptions::default()
        };
        let want = plain(&dir, &inputs, &p);
        let (scans, thumbs) = scans_with_thumbs();
        let before = decoded();
        search_ahead(&inputs, &p, &scans, &NoObserver).unwrap();
        assert_eq!(decoded() - before, n);
        let got = std::mem::take(&mut *thumbs.lock().unwrap());
        assert_eq!(got.len(), inputs.len());
        for (path, img) in got {
            assert_eq!(img.unwrap(), preview_rgb8(&path, 128, 96).unwrap());
        }
        // Again: nothing left to do.
        let before = decoded();
        search_ahead(&inputs, &p, &scans, &NoObserver).unwrap();
        assert_eq!(decoded(), before);

        let (file, decodings, features) = with_scans(&dir, &inputs, &p, &scans);
        assert!(file == want, "{downscale:?}: another file");
        assert_eq!((decodings, features), (0, 0), "{downscale:?}");
        // The pixels are gone now, the features are not.
        let (file, decodings, features) = with_scans(&dir, &inputs, &p, &scans);
        assert!(file == want, "{downscale:?}: another file the second time");
        assert_eq!((decodings, features), (n, 0), "{downscale:?}");
        assert!(thumbs.lock().unwrap().is_empty());
    }
    std::fs::remove_dir_all(&dir).ok();
}

struct Until(Instant);
impl Observer for Until {
    fn is_cancelled(&self) -> bool {
        Instant::now() >= self.0
    }
}

/// "Stitch" pressed at any moment of the search ahead: the same file,
/// every scan decoded and searched once, every thumbnail delivered.
#[test]
fn stitch_during_the_search() {
    let _alone = alone();
    let Some(inputs) = fixture("grid4_rgb8") else {
        return;
    };
    let dir = temp_dir("during");
    let p = StitchOptions::default();
    let want = plain(&dir, &inputs, &p);
    let n = inputs.len() as u64;
    let mut stopped = 0;
    for ms in (0..200).step_by(8) {
        let (scans, thumbs) = scans_with_thumbs();
        let (d, f) = (decoded(), calls(Step::Features));
        let until = Until(Instant::now() + Duration::from_millis(ms));
        match search_ahead(&inputs, &p, &scans, &until) {
            Err(StitchError::Cancelled) => stopped += 1,
            r => r.unwrap(),
        }
        let (file, ..) = with_scans(&dir, &inputs, &p, &scans);
        assert!(file == want, "after {ms} ms: another file");
        // Small scans that the stitch decoded itself are not kept.
        assert!((n..=2 * n).contains(&(decoded() - d)), "after {ms} ms");
        assert_eq!(calls(Step::Features) - f, 2 * n, "after {ms} ms");
        assert_eq!(thumbs.lock().unwrap().len(), inputs.len(), "after {ms} ms");
    }
    assert!(stopped >= 3, "stopped only {stopped} times");
    std::fs::remove_dir_all(&dir).ok();
}

/// Options changed, a scan taken off the list, a file replaced: never a
/// stale result.
#[test]
fn stale_results_are_not_used() {
    let _alone = alone();
    let Some(fixtures) = fixture("grid4_rgb8") else {
        return;
    };
    let dir = temp_dir("stale");
    let inputs: Vec<PathBuf> = fixtures
        .iter()
        .map(|f| {
            let p = dir.join(f.file_name().unwrap());
            std::fs::copy(f, &p).unwrap();
            p
        })
        .collect();
    let with = |detector, downscale| StitchOptions {
        detector,
        downscale,
        ..StitchOptions::default()
    };
    let first = with(Detector::Sift, Downscale::Factor(2.0));
    let (scans, _) = scans_with_thumbs();
    search_ahead(&inputs, &first, &scans, &NoObserver).unwrap();
    for p in [
        with(Detector::Orb, Downscale::Factor(2.0)),
        with(Detector::Sift, Downscale::Factor(1.0)),
        with(Detector::Sift, Downscale::Factor(3.0)),
        first.clone(),
    ] {
        let want = plain(&dir, &inputs, &p);
        // Kept pixels are reused for the new working copies.
        let before = decoded();
        search_ahead(&inputs, &p, &scans, &NoObserver).unwrap();
        assert_eq!(decoded(), before, "{:?} {:?}", p.detector, p.downscale);
        assert!(with_scans(&dir, &inputs, &p, &scans).0 == want);
        // And without a search ahead in between.
        let q = with(p.detector, Downscale::Factor(1.5));
        let want = plain(&dir, &inputs, &q);
        assert!(with_scans(&dir, &inputs, &q, &scans).0 == want);
        scans.keep_only(&[]);
        search_ahead(&inputs, &p, &scans, &NoObserver).unwrap();
    }

    // Without the first scan the others are laid out differently.
    let fewer = &inputs[1..];
    let want = plain(&dir, fewer, &first);
    scans.keep_only(fewer);
    let (file, decodings, _) = with_scans(&dir, fewer, &first, &scans);
    assert!(file == want);
    assert_eq!(decodings, 0);

    // Two files swapped: same names, other pixels.
    search_ahead(&inputs, &first, &scans, &NoObserver).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    std::fs::copy(&fixtures[0], &inputs[3]).unwrap();
    std::fs::copy(&fixtures[3], &inputs[0]).unwrap();
    let want = plain(&dir, &inputs, &first);
    assert!(with_scans(&dir, &inputs, &first, &scans).0 == want);
    std::fs::remove_dir_all(&dir).ok();
}

/// Ш-1: features from the second, finer search belong to one stitch; the
/// next one must start from the same first search.
#[test]
fn finer_search_is_repeated() {
    let _alone = alone();
    let Some(inputs) = fixture("grid4_rgb8") else {
        return;
    };
    let dir = temp_dir("finer");
    let p = StitchOptions {
        downscale: Downscale::Factor(10.0),
        ..StitchOptions::default()
    };
    let reg = register(&inputs, &p, &NoObserver).unwrap();
    assert!(!reg.refined.is_empty(), "choose another factor");
    let want = plain(&dir, &inputs, &p);
    let (scans, _) = scans_with_thumbs();
    search_ahead(&inputs, &p, &scans, &NoObserver).unwrap();
    for _ in 0..2 {
        assert!(with_scans(&dir, &inputs, &p, &scans).0 == want);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Unreadable files are reported once and do not stop the others; what
/// does not fit the memory limit still gets a thumbnail, and only the
/// stitch complains.
#[test]
fn what_cannot_be_searched_ahead() {
    let _alone = alone();
    let Some(mut inputs) = fixture("grid4_rgb8") else {
        return;
    };
    let dir = temp_dir("cannot");
    let broken = dir.join("broken.png");
    std::fs::write(&broken, b"not a picture").unwrap();
    inputs.insert(1, broken.clone());
    let (scans, thumbs) = scans_with_thumbs();
    let p = StitchOptions::default();
    for _ in 0..2 {
        search_ahead(&inputs, &p, &scans, &NoObserver).unwrap();
        let t = thumbs.lock().unwrap();
        assert_eq!(t.len(), inputs.len());
        let bad: Vec<_> = t.iter().filter(|(_, r)| r.is_err()).collect();
        assert_eq!(bad.len(), 1);
        assert_eq!(bad[0].0, broken);
    }
    let r = stitch_with(&inputs, &dir.join("o.tiff"), &p, &NoObserver, &scans);
    assert!(matches!(r, Err(StitchError::CannotRead(_))), "{r:?}");

    inputs.remove(1);
    let tight = StitchOptions {
        max_memory_mb: Some(64),
        ..p
    };
    let (scans, thumbs) = scans_with_thumbs();
    search_ahead(&inputs, &tight, &scans, &NoObserver).unwrap();
    assert_eq!(thumbs.lock().unwrap().len(), inputs.len());
    let run = |scans: &Arc<Scans>| {
        let r = stitch_with(&inputs, &dir.join("o.tiff"), &tight, &NoObserver, scans);
        r.map(read).map_err(|e| e.to_string())
    };
    assert_eq!(run(&scans).is_ok(), run(&Arc::default()).is_ok());
    std::fs::remove_dir_all(&dir).ok();
}
