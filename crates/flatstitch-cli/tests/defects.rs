//! Defects К-4 and К-5 of TZ 2.1 through the real program, on
//! tests/fixtures/grid4_rgb8. Marked `#[ignore = "К-N"]` until the stage
//! that fixes К-N; run them with `cargo test --release -p flatstitch-cli
//! --test defects -- --include-ignored`. Skipped without tests/fixtures.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tiff::decoder::{Decoder, DecodingResult};

fn tiles() -> Option<Vec<PathBuf>> {
    let d = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/grid4_rgb8");
    let mut v: Vec<PathBuf> = std::fs::read_dir(&d)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    v.sort();
    if v.len() == 4 {
        Some(v)
    } else {
        eprintln!("skipped: run tests/tools/gen_fixtures.py first");
        None
    }
}

/// A fresh folder with copies of the four scans.
fn scans(name: &str) -> Option<PathBuf> {
    let src = tiles()?;
    let d = std::env::temp_dir().join(format!("flatstitch-cli-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    for f in &src {
        std::fs::copy(f, d.join(f.file_name().unwrap())).unwrap();
    }
    Some(d)
}

fn run(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_flatstitch"))
        .args(["--lang", "en"])
        .args(args)
        .output()
        .unwrap()
}

fn pixels(p: &Path) -> (u32, u32, Vec<u8>) {
    let mut d = Decoder::new(File::open(p).unwrap()).unwrap();
    let (w, h) = d.dimensions().unwrap();
    match d.read_image().unwrap() {
        DecodingResult::U8(v) => (w, h, v),
        _ => panic!("expected 8-bit output from 8-bit scans"),
    }
}

/// К-4 (П-5): a second run on the same folder must not take the first
/// result as an input, so it writes the same picture again, and the
/// scans stay as they were.
#[test]
#[ignore = "К-4"]
fn k4_second_run_gives_same_result() {
    let Some(d) = scans("k4") else { return };
    let inputs = |d: &Path| -> Vec<Vec<u8>> {
        tiles()
            .unwrap_or_default()
            .iter()
            .map(|f| std::fs::read(d.join(f.file_name().unwrap())).unwrap())
            .collect()
    };
    let before = inputs(&d);
    let r1 = run(&[&d]);
    let r2 = run(&[&d]);
    let first = d.join("stitched.tiff");
    let second = d.join("stitched_2.tiff");
    let found = [first.is_file(), second.is_file()];
    let same = found == [true, true] && pixels(&first) == pixels(&second);
    let log = String::from_utf8_lossy(&r2.stderr).into_owned();
    let unchanged = inputs(&d) == before;
    std::fs::remove_dir_all(&d).ok();
    assert!(unchanged, "input scans changed");
    assert!(
        r1.status.success() && r2.status.success(),
        "exit codes {r1:?}, {r2:?}"
    );
    assert!(
        same,
        "outputs found {found:?}, pictures differ; second run:\n{log}"
    );
}

/// К-5: `-o` pointing at an input scan must fail and leave the scan intact.
#[test]
#[ignore = "К-5"]
fn k5_output_never_replaces_an_input() {
    let Some(d) = scans("k5in") else { return };
    let victim = d.join("tile_01.png");
    let before = std::fs::read(&victim).unwrap();
    let r = run(&[&d, Path::new("-o"), &victim]);
    let after = std::fs::read(&victim).unwrap();
    std::fs::remove_dir_all(&d).ok();
    assert!(
        before == after,
        "input scan was overwritten (exit {:?})",
        r.status
    );
    assert!(!r.status.success(), "exit code 0 after refusing to write");
}

/// К-5: `-o` pointing at an existing file must fail and keep it as it was
/// (only the planned `--overwrite` may replace it).
#[test]
#[ignore = "К-5"]
fn k5_output_keeps_existing_file() {
    let Some(d) = scans("k5out") else { return };
    let other = d.join("existing.tiff");
    std::fs::write(&other, b"keep me").unwrap();
    let r = run(&[&d.join("*.png"), Path::new("-o"), &other]);
    let kept = std::fs::read(&other).unwrap() == b"keep me";
    std::fs::remove_dir_all(&d).ok();
    assert!(kept, "existing file was overwritten (exit {:?})", r.status);
    assert!(!r.status.success(), "exit code 0 after refusing to write");
}

/// Я-3: a numeric option out of its range (zero, negative, not finite)
/// is a usage error, code 2, before any image is read.
#[test]
fn q3_numeric_options_out_of_range() {
    let bad: &[(&str, &[&str])] = &[
        ("--downscale", &["0", "-1", "nan", "inf", "0.5", "1000"]),
        ("--match-ratio", &["0", "-0.5", "1.5", "nan"]),
        ("--reproj-thresh", &["0", "-3", "nan", "inf"]),
        ("--sharpen-power", &["-1", "nan", "inf", "1000"]),
        ("--min-inliers", &["0", "1", "-5"]),
        ("--max-features", &["0", "-1"]),
        ("--jobs", &["-1", "100000"]),
    ];
    let mut wrong = Vec::new();
    for (opt, values) in bad {
        for v in *values {
            let r = Command::new(env!("CARGO_BIN_EXE_flatstitch"))
                .args(["--lang", "en", "a.png", "b.png", &format!("{opt}={v}")])
                .output()
                .unwrap();
            if r.status.code() != Some(2) {
                wrong.push(format!("{opt}={v}: {:?}", r.status.code()));
            }
        }
    }
    assert!(wrong.is_empty(), "expected exit code 2: {wrong:?}");
}
