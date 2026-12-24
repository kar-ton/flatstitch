//! Small 8-bit RGB previews of any image flatstitch can load (port of
//! `preview.py`). The GUIs call this in-process instead of shelling out.

use std::path::Path;

use opencv::core::{self, Mat, Vector};
use opencv::prelude::*;
use opencv::{imgcodecs, imgproc};

use crate::cv_threads;
use crate::error::Result;
use crate::image::{load_image, Depth};

/// RGB8 pixels, row-major.
#[derive(Clone, Debug)]
pub struct Rgb8 {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

/// Normalise to 8-bit RGB; alpha is composited over white.
pub fn to_display_rgb8(img: &Mat) -> Result<Rgb8> {
    let (w, h) = (img.cols() as usize, img.rows() as usize);
    let c = img.channels() as usize;
    let cont = img.try_clone()?;
    let flat = cont.reshape(1, 0)?;
    let samples: Vec<u8> = match Depth::of(img) {
        Depth::U8 => flat.data_typed::<u8>()?.to_vec(),
        // Truncating division by 256, as numpy's `(img / 256).astype(uint8)`.
        Depth::U16 => flat
            .data_typed::<u16>()?
            .iter()
            .map(|v| (v >> 8) as u8)
            .collect(),
    };
    let mut data = Vec::with_capacity(w * h * 3);
    for px in samples.chunks_exact(c) {
        let over = |v: u8, a: f32| (f32::from(v) * a + 255.0 * (1.0 - a)) as u8;
        match c {
            1 => data.extend_from_slice(&[px[0]; 3]),
            2 => {
                let g = over(px[0], f32::from(px[1]) / 255.0);
                data.extend_from_slice(&[g; 3]);
            }
            3 => data.extend_from_slice(px),
            _ => {
                let a = f32::from(px[3]) / 255.0;
                data.extend_from_slice(&[over(px[0], a), over(px[1], a), over(px[2], a)]);
            }
        }
    }
    Ok(Rgb8 {
        width: w,
        height: h,
        data,
    })
}

/// Load `src` and shrink it (never enlarge) to fit `max_w` x `max_h`.
pub fn preview_rgb8(src: &Path, max_w: usize, max_h: usize) -> Result<Rgb8> {
    let rgb = to_display_rgb8(&load_image(src)?)?;
    let scale = (max_w as f64 / rgb.width as f64)
        .min(max_h as f64 / rgb.height as f64)
        .min(1.0);
    if scale >= 1.0 {
        return Ok(rgb);
    }
    let m = Mat::new_rows_cols_with_data(rgb.height as i32, (rgb.width * 3) as i32, &rgb.data)?;
    let m = m.reshape(3, rgb.height as i32)?;
    let (nw, nh) = (
        ((rgb.width as f64 * scale) as usize).max(1),
        ((rgb.height as f64 * scale) as usize).max(1),
    );
    let mut out = Mat::default();
    let _pool = cv_threads::in_use();
    imgproc::resize(
        &m,
        &mut out,
        core::Size::new(nw as i32, nh as i32),
        0.0,
        0.0,
        imgproc::INTER_AREA,
    )?;
    Ok(Rgb8 {
        width: nw,
        height: nh,
        data: out.reshape(1, 0)?.data_typed::<u8>()?.to_vec(),
    })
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
