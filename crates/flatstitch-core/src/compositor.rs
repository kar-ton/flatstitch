//! Streaming warp and feather blending (port of `compositor.py`).
//!
//! Every tile is warped with `warpAffine` (never a perspective warp) into
//! a buffer covering only its own bounding box, then accumulated into two
//! canvas-sized buffers that exist once: memory grows with the canvas and
//! one tile, not with the tile count (TZ F-7, F-8).

use std::str::FromStr;

use opencv::core::{self, Mat, Scalar, CV_32F, CV_8UC1};
use opencv::imgproc;
use opencv::prelude::*;
use rayon::prelude::*;

use crate::canvas::{tile_bbox, Size};
use crate::error::{try_zeroed, Result};
use crate::geometry::Rigid;
use crate::image::{size_of, Depth};

/// Interpolation used when rotating tiles. Cubic is the default: sharp,
/// with much less ringing next to text than Lanczos.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Interpolation {
    #[default]
    Cubic,
    Linear,
    Lanczos4,
    Nearest,
}

impl Interpolation {
    pub fn name(self) -> &'static str {
        match self {
            Interpolation::Cubic => "cubic",
            Interpolation::Linear => "linear",
            Interpolation::Lanczos4 => "lanczos4",
            Interpolation::Nearest => "nearest",
        }
    }

    fn flag(self) -> i32 {
        match self {
            Interpolation::Cubic => imgproc::INTER_CUBIC,
            Interpolation::Linear => imgproc::INTER_LINEAR,
            Interpolation::Lanczos4 => imgproc::INTER_LANCZOS4,
            Interpolation::Nearest => imgproc::INTER_NEAREST,
        }
    }
}

impl FromStr for Interpolation {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "cubic" => Ok(Interpolation::Cubic),
            "linear" => Ok(Interpolation::Linear),
            "lanczos4" => Ok(Interpolation::Lanczos4),
            "nearest" => Ok(Interpolation::Nearest),
            other => Err(other.to_string()),
        }
    }
}

/// Bytes per canvas pixel during compositing: f32 accumulator per
/// channel, f32 weight, and the output with alpha if transparent.
pub fn bytes_per_pixel(channels: usize, transparent: bool) -> usize {
    channels * 4 + 4 + if transparent { channels + 1 } else { 0 }
}

fn affine_mat(m: &Rigid, dx: f64, dy: f64) -> Result<Mat> {
    let a = m.affine();
    Ok(Mat::from_slice_2d(&[
        [a[0][0], a[0][1], a[0][2] - dx],
        [a[1][0], a[1][1], a[1][2] - dy],
    ])?)
}

/// `cv::DIST_L2` (moved to the geometry module in OpenCV 5; value unchanged).
const DIST_L2: i32 = 2;

/// Single-channel view of a continuous Mat's samples.
fn samples<T: core::DataType>(m: &Mat) -> Result<Vec<T>> {
    let flat = m.reshape(1, 0)?;
    Ok(flat.data_typed::<T>()?.to_vec())
}

/// Distance-transform feather weight `(dist / peak) ^ power`.
fn feather_weight(mask: &Mat, power: f32) -> Result<Vec<f32>> {
    let mut dist = Mat::default();
    imgproc::distance_transform(mask, &mut dist, DIST_L2, imgproc::DIST_MASK_5, CV_32F)?;
    let mut peak = 0.0f64;
    core::min_max_loc(&dist, None, Some(&mut peak), None, None, &core::no_array())?;
    let mut w = dist.data_typed::<f32>()?.to_vec();
    if peak > 0.0 {
        let peak = peak as f32;
        w.par_iter_mut().for_each(|v| *v = (*v / peak).powf(power));
    }
    Ok(w)
}

/// Blended canvas plus which pixels any tile covered.
pub struct Composite {
    pub size: Size,
    pub channels: usize,
    /// Row-major, `channels` interleaved samples per pixel.
    pub values: Vec<f32>,
    pub covered: Vec<bool>,
}

pub struct StreamingCompositor {
    size: Size,
    channels: usize,
    sharpen_power: f32,
    fill_value: f32,
    interpolation: Interpolation,
    accum: Vec<f32>,
    weight: Vec<f32>,
}

impl StreamingCompositor {
    pub fn new(
        size: Size,
        channels: usize,
        sharpen_power: f32,
        fill_value: f32,
        interpolation: Interpolation,
    ) -> Result<Self> {
        let px = size.w * size.h;
        Ok(StreamingCompositor {
            size,
            channels,
            sharpen_power,
            fill_value,
            interpolation,
            accum: try_zeroed(px * channels)?,
            weight: try_zeroed(px)?,
        })
    }

    /// Warp `img` by `affine` (tile pixel -> canvas pixel) and add it.
    pub fn add_tile(&mut self, img: &Mat, affine: &Rigid) -> Result<()> {
        let (x0, y0, x1, y1) = tile_bbox(size_of(img), affine, self.size);
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        let (lw, lh) = (x1 - x0, y1 - y0);
        let m = affine_mat(affine, x0 as f64, y0 as f64)?;
        let dsize = core::Size::new(lw as i32, lh as i32);

        let mut warped = Mat::default();
        imgproc::warp_affine(
            img,
            &mut warped,
            &m,
            dsize,
            self.interpolation.flag(),
            core::BORDER_CONSTANT,
            Scalar::all(0.0),
            core::AlgorithmHint::ALGO_HINT_DEFAULT,
        )?;
        let src_mask =
            Mat::new_rows_cols_with_default(img.rows(), img.cols(), CV_8UC1, Scalar::all(255.0))?;
        let mut mask = Mat::default();
        imgproc::warp_affine(
            &src_mask,
            &mut mask,
            &m,
            dsize,
            imgproc::INTER_NEAREST,
            core::BORDER_CONSTANT,
            Scalar::all(0.0),
            core::AlgorithmHint::ALGO_HINT_DEFAULT,
        )?;
        drop(src_mask);
        let w_map = feather_weight(&mask, self.sharpen_power)?;
        drop(mask);

        let values: Vec<f32> = match Depth::of(&warped) {
            Depth::U8 => samples::<u8>(&warped)?.into_iter().map(f32::from).collect(),
            Depth::U16 => samples::<u16>(&warped)?
                .into_iter()
                .map(f32::from)
                .collect(),
        };
        drop(warped);

        let c = self.channels;
        let cw = self.size.w;
        let acc_rows = &mut self.accum[y0 * cw * c..y1 * cw * c];
        let wt_rows = &mut self.weight[y0 * cw..y1 * cw];
        acc_rows
            .par_chunks_mut(cw * c)
            .zip(wt_rows.par_chunks_mut(cw))
            .enumerate()
            .for_each(|(ly, (arow, wrow))| {
                let wl = &w_map[ly * lw..(ly + 1) * lw];
                let vl = &values[ly * lw * c..(ly + 1) * lw * c];
                for lx in 0..lw {
                    let w = wl[lx];
                    let x = x0 + lx;
                    for ch in 0..c {
                        arow[x * c + ch] += vl[lx * c + ch] * w;
                    }
                    wrow[x] += w;
                }
            });
        Ok(())
    }

    /// Normalise by the weights; uncovered pixels get the fill value.
    pub fn finish(self) -> Composite {
        let c = self.channels;
        let fill = self.fill_value;
        let mut values = self.accum;
        let weight = self.weight;
        values
            .par_chunks_mut(c)
            .zip(weight.par_iter())
            .for_each(|(px, &w)| {
                for v in px.iter_mut() {
                    *v = if w > 0.0 { *v / w } else { fill };
                }
            });
        let covered = weight.iter().map(|&w| w > 0.0).collect();
        Composite {
            size: self.size,
            channels: c,
            values,
            covered,
        }
    }
}

/// Bounding box `(x0, y0, x1, y1)` of covered pixels (x1/y1 exclusive).
pub fn content_bbox(covered: &[bool], size: Size) -> Option<(usize, usize, usize, usize)> {
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for y in 0..size.h {
        let row = &covered[y * size.w..(y + 1) * size.w];
        if let Some(first) = row.iter().position(|&c| c) {
            let last = row.iter().rposition(|&c| c).unwrap_or(first);
            x0 = x0.min(first);
            x1 = x1.max(last + 1);
            y0 = y0.min(y);
            y1 = y + 1;
        }
    }
    (x0 != usize::MAX).then_some((x0, y0, x1, y1))
}

/// Pixel buffer of the final image.
#[derive(Clone, Debug, PartialEq)]
pub enum Pixels {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

/// Final, cropped image: `channels` includes the alpha channel if any.
#[derive(Clone, Debug)]
pub struct OutputImage {
    pub size: Size,
    pub channels: usize,
    pub has_alpha: bool,
    pub pixels: Pixels,
}

impl OutputImage {
    pub fn byte_len(&self) -> u64 {
        match &self.pixels {
            Pixels::U8(v) => v.len() as u64,
            Pixels::U16(v) => 2 * v.len() as u64,
        }
    }
}

/// Crop to content, round half-to-even to the source depth (as
/// `numpy.round` does) and append a binary alpha channel if asked.
/// Returns the image and the number of uncovered pixels inside the crop.
pub fn finalize(comp: Composite, depth: Depth, with_alpha: bool) -> Result<(OutputImage, usize)> {
    let full = comp.size;
    let (x0, y0, x1, y1) = content_bbox(&comp.covered, full).unwrap_or((0, 0, full.w, full.h));
    let size = Size {
        w: x1 - x0,
        h: y1 - y0,
    };
    let c = comp.channels;
    let oc = c + usize::from(with_alpha);
    let gaps = (y0..y1)
        .map(|y| {
            comp.covered[y * full.w + x0..y * full.w + x1]
                .iter()
                .filter(|&&v| !v)
                .count()
        })
        .sum();

    fn build<T: Copy + Default + Send>(
        comp: &Composite,
        bbox: (usize, usize, usize, usize),
        oc: usize,
        with_alpha: bool,
        max: f32,
        conv: fn(f32) -> T,
    ) -> Result<Vec<T>> {
        let (x0, y0, x1, y1) = bbox;
        let (w, c, fw) = (x1 - x0, comp.channels, comp.size.w);
        let mut out: Vec<T> = try_zeroed((y1 - y0) * w * oc)?;
        out.par_chunks_mut(w * oc)
            .enumerate()
            .for_each(|(ry, orow)| {
                let y = y0 + ry;
                for rx in 0..w {
                    let src = y * fw + x0 + rx;
                    for ch in 0..c {
                        let v = comp.values[src * c + ch].round_ties_even().clamp(0.0, max);
                        orow[rx * oc + ch] = conv(v);
                    }
                    if with_alpha {
                        orow[rx * oc + c] = conv(if comp.covered[src] { max } else { 0.0 });
                    }
                }
            });
        Ok(out)
    }

    let bbox = (x0, y0, x1, y1);
    let pixels = match depth {
        Depth::U8 => Pixels::U8(build(&comp, bbox, oc, with_alpha, 255.0, |v| v as u8)?),
        Depth::U16 => Pixels::U16(build(&comp, bbox, oc, with_alpha, 65535.0, |v| v as u16)?),
    };
    Ok((
        OutputImage {
            size,
            channels: oc,
            has_alpha: with_alpha,
            pixels,
        },
        gaps,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bbox_of_mask() {
        let size = Size { w: 4, h: 3 };
        let mut cov = vec![false; 12];
        assert_eq!(content_bbox(&cov, size), None);
        cov[5] = true; // (1,1)
        cov[10] = true; // (2,2)
        assert_eq!(content_bbox(&cov, size), Some((1, 1, 3, 3)));
    }

    #[test]
    fn single_tile_identity_is_exact() {
        let data: Vec<u8> = (0..60).map(|v| (v * 4) as u8).collect();
        let img = Mat::new_rows_cols_with_data(5, 12, &data).unwrap();
        let img = img.reshape(3, 5).unwrap().try_clone().unwrap();
        let size = Size { w: 4, h: 5 };
        let mut comp =
            StreamingCompositor::new(Size { w: 5, h: 6 }, 3, 6.0, 255.0, Interpolation::Cubic)
                .unwrap();
        comp.add_tile(&img, &Rigid::identity()).unwrap();
        let (out, gaps) = finalize(comp.finish(), Depth::U8, true).unwrap();
        assert_eq!(out.size, size);
        assert_eq!(out.channels, 4);
        let Pixels::U8(px) = out.pixels else { panic!() };
        // Interior pixels have positive weight and come back unchanged.
        let (x, y) = (2, 2);
        let k = (y * 4 + x) * 4;
        let s = (y * 4 + x) * 3;
        assert_eq!(&px[k..k + 3], &data[s..s + 3]);
        assert_eq!(px[k + 3], 255);
        assert!(gaps < 4 * 5);
    }
}
