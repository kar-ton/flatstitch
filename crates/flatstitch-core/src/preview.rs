//! Small 8-bit RGB previews of any image flatstitch can load (port of
//! `preview.py`). The GUIs call this in-process instead of shelling out.

use std::path::Path;

use opencv::core::{self, Mat, Vector};
use opencv::prelude::*;
use opencv::{imgcodecs, imgproc};

use crate::cv_threads;
use crate::error::{Result, StitchError};
use crate::image::{load_image, Depth};

/// RGB8 pixels, row-major.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rgb8 {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// Size `(w, h)` shrinks to (it is never enlarged) to fit `max`.
fn fitted((w, h): (usize, usize), max: (usize, usize)) -> (usize, usize) {
    let scale = (max.0 as f64 / w as f64)
        .min(max.1 as f64 / h as f64)
        .min(1.0);
    if scale >= 1.0 {
        return (w, h);
    }
    (
        ((w as f64 * scale) as usize).max(1),
        ((h as f64 * scale) as usize).max(1),
    )
}

/// How the samples of the image to shrink are laid out.
#[derive(Clone, Copy, Debug)]
pub struct Samples {
    /// Channels per pixel: grey, grey and alpha, RGB or RGBA.
    pub channels: usize,
    /// 16 bits per sample, low byte first, rather than 8.
    pub wide: bool,
    /// Composite over white. Not needed where the pixels under a zero
    /// alpha are white already and no other alpha but full occurs, as in
    /// the program's own results.
    pub over_white: bool,
}

/// Pixels `first..=last` averaged into one, the outer ones with less
/// weight when the edge falls inside them.
#[derive(Clone, Copy)]
struct Cell {
    first: usize,
    last: usize,
    first_weight: f32,
    last_weight: f32,
}

fn cells(from: usize, to: usize) -> Vec<Cell> {
    let step = from as f64 / to as f64;
    (0..to)
        .map(|k| {
            let (a, b) = (k as f64 * step, (k + 1) as f64 * step);
            let first = (a as usize).min(from - 1);
            let last = (b.ceil() as usize).clamp(first + 1, from) - 1;
            let end = b.min(from as f64);
            Cell {
                first,
                last,
                first_weight: (end.min((first + 1) as f64) - a) as f32,
                last_weight: (end - last as f64) as f32,
            }
        })
        .collect()
}

/// Shrinks an image given in pieces of whole rows, which may be reduced
/// on different threads and added up in any order (Ш-8). Each pixel of
/// the result is the average of the area it covers.
pub struct Shrink {
    samples: Samples,
    width: usize,
    size: (usize, usize),
    cols: Vec<Cell>,
    rows: Vec<Cell>,
}

/// Weighted sums of some rows of the small image.
pub struct Part {
    first: usize,
    sums: Vec<f32>,
}

impl Shrink {
    /// From `w` x `h` into at most `max`; `None` for an empty image.
    pub fn new((w, h): (usize, usize), max: (usize, usize), samples: Samples) -> Option<Shrink> {
        if w == 0 || h == 0 || !(1..=4).contains(&samples.channels) {
            return None;
        }
        let size = fitted((w, h), max);
        Some(Shrink {
            samples,
            width: w,
            size,
            cols: cells(w, size.0),
            rows: cells(h, size.1),
        })
    }

    fn colors(&self) -> usize {
        if self.samples.channels < 3 {
            1
        } else {
            3
        }
    }

    /// Reduce the rows in `data`, the first of which is row `y` of the
    /// image.
    pub fn rows(&self, y: usize, data: &[u8]) -> Part {
        let bytes = 1 + usize::from(self.samples.wide);
        let row_bytes = (self.width * self.samples.channels * bytes).max(1);
        let end = y + data.len() / row_bytes;
        let first = self.rows.partition_point(|c| c.last < y);
        let width = self.size.0 * self.colors();
        let mut sums = Vec::new();
        let mut line = vec![0.0f32; width];
        for (y, row) in (y..end).zip(data.chunks_exact(row_bytes)) {
            line.fill(0.0);
            match (self.samples.channels, self.samples.wide) {
                (1, false) => self.line::<1, 1, 1>(row, &mut line),
                (1, true) => self.line::<1, 1, 2>(row, &mut line),
                (2, false) => self.line::<1, 2, 1>(row, &mut line),
                (2, true) => self.line::<1, 2, 2>(row, &mut line),
                (3, false) => self.line::<3, 3, 1>(row, &mut line),
                (3, true) => self.line::<3, 3, 2>(row, &mut line),
                (_, false) => self.line::<3, 4, 1>(row, &mut line),
                (_, true) => self.line::<3, 4, 2>(row, &mut line),
            }
            // One row of the image falls into one or two of the result.
            let from = self.rows.partition_point(|c| c.last < y);
            for (k, c) in self.rows.iter().enumerate().skip(from) {
                if c.first > y {
                    break;
                }
                let weight = if y == c.first {
                    c.first_weight
                } else if y == c.last {
                    c.last_weight
                } else {
                    1.0
                };
                let at = (k - first) * width;
                if sums.len() < at + width {
                    sums.resize(at + width, 0.0);
                }
                for (s, v) in sums[at..at + width].iter_mut().zip(&line) {
                    *s += v * weight;
                }
            }
        }
        Part { first, sums }
    }

    /// One row: `C` colours of `S` channels of `B` bytes. Only the high
    /// byte of a sample is used.
    fn line<const C: usize, const S: usize, const B: usize>(&self, row: &[u8], out: &mut [f32]) {
        let px = |x: usize| -> [f32; C] {
            let at = |c: usize| f32::from(row[(x * S + c) * B + B - 1]);
            if S > C && self.samples.over_white {
                let a = at(C) / 255.0;
                std::array::from_fn(|c| at(c) * a + 255.0 * (1.0 - a))
            } else {
                std::array::from_fn(at)
            }
        };
        for (d, cell) in out.as_chunks_mut::<C>().0.iter_mut().zip(&self.cols) {
            let v = px(cell.first);
            for c in 0..C {
                d[c] = v[c] * cell.first_weight;
            }
            if cell.last == cell.first {
                continue;
            }
            let v = px(cell.last);
            for c in 0..C {
                d[c] += v[c] * cell.last_weight;
            }
            if S > C && self.samples.over_white {
                for x in cell.first + 1..cell.last {
                    let v = px(x);
                    for c in 0..C {
                        d[c] += v[c];
                    }
                }
            } else {
                // Whole numbers here: most of the time is spent in it.
                let mut sum = [0u32; C];
                for p in row[(cell.first + 1) * S * B..cell.last * S * B].chunks_exact(S * B) {
                    for c in 0..C {
                        sum[c] += u32::from(p[c * B + B - 1]);
                    }
                }
                for c in 0..C {
                    d[c] += sum[c] as f32;
                }
            }
        }
    }

    /// An empty sum for [`Self::add`].
    pub fn start(&self) -> Vec<f32> {
        vec![0.0; self.size.0 * self.size.1 * self.colors()]
    }

    pub fn add(&self, total: &mut [f32], part: &Part) {
        let at = part.first * self.size.0 * self.colors();
        for (t, s) in total.iter_mut().skip(at).zip(&part.sums) {
            *t += s;
        }
    }

    /// The small image, once every row has been added.
    pub fn finish(&self, total: &[f32]) -> Rgb8 {
        let (w, h) = self.size;
        let area = (self.width as f64 / w as f64) * self.height() / h as f64;
        let k = (1.0 / area) as f32;
        let value = |s: &f32| (s * k).round().clamp(0.0, 255.0) as u8;
        let data = if self.colors() == 1 {
            total.iter().flat_map(|s| [value(s); 3]).collect()
        } else {
            total.iter().map(value).collect()
        };
        Rgb8 {
            width: w,
            height: h,
            data,
        }
    }

    fn height(&self) -> f64 {
        self.rows.last().map_or(1.0, |c| (c.last + 1) as f64)
    }
}

/// `img` in 8-bit RGB, shrunk (never enlarged) to fit `max`; alpha is
/// composited over white.
pub fn shrunk(img: &Mat, max: (usize, usize)) -> Result<Rgb8> {
    let samples = Samples {
        channels: img.channels() as usize,
        wide: Depth::of(img) == Depth::U16,
        over_white: true,
    };
    let whole;
    let img = if img.is_continuous() {
        img
    } else {
        whole = img.try_clone()?;
        &whole
    };
    let size = (img.cols() as usize, img.rows() as usize);
    let Some(s) = Shrink::new(size, max, samples) else {
        return Err(StitchError::Io(std::io::Error::other("empty image")));
    };
    let mut total = s.start();
    s.add(&mut total, &s.rows(0, img.data_bytes()?));
    Ok(s.finish(&total))
}

/// Load `src` and shrink it (never enlarge) to fit `max_w` x `max_h`.
pub fn preview_rgb8(src: &Path, max_w: usize, max_h: usize) -> Result<Rgb8> {
    shrunk(&load_image(src)?, (max_w, max_h))
}

/// Encode an [`Rgb8`] as PNG bytes.
pub fn encode_png(img: &Rgb8) -> Result<Vec<u8>> {
    let m = Mat::new_rows_cols_with_data(img.height as i32, (img.width * 3) as i32, &img.data)?;
    let m = m.reshape(3, img.height as i32)?;
    let mut bgr = Mat::default();
    let _pool = cv_threads::in_use();
    imgproc::cvt_color(
        &m,
        &mut bgr,
        imgproc::COLOR_RGB2BGR,
        0,
        core::AlgorithmHint::ALGO_HINT_DEFAULT,
    )?;
    let mut buf = Vector::<u8>::new();
    imgcodecs::imencode(".png", &bgr, &mut buf, &Vector::new())?;
    Ok(buf.to_vec())
}

/// Write a preview PNG of `src` to `dst` (same as `python -m flatstitch.preview`).
pub fn render_preview(src: &Path, dst: &Path, max_w: usize, max_h: usize) -> Result<()> {
    let png = encode_png(&preview_rgb8(src, max_w, max_h)?)?;
    std::fs::write(dst, png)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn noise(n: usize) -> Vec<u8> {
        let mut s = 7u32;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (s >> 24) as u8
            })
            .collect()
    }

    /// The same as OpenCV's area interpolation, also when the rows come
    /// in pieces that cut through a row of the result.
    #[test]
    fn like_opencv_and_in_pieces() {
        for (w, h, max) in [
            (1000, 700, (128, 96)),
            (333, 517, (128, 96)),
            (150, 140, (128, 96)),
            (2000, 30, (520, 380)),
            (100, 80, (128, 96)),
        ] {
            let px = noise(w * h * 3);
            let m = Mat::new_rows_cols_with_data(h as i32, (w * 3) as i32, &px).unwrap();
            let m = m.reshape(3, h as i32).unwrap().try_clone().unwrap();
            let got = shrunk(&m, max).unwrap();
            let mut want = Mat::default();
            let size = core::Size::new(got.width as i32, got.height as i32);
            {
                let _pool = cv_threads::in_use();
                imgproc::resize(&m, &mut want, size, 0.0, 0.0, imgproc::INTER_AREA).unwrap();
            }
            let want = want.data_bytes().unwrap();
            assert_eq!(got.data.len(), want.len());
            let worst = got.data.iter().zip(want).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(worst <= Some(1), "{w}x{h}: {worst:?}");

            let samples = Samples {
                channels: 3,
                wide: false,
                over_white: false,
            };
            let s = Shrink::new((w, h), max, samples).unwrap();
            let mut total = s.start();
            let mut parts: Vec<Part> = px
                .chunks(w * 3 * 13)
                .enumerate()
                .map(|(k, rows)| s.rows(k * 13, rows))
                .collect();
            parts.reverse();
            for p in &parts {
                s.add(&mut total, p);
            }
            assert_eq!(s.finish(&total), got, "{w}x{h}");
        }
    }

    #[test]
    fn alpha_and_depth() {
        // Two pixels: grey 100 half transparent, and fully transparent.
        let s = Samples {
            channels: 2,
            wide: true,
            over_white: true,
        };
        let shrink = |max| {
            let k = Shrink::new((2, 1), max, s).unwrap();
            let mut t = k.start();
            k.add(&mut t, &k.rows(0, &[9, 100, 9, 128, 9, 0, 9, 0]));
            k.finish(&t).data
        };
        // 100 * 128/255 + 255 * 127/255 = 177.2
        assert_eq!(shrink((2, 1)), [177, 177, 177, 255, 255, 255]);
        assert_eq!(shrink((1, 1)), [216; 3]);
        assert!(Shrink::new((0, 5), (9, 9), s).is_none());
    }
}
