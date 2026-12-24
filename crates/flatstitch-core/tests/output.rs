//! Stage 4 of TZ 2.1 end to end: the written file does not depend on the
//! number of threads or the memory budget (Ш-4), carries resolution and
//! colour profile (Я-1), and a cancellation is quick and leaves nothing
//! behind (Я-4, Я-5). Skipped without tests/fixtures.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use flatstitch_core::compositor::Interpolation;
use flatstitch_core::pipeline::{layout_groups, register, register_keeping, render_group};
use flatstitch_core::tiff_out::Compression;
use flatstitch_core::{
    stitch, wait_for_abandoned, Background, Downscale, NoObserver, Observer, StitchError,
    StitchOptions,
};
use tiff::decoder::Decoder;
use tiff::tags::Tag;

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
    let d = std::env::temp_dir().join(format!("flatstitch-output-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&d).ok();
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// An 8-bit PNG's size, colour type and samples.
fn read_png(p: &Path) -> (u32, u32, png::ColorType, Vec<u8>) {
    let d = png::Decoder::new(std::io::BufReader::new(File::open(p).unwrap()));
    let mut r = d.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let i = r.next_frame(&mut buf).unwrap();
    assert_eq!(i.bit_depth, png::BitDepth::Eight);
    (i.width, i.height, i.color_type, buf)
}

#[derive(Default, Clone)]
struct PngExtras {
    /// Pixels per inch, horizontal and vertical.
    dpi: Option<(f64, f64)>,
    icc: Option<Vec<u8>>,
}

fn write_png(
    p: &Path,
    (w, h): (u32, u32),
    color: png::ColorType,
    depth: png::BitDepth,
    data: &[u8],
    extras: &PngExtras,
) {
    let mut info = png::Info::with_size(w, h);
    info.color_type = color;
    info.bit_depth = depth;
    info.icc_profile = extras.icc.clone().map(Into::into);
    let mut e = png::Encoder::with_info(BufWriter::new(File::create(p).unwrap()), info).unwrap();
    e.set_compression(png::Compression::Fast);
    if let Some((x, y)) = extras.dpi {
        let per_metre = |d: f64| (d / 0.0254).round() as u32;
        e.set_pixel_dims(Some(png::PixelDimensions {
            xppu: per_metre(x),
            yppu: per_metre(y),
            unit: png::Unit::Meter,
        }));
    }
    let mut w = e.write_header().unwrap();
    w.write_image_data(data).unwrap();
    w.finish().unwrap();
}

/// A minimal profile of colour space `space`.
fn icc(space: &[u8; 4]) -> Vec<u8> {
    let mut p: Vec<u8> = (0..600).map(|k| (k * 7 % 251) as u8).collect();
    p[16..20].copy_from_slice(space);
    p[36..40].copy_from_slice(b"acsp");
    p
}

/// Every pixel format × background × interpolation × blending power, and
/// for each the same file from one thread, from several, and when the
/// tiles are decoded again for blending instead of being kept.
#[test]
fn same_file_for_any_threads_and_decoding() {
    let Some(tiles) = fixture("grid4_rgb8") else {
        return;
    };
    let dir = temp_dir("same");
    let mut runs = 0;
    for gray in [true, false] {
        for wide in [false, true] {
            let name = format!(
                "{}{}",
                if gray { "gray" } else { "rgb" },
                8 << u8::from(wide)
            );
            let inputs: Vec<PathBuf> = tiles
                .iter()
                .enumerate()
                .map(|(k, t)| {
                    let (w, h, color, data) = read_png(t);
                    assert_eq!(color, png::ColorType::Rgb);
                    let mut s: Vec<u8> = if gray {
                        data.iter().skip(1).step_by(3).copied().collect()
                    } else {
                        data
                    };
                    if wide {
                        // Low bytes that 8 bits cannot represent.
                        s = s.iter().flat_map(|&v| [v, v ^ 0x5a]).collect();
                    }
                    let p = dir.join(format!("{name}-{k}.png"));
                    write_png(
                        &p,
                        (w, h),
                        if gray {
                            png::ColorType::Grayscale
                        } else {
                            png::ColorType::Rgb
                        },
                        if wide {
                            png::BitDepth::Sixteen
                        } else {
                            png::BitDepth::Eight
                        },
                        &s,
                        &PngExtras::default(),
                    );
                    p
                })
                .collect();
            let p = StitchOptions {
                downscale: Downscale::Factor(1.5),
                ..StitchOptions::default()
            };
            let (_, kept) = register_keeping(&inputs, &p, &NoObserver).unwrap();
            assert_eq!(
                kept.count(),
                inputs.len(),
                "{name}: nothing kept to compare"
            );
            for (background, alpha) in [(Background::Transparent, 1), (Background::White, 0)] {
                for (interpolation, power, compression) in [
                    (Interpolation::Cubic, 6.0, Compression::Zlib),
                    (Interpolation::Linear, 1.0, Compression::Lzw),
                    (Interpolation::Lanczos4, 2.5, Compression::None),
                    (Interpolation::Nearest, 40.0, Compression::Zlib),
                ] {
                    let options = |jobs: usize| StitchOptions {
                        jobs,
                        background,
                        interpolation,
                        sharpen_power: power,
                        compression,
                        // Only reduced scans are kept in memory.
                        downscale: Downscale::Factor(1.5),
                        overwrite: true,
                        ..StitchOptions::default()
                    };
                    let write = |jobs: usize| {
                        let out = dir.join(format!("out-{jobs}.tiff"));
                        stitch(&inputs, &out, &options(jobs), &NoObserver).unwrap();
                        out
                    };
                    let again = || {
                        let (out, p) = (dir.join("again.tiff"), options(3));
                        let reg = register(&inputs, &p, &NoObserver).unwrap();
                        let g = layout_groups(&reg, &p);
                        assert_eq!(g.len(), 1);
                        render_group(&inputs, &reg, &g[0], (0, 1), &out, &p, &NoObserver).unwrap();
                        out
                    };
                    let what = format!("{name} {background:?} {interpolation:?} {power}");
                    let one = write(1);
                    let want = std::fs::read(&one).unwrap();
                    assert!(want == std::fs::read(write(8)).unwrap(), "{what}: 8 jobs");
                    assert!(
                        want == std::fs::read(again()).unwrap(),
                        "{what}: decoded again"
                    );
                    let mut d = Decoder::new(File::open(&one).unwrap()).unwrap();
                    let colours = if gray { 1 } else { 3 };
                    assert_eq!(
                        d.get_tag_u32(Tag::SamplesPerPixel).unwrap(),
                        colours + alpha,
                        "{what}"
                    );
                    assert_eq!(
                        d.get_tag_u16_vec(Tag::BitsPerSample).unwrap()[0],
                        8 << u8::from(wide),
                        "{what}"
                    );
                    d.read_image().unwrap();
                    runs += 1;
                }
            }
        }
    }
    assert_eq!(runs, 32);
    std::fs::remove_dir_all(&dir).ok();
}

type Tags = (Option<(f64, f64)>, Option<Vec<u8>>);

/// Resolution and profile of the result of `set` with `extras[k]` in
/// input k.
fn tags_of(name: &str, set: &str, extras: &[PngExtras]) -> Option<Tags> {
    let tiles = fixture(set)?;
    let dir = temp_dir(name);
    let inputs: Vec<PathBuf> = tiles
        .iter()
        .enumerate()
        .map(|(k, t)| {
            let (w, h, color, data) = read_png(t);
            let p = dir.join(format!("{k}.png"));
            let e = extras.get(k).cloned().unwrap_or_default();
            write_png(&p, (w, h), color, png::BitDepth::Eight, &data, &e);
            p
        })
        .collect();
    let out = dir.join("out.tiff");
    stitch(&inputs, &out, &StitchOptions::default(), &NoObserver).unwrap();
    let mut d = Decoder::new(File::open(&out).unwrap()).unwrap();
    let mut ratio = |t: Tag| match d.find_tag(t).unwrap()? {
        tiff::decoder::ifd::Value::Rational(a, b) => Some(f64::from(a) / f64::from(b)),
        v => panic!("{t:?} is {v:?}"),
    };
    let dpi = ratio(Tag::XResolution).zip(ratio(Tag::YResolution));
    let icc = d
        .find_tag(Tag::Unknown(34675))
        .unwrap()
        .map(|v| v.into_u8_vec().unwrap());
    std::fs::remove_dir_all(&dir).ok();
    Some((dpi, icc))
}

fn near(got: Option<(f64, f64)>, want: (f64, f64)) -> bool {
    got.is_some_and(|g| (g.0 - want.0).abs() < 0.1 && (g.1 - want.1).abs() < 0.1)
}

#[test]
fn resolution_and_profile_are_kept() {
    let e = PngExtras {
        dpi: Some((600.0, 600.0)),
        icc: Some(icc(b"RGB ")),
    };
    let Some((dpi, profile)) = tags_of("kept", "grid4_rgb8", &vec![e; 4]) else {
        return;
    };
    assert!(near(dpi, (600.0, 600.0)), "{dpi:?}");
    assert_eq!(profile, Some(icc(b"RGB ")));
}

/// Differing resolutions: the first tile's. Differing profiles: none.
#[test]
fn mixed_resolution_and_profile() {
    let e = |d: f64, i: Option<Vec<u8>>| PngExtras {
        dpi: Some((d, d)),
        icc: i,
    };
    let extras = [e(300.0, Some(icc(b"RGB "))), e(600.0, None)];
    let Some((dpi, profile)) = tags_of("mixed", "grid4_rgb8", &extras) else {
        return;
    };
    assert!(near(dpi, (300.0, 300.0)), "{dpi:?}");
    assert_eq!(profile, None);
}

/// The first tile lies on its side in the result, so its horizontal
/// resolution is the result's vertical one.
#[test]
fn resolution_of_a_sideways_first_tile() {
    let e = PngExtras {
        dpi: Some((300.0, 600.0)),
        icc: None,
    };
    let Some((dpi, _)) = tags_of("sideways", "grid4_ref_rot90", &[e]) else {
        return;
    };
    assert!(near(dpi, (600.0, 300.0)), "{dpi:?}");
}

/// Cancels `after` the start.
struct CancelAfter {
    start: Instant,
    after: Duration,
    written: AtomicBool,
}

impl Observer for CancelAfter {
    fn is_cancelled(&self) -> bool {
        self.start.elapsed() >= self.after
    }
    fn written(&self, _path: &Path) {
        self.written.store(true, Ordering::Relaxed);
    }
}

/// Я-5: at whatever moment the user cancels, the program reacts within
/// 0.5 s; Я-4: the old result stays and no temporary file is left.
#[test]
fn cancelling_is_quick_and_leaves_nothing() {
    let dir = temp_dir("cancel");
    // Noise at full size is the longest single OpenCV step (SIFT).
    let (w, h) = (2400u32, 1700u32);
    let mut state = 1u32;
    let mut noise = |_| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    let sheet: Vec<u8> = (0..w * h * 3 / 2).map(&mut noise).collect();
    let inputs: Vec<PathBuf> = (0..2u32)
        .map(|k| {
            let first = (k * h / 2 * w) as usize;
            let p = dir.join(format!("{k}.png"));
            write_png(
                &p,
                (w, h),
                png::ColorType::Grayscale,
                png::BitDepth::Eight,
                &sheet[first..first + (w * h) as usize],
                &PngExtras::default(),
            );
            p
        })
        .collect();
    let out = dir.join("out.tiff");
    std::fs::write(&out, b"old result").unwrap();
    let options = StitchOptions {
        jobs: 1,
        downscale: Downscale::Factor(1.0),
        overwrite: true,
        ..StitchOptions::default()
    };
    let run = |after: Duration| {
        let obs = CancelAfter {
            start: Instant::now(),
            after,
            written: AtomicBool::new(false),
        };
        let r = stitch(&inputs, &out, &options, &obs);
        let total = obs.start.elapsed();
        (r, total, obs.written.into_inner())
    };
    let mut cancelled = 0;
    let mut worst = Duration::ZERO;
    let mut after = Duration::from_millis(10);
    loop {
        let (r, total, written) = run(after);
        match r {
            Err(StitchError::Cancelled) => {
                let late = total.saturating_sub(after);
                worst = worst.max(late);
                assert!(late <= Duration::from_millis(500), "{after:?}: {late:?}");
                assert_eq!(std::fs::read(&out).unwrap(), b"old result");
                assert!(!written);
                cancelled += 1;
            }
            // Finished before the moment of cancelling.
            r => {
                r.unwrap();
                break;
            }
        }
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.contains("part"))
            .collect();
        assert!(left.is_empty(), "{left:?}");
        // The abandoned step must not slow down the next measurement.
        wait_for_abandoned(|| false);
        after = after * 3 / 2 + Duration::from_millis(20);
    }
    eprintln!("cancelled {cancelled} times, slowest reaction {worst:?}");
    assert!(cancelled >= 4);
    std::fs::remove_dir_all(&dir).ok();
}
