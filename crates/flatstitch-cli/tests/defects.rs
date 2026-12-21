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
        ("--max-memory", &["0", "-1", "nan", "10", "1x", "100000T"]),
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

/// Ш-7: a budget too small for even one scan is reported before any scan
/// is decoded, with the scan's name, and nothing is written.
#[test]
fn s7_budget_too_small_for_one_scan() {
    let Some(d) = scans("s7mem") else { return };
    let out = d.join("out.tiff");
    let r = Command::new(env!("CARGO_BIN_EXE_flatstitch"))
        .args(["--lang", "en", "--max-memory", "64M"])
        .arg(&d)
        .arg("-o")
        .arg(&out)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&r.stderr).into_owned();
    let written = out.exists();
    std::fs::remove_dir_all(&d).ok();
    assert_eq!(r.status.code(), Some(1), "{log}");
    assert!(!written);
    assert!(
        log.contains("tile_00.png") && log.contains("64 MB"),
        "{log}"
    );
    assert!(
        !log.contains("[0] tile_00.png"),
        "a scan was searched first:\n{log}"
    );
}

/// Ш-7: --max-memory takes megabytes, or a number with M or G.
#[test]
fn s7_max_memory_units() {
    let Some(d) = scans("s7units") else { return };
    let mut ok = Vec::new();
    for (i, v) in ["2048", "2048M", "2G", "2g"].into_iter().enumerate() {
        // Numbered, not named after the value: on Windows "out-2G" and
        // "out-2g" are one file, and К-5 refuses to overwrite it.
        let out = d.join(format!("out-{i}.tiff"));
        let r = Command::new(env!("CARGO_BIN_EXE_flatstitch"))
            .args(["--lang", "en", "--max-memory", v])
            .arg(d.join("tile_00.png"))
            .arg(d.join("tile_01.png"))
            .arg("-o")
            .arg(&out)
            .output()
            .unwrap();
        ok.push((v, r.status.code()));
    }
    std::fs::remove_dir_all(&d).ok();
    assert!(ok.iter().all(|(_, c)| *c == Some(0)), "{ok:?}");
}

/// Deterministic pseudo-random numbers for the generated scans.
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: u32) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % u64::from(n)) as u32
    }
}

/// A grey sheet, `w`×`h`, of paper (245) with random rectangles: dark
/// ones in `rich` column ranges, small faint ones (220…231) in `faint`
/// ones. The faint marks are enough for SIFT to link the scans but leave
/// a standard deviation of about 2.5 levels at 1/8 scale, under
/// `verify::MIN_STD`.
fn sheet(w: usize, h: usize, rich: &[(usize, usize)], faint: &[(usize, usize)]) -> Vec<u8> {
    let mut px = vec![245u8; w * h];
    let mut rng = Lcg(7);
    let mut rect =
        |px: &mut Vec<u8>, x0: usize, x1: usize, count: usize, lo: u32, hi: u32, size: u32| {
            for _ in 0..count {
                let (rw, rh) = (4 + rng.next(size) as usize, 4 + rng.next(size) as usize);
                let x = x0 + rng.next((x1 - x0 - rw) as u32) as usize;
                let y = rng.next((h - rh) as u32) as usize;
                let v = (lo + rng.next(hi - lo)) as u8;
                for yy in y..y + rh {
                    px[yy * w + x..yy * w + x + rw].fill(v);
                }
            }
        };
    for &(x0, x1) in rich {
        rect(&mut px, x0, x1, (x1 - x0) * h / 900, 0, 120, 30);
    }
    for &(x0, x1) in faint {
        rect(&mut px, x0, x1, (x1 - x0) * h / 300, 220, 232, 4);
    }
    px
}

/// Columns `x0..x1` of the sheet with its own scanner noise (±3 levels),
/// written as an 8-bit grey TIFF.
fn scan(sheet: &[u8], w: usize, h: usize, (x0, x1): (usize, usize), seed: u64, path: &Path) {
    let mut rng = Lcg(seed);
    let mut px = Vec::with_capacity((x1 - x0) * h);
    for y in 0..h {
        for &v in &sheet[y * w + x0..y * w + x1] {
            px.push((i32::from(v) + rng.next(7) as i32 - 3).clamp(0, 255) as u8);
        }
    }
    let mut f = std::io::BufWriter::new(File::create(path).unwrap());
    tiff::encoder::TiffEncoder::new(&mut f)
        .unwrap()
        .write_image::<tiff::encoder::colortype::Gray8>((x1 - x0) as u32, h as u32, &px)
        .unwrap();
}

/// К-1: a link over an almost blank overlap (faint marks only) can be
/// neither confirmed nor refuted by its pixels. It must not be used, and
/// the user must be told which scans it concerns, rather than the link
/// being dropped silently. Scans A and B share a detailed area, B and C
/// only faint marks: A+B and C come out as two files, with a warning.
#[test]
fn k1_blank_overlap_warns() {
    let d = std::env::temp_dir().join(format!("flatstitch-cli-{}-k1blank", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    let (w, h) = (1600, 800);
    let s = sheet(w, h, &[(0, 960), (1240, w)], &[(1000, 1200)]);
    let names = ["scan_a.tif", "scan_b.tif", "scan_c.tif"];
    for (k, cols) in [(0, 700), (500, 1200), (1000, w)].into_iter().enumerate() {
        scan(&s, w, h, cols, 100 + k as u64, &d.join(names[k]));
    }
    let out = d.join("out.tiff");
    let r = run(&[&d, Path::new("-o"), &out]);
    let log = String::from_utf8_lossy(&r.stderr).into_owned();
    let parts = ["out_part1.tiff", "out_part2.tiff"].map(|p| d.join(p).is_file());
    std::fs::remove_dir_all(&d).ok();
    assert!(r.status.success(), "exit {:?}:\n{log}", r.status);
    let warned = log
        .lines()
        .any(|l| l.contains("almost blank") && l.contains(names[1]) && l.contains(names[2]));
    assert!(warned, "no warning about scan_b + scan_c:\n{log}");
    assert_eq!(parts, [true, true], "expected two part files:\n{log}");
}
