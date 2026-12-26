//! Loading tiles with their bit depth and channel count preserved (port of
//! `io_utils.load_image` / `to_gray_for_features`).

use std::path::Path;

use opencv::core::{self, Mat, Scalar, CV_16U, CV_8U, CV_8UC1, CV_MAKETYPE};
use opencv::prelude::*;
use opencv::{imgcodecs, imgproc};

use crate::canvas::Size;
use crate::cv_threads;
use crate::error::{Result, StitchError};
use crate::meta::ScanMeta;
use crate::timings::{self, Step};

/// Sample type of a tile. Anything other than 8/16-bit unsigned is
/// normalised to 8 bit on load.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    U8,
    U16,
}

impl Depth {
    pub fn max_value(self) -> f32 {
        match self {
            Depth::U8 => u8::MAX as f32,
            Depth::U16 => u16::MAX as f32,
        }
    }

    pub fn of(mat: &Mat) -> Depth {
        if mat.depth() == CV_16U {
            Depth::U16
        } else {
            Depth::U8
        }
    }
}

/// Size of a loaded tile.
pub fn size_of(mat: &Mat) -> Size {
    Size {
        w: mat.cols() as usize,
        h: mat.rows() as usize,
    }
}

/// Read an image, keeping 8/16-bit depth and its channels, in RGB(A)
/// order. The file is read by Rust and decoded from memory so that
/// non-ASCII paths work on every platform.
pub fn load_image(path: &Path) -> Result<Mat> {
    load_with_meta(path).map(|(img, _)| img)
}

/// [`load_image`] plus the resolution and colour profile the file states,
/// from the same read.
pub fn load_with_meta(path: &Path) -> Result<(Mat, ScanMeta)> {
    timings::time(Step::Decode, || {
        let cannot_read = || StitchError::CannotRead(path.to_path_buf());
        let bytes = std::fs::read(path).map_err(|_| cannot_read())?;
        let img = match decode_png(&bytes) {
            Some(img) => img,
            None => decode_opencv(&bytes)?.ok_or_else(cannot_read)?,
        };
        Ok((img, ScanMeta::read(&bytes)))
    })
}

/// Ш-4: ordinary PNGs (grey, RGB or RGBA, 8 or 16 bit) through the `png`
/// crate, over twice as fast as OpenCV, straight into the image's own
/// buffer. `None` for anything else, including damaged files, which
/// OpenCV then handles as before.
fn decode_png(bytes: &[u8]) -> Option<Mat> {
    use png::{BitDepth, ColorType};
    if !bytes.starts_with(b"\x89PNG") {
        return None;
    }
    let mut r = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .ok()?;
    let info = r.info();
    if info.trns.is_some() || info.animation_control.is_some() {
        return None;
    }
    let channels = match info.color_type {
        ColorType::Grayscale => 1,
        ColorType::Rgb => 3,
        ColorType::Rgba => 4,
        _ => return None,
    };
    let depth = match info.bit_depth {
        BitDepth::Eight => CV_8U,
        BitDepth::Sixteen => CV_16U,
        _ => return None,
    };
    let (w, h) = (
        i32::try_from(info.width).ok()?,
        i32::try_from(info.height).ok()?,
    );
    let mut img =
        Mat::new_rows_cols_with_default(h, w, CV_MAKETYPE(depth, channels), Scalar::all(0.0))
            .ok()?;
    let buf = img.data_bytes_mut().ok()?;
    if r.output_buffer_size() != Some(buf.len()) {
        return None;
    }
    r.next_frame(buf).ok()?;
    if depth == CV_16U && cfg!(target_endian = "little") {
        // PNG stores the high byte first.
        for px in buf.as_chunks_mut::<2>().0 {
            px.swap(0, 1);
        }
    }
    Some(img)
}

/// Any format OpenCV reads; `None` when it cannot.
fn decode_opencv(bytes: &[u8]) -> Result<Option<Mat>> {
    // The only decoder that uses the pool; the others are not held, as
    // decoding a large scan takes long.
    let pool = bytes.starts_with(b"\x89PNG").then(cv_threads::in_use);
    let img = match imgcodecs::imdecode(&bytes, imgcodecs::IMREAD_UNCHANGED) {
        Ok(m) if !m.empty() => m,
        _ => return Ok(None),
    };
    drop(pool);
    let mut img = if img.depth() == CV_8U || img.depth() == CV_16U {
        img
    } else {
        let mut out = Mat::default();
        let _pool = cv_threads::in_use();
        core::normalize(
            &img,
            &mut out,
            0.0,
            255.0,
            core::NORM_MINMAX,
            CV_8U,
            &core::no_array(),
        )?;
        out
    };
    // BGR(A) to RGB(A) in place.
    let (channels, wide) = (img.channels(), img.depth() == CV_16U);
    if !img.is_continuous() {
        img = img.try_clone()?;
    }
    let px = img.data_bytes_mut()?;
    match (channels, wide) {
        (3, false) => px
            .as_chunks_mut::<3>()
            .0
            .iter_mut()
            .for_each(|p| p.swap(0, 2)),
        (4, false) => px
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|p| p.swap(0, 2)),
        (3, true) => px.as_chunks_mut::<6>().0.iter_mut().for_each(|p| {
            p.swap(0, 4);
            p.swap(1, 5);
        }),
        (4, true) => px.as_chunks_mut::<8>().0.iter_mut().for_each(|p| {
            p.swap(0, 4);
            p.swap(1, 5);
        }),
        _ => {}
    }
    Ok(Some(img))
}

/// Drop the alpha channel of a tile (input alpha is ignored, TZ F-13).
pub fn drop_alpha(img: Mat) -> Result<Mat> {
    let mut out = Mat::default();
    match img.channels() {
        2 => core::extract_channel(&img, &mut out, 0)?,
        4 => convert_color(&img, &mut out, imgproc::COLOR_RGBA2RGB)?,
        _ => return Ok(img),
    }
    Ok(out)
}

fn convert_color(src: &Mat, dst: &mut Mat, code: i32) -> Result<()> {
    let _pool = cv_threads::in_use();
    imgproc::cvt_color(src, dst, code, 0, core::AlgorithmHint::ALGO_HINT_DEFAULT)?;
    Ok(())
}

/// Whether a loaded tile has colour (RGB or RGBA); grey with or without
/// alpha has not.
pub fn is_color(img: &Mat) -> bool {
    img.channels() >= 3
}

/// 8-bit single-channel copy for feature detection; 16-bit values are
/// divided by 256 with truncation.
pub fn to_gray_u8(img: &Mat) -> Result<Mat> {
    let mut gray = Mat::default();
    match img.channels() {
        1 if img.depth() == CV_8U => return Ok(img.try_clone()?),
        1 => {}
        2 => core::extract_channel(img, &mut gray, 0)?,
        4 => convert_color(img, &mut gray, imgproc::COLOR_RGBA2GRAY)?,
        _ => convert_color(img, &mut gray, imgproc::COLOR_RGB2GRAY)?,
    }
    let wide = if img.channels() == 1 { img } else { &gray };
    if wide.depth() == CV_8U {
        return Ok(gray);
    }
    let mut out =
        Mat::new_rows_cols_with_default(wide.rows(), wide.cols(), CV_8UC1, Scalar::all(0.0))?;
    let src = wide.data_typed::<u16>()?;
    for (d, s) in out.data_bytes_mut()?.iter_mut().zip(src) {
        *d = (s >> 8) as u8;
    }
    Ok(out)
}

/// Downscale by `factor` (> 1 shrinks) with area interpolation.
pub fn downscale(gray: &Mat, factor: f64) -> Result<Mat> {
    let mut out = Mat::default();
    let _pool = cv_threads::in_use();
    imgproc::resize(
        gray,
        &mut out,
        core::Size::new(0, 0),
        1.0 / factor,
        1.0 / factor,
        imgproc::INTER_AREA,
    )?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::core::Vector;

    /// The `png` path gives exactly OpenCV's pixels, for every sample
    /// format, interlaced or not; what it does not take is left to OpenCV.
    #[test]
    fn png_decoders_agree() {
        use png::{BitDepth, ColorType};
        let (w, h) = (37u32, 23u32);
        let mut rng = crate::rng::Pcg32::new(3);
        let mut encode = |color: ColorType, depth: BitDepth, palette: bool, trns: bool| {
            let bits = color.samples() * depth as usize * w as usize;
            let data: Vec<u8> = (0..bits.div_ceil(8) * h as usize)
                .map(|_| (rng.next_u32() >> 9) as u8)
                .collect();
            let mut out = Vec::new();
            let mut e = png::Encoder::new(&mut out, w, h);
            e.set_color(color);
            e.set_depth(depth);
            if palette {
                e.set_palette((0..768).map(|k| (k * 5 % 256) as u8).collect::<Vec<u8>>());
            }
            if trns {
                e.set_trns(vec![0u8, 7]);
            }
            let mut w = e.write_header().unwrap();
            w.write_image_data(&data).unwrap();
            w.finish().unwrap();
            out
        };
        use {BitDepth::*, ColorType::*};
        for (color, depth, taken) in [
            (Grayscale, Eight, true),
            (Grayscale, Sixteen, true),
            (Rgb, Eight, true),
            (Rgb, Sixteen, true),
            (Rgba, Eight, true),
            (Rgba, Sixteen, true),
            (GrayscaleAlpha, Eight, false),
            (GrayscaleAlpha, Sixteen, false),
            (Grayscale, One, false),
            (Indexed, Eight, false),
        ] {
            let f = encode(color, depth, color == Indexed, false);
            let ours = decode_png(&f);
            assert_eq!(ours.is_some(), taken, "{color:?} {depth:?}");
            let cv = decode_opencv(&f).unwrap().unwrap();
            if let Some(ours) = ours {
                assert_eq!(ours.typ(), cv.typ(), "{color:?} {depth:?}");
                assert!(
                    ours.data_bytes().unwrap() == cv.data_bytes().unwrap(),
                    "{color:?} {depth:?}"
                );
            }
        }
        assert!(decode_png(&encode(Grayscale, Eight, false, true)).is_none());
        let mut cut = encode(Rgb, Eight, false, false);
        cut.truncate(cut.len() / 2);
        assert!(decode_png(&cut).is_none());
        assert!(decode_png(b"").is_none());
    }

    #[test]
    fn opencv_formats_come_out_as_rgb() {
        for depth in [CV_8U, CV_16U] {
            for c in [3, 4] {
                let bgr = Mat::new_rows_cols_with_default(
                    2,
                    3,
                    CV_MAKETYPE(depth, c),
                    Scalar::new(1.0, 2.0, 3.0, 4.0),
                )
                .unwrap();
                let mut f = Vector::<u8>::new();
                imgcodecs::imencode(".tiff", &bgr, &mut f, &Vector::new()).unwrap();
                let got = decode_opencv(f.as_slice()).unwrap().unwrap();
                assert_eq!((got.channels(), got.depth()), (c, depth));
                let rgb = drop_alpha(got).unwrap();
                let first: Vec<u16> = if depth == CV_8U {
                    rgb.data_bytes().unwrap()[..3]
                        .iter()
                        .map(|&v| v.into())
                        .collect()
                } else {
                    let flat = rgb.reshape(1, 0).unwrap();
                    flat.data_typed::<u16>().unwrap()[..3].to_vec()
                };
                assert_eq!(first, [3, 2, 1]);
            }
        }
    }

    #[test]
    fn gray_copies() {
        let m = |typ, v: Scalar| Mat::new_rows_cols_with_default(2, 2, typ, v).unwrap();
        let px = |m: &Mat| to_gray_u8(m).unwrap().data_bytes().unwrap().to_vec();
        assert_eq!(px(&m(CV_8UC1, Scalar::all(9.0))), [9; 4]);
        assert_eq!(px(&m(CV_MAKETYPE(CV_16U, 1), Scalar::all(511.0))), [1; 4]);
        assert_eq!(px(&m(CV_MAKETYPE(CV_16U, 3), Scalar::all(770.0))), [3; 4]);
        assert_eq!(px(&m(CV_MAKETYPE(CV_8U, 4), Scalar::all(50.0))), [50; 4]);
        assert_eq!(
            px(&m(CV_MAKETYPE(CV_8U, 2), Scalar::new(8.0, 1.0, 0.0, 0.0))),
            [8; 4]
        );
    }
}
