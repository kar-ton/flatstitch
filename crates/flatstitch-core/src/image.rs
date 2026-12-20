//! Loading tiles with their bit depth and channel count preserved (port of
//! `io_utils.load_image` / `to_gray_for_features`).

use std::path::Path;

use opencv::core::{self, Mat, Vector, CV_16U, CV_8U};
use opencv::prelude::*;
use opencv::{imgcodecs, imgproc};

use crate::canvas::Size;
use crate::error::{Result, StitchError};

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
    let cannot_read = || StitchError::CannotRead(path.to_path_buf());
    let bytes = std::fs::read(path).map_err(|_| cannot_read())?;
    let buf = Vector::<u8>::from_slice(&bytes);
    let img = imgcodecs::imdecode(&buf, imgcodecs::IMREAD_UNCHANGED).map_err(|_| cannot_read())?;
    drop(buf);
    drop(bytes);
    if img.empty() {
        return Err(cannot_read());
    }

    let img = if img.depth() == CV_8U || img.depth() == CV_16U {
        img
    } else {
        let mut out = Mat::default();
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

    let code = match img.channels() {
        3 => Some(imgproc::COLOR_BGR2RGB),
        4 => Some(imgproc::COLOR_BGRA2RGBA),
        _ => None,
    };
    match code {
        Some(code) => {
            let mut out = Mat::default();
            imgproc::cvt_color(
                &img,
                &mut out,
                code,
                0,
                core::AlgorithmHint::ALGO_HINT_DEFAULT,
            )?;
            Ok(out)
        }
        None => Ok(img),
    }
}

/// Drop the alpha channel of an RGBA tile (input alpha is ignored, TZ F-13).
pub fn drop_alpha(img: Mat) -> Result<Mat> {
    if img.channels() != 4 {
        return Ok(img);
    }
    let mut out = Mat::default();
    imgproc::cvt_color(
        &img,
        &mut out,
        imgproc::COLOR_RGBA2RGB,
        0,
        core::AlgorithmHint::ALGO_HINT_DEFAULT,
    )?;
    Ok(out)
}

/// 8-bit single-channel copy for feature detection. 16-bit values are
/// divided by 256 with truncation, exactly as the Python version does.
pub fn to_gray_u8(img: &Mat) -> Result<Mat> {
    let gray = match img.channels() {
        1 => img.try_clone()?,
        n => {
            let rgb = if n == 4 {
                drop_alpha(img.try_clone()?)?
            } else {
                img.try_clone()?
            };
            let mut g = Mat::default();
            imgproc::cvt_color(
                &rgb,
                &mut g,
                imgproc::COLOR_RGB2GRAY,
                0,
                core::AlgorithmHint::ALGO_HINT_DEFAULT,
            )?;
            g
        }
    };
    if gray.depth() == CV_8U {
        return Ok(gray);
    }
    let gray = if gray.is_continuous() {
        gray
    } else {
        gray.try_clone()?
    };
    let src = gray.data_typed::<u16>()?;
    let bytes: Vec<u8> = src.iter().map(|v| (v >> 8) as u8).collect();
    let m = Mat::new_rows_cols_with_data(gray.rows(), gray.cols(), &bytes)?;
    Ok(m.try_clone()?)
}

/// Downscale by `factor` (> 1 shrinks) with area interpolation.
pub fn downscale(gray: &Mat, factor: f64) -> Result<Mat> {
    if factor == 1.0 {
        return Ok(gray.try_clone()?);
    }
    let mut out = Mat::default();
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
