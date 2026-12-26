//! Memory budget of feature detection (Ш-7): how many tiles may be
//! decoded and searched at once, decided from the scans' sizes before
//! any of them is decoded.

use std::path::Path;

use crate::canvas::Size;

/// Share of the available memory used when `--max-memory` is not given.
pub const DEFAULT_SHARE: f64 = 0.7;
/// SIFT's peak per pixel of the working copy: its scale pyramid starts
/// from a copy enlarged twice. Measured: 8.7 Mp needs 2.0 GB.
pub const SIFT_BYTES_PER_PIXEL: u64 = 235;
/// Decoded bytes per pixel assumed from a header, which does not say the
/// sample format: 16-bit RGBA, the largest accepted.
const DECODED_BYTES_PER_PIXEL: u64 = 8;
/// Used when the available memory cannot be read.
const FALLBACK_BUDGET: u64 = 2 << 30;

/// Width and height from the file header, without decoding; `None` when
/// the format is not recognised (decoding then reports the error).
pub fn header_size(path: &Path) -> Option<Size> {
    imagesize::size(path).ok().map(|d| Size {
        w: d.width,
        h: d.height,
    })
}

/// Pixels of the working copy of a tile of `size` reduced by `factor`.
fn work_pixels(size: Size, factor: f64) -> u64 {
    let px = size.w as u64 * size.h as u64;
    (px as f64 / (factor * factor)).ceil() as u64
}

/// Peak memory of decoding a tile and making its grey copies: the decoded
/// image, the full-size grey copy and the working copy.
pub fn decode_need(size: Size, factor: f64) -> u64 {
    let px = size.w as u64 * size.h as u64;
    px * (DECODED_BYTES_PER_PIXEL + 1) + work_pixels(size, factor)
}

/// Bytes of the working copy kept until SIFT has run on it.
pub fn work_bytes(size: Size, factor: f64) -> u64 {
    work_pixels(size, factor)
}

/// Peak memory of SIFT on the working copy.
pub fn sift_need(size: Size, factor: f64) -> u64 {
    work_pixels(size, factor) * SIFT_BYTES_PER_PIXEL
}

/// Both steps of one tile one after the other, at most.
pub fn tile_need(size: Size, factor: f64) -> u64 {
    decode_need(size, factor).max(sift_need(size, factor))
}

/// Memory the system can still give, in bytes.
pub fn available() -> Option<u64> {
    let mut s = sysinfo::System::new().ok()?;
    s.refresh_memory();
    let a = s.available_memory();
    (a > 0).then_some(a)
}

/// `max_mb` megabytes, or [`DEFAULT_SHARE`] of the available memory.
pub fn budget(max_mb: Option<u64>) -> u64 {
    budget_holding(max_mb, 0)
}

/// [`budget`] of a program that already holds `held` bytes counted in it:
/// the system does not report these as available any more.
pub fn budget_holding(max_mb: Option<u64>, held: u64) -> u64 {
    match max_mb {
        Some(mb) => mb.saturating_mul(1 << 20),
        None => available()
            .map(|a| (a.saturating_add(held) as f64 * DEFAULT_SHARE) as u64)
            .unwrap_or(FALLBACK_BUDGET),
    }
}

/// How many tiles to process at once: as many as `jobs` threads and the
/// budget allow, at least one. `Err(k)` when tile `k` alone exceeds the
/// budget.
pub fn concurrent_tiles(budget: u64, needs: &[u64], jobs: usize) -> Result<usize, usize> {
    // The first of the largest, to name it in the error.
    let first_max = needs
        .iter()
        .enumerate()
        .max_by_key(|&(k, n)| (*n, std::cmp::Reverse(k)));
    let (k, &max) = match first_max {
        Some(m) => m,
        None => return Ok(1),
    };
    if max > budget {
        return Err(k);
    }
    let fit = budget.checked_div(max).map_or(usize::MAX, |f| f as usize);
    Ok(fit.min(jobs).min(needs.len()).max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn need_of_a4() {
        // A4 at 300 dpi reduced twice: 8.7 Mp decoded, 2.2 Mp for SIFT.
        let a4 = Size { w: 2480, h: 3508 };
        let mb = |n: u64| n / (1 << 20);
        assert_eq!(mb(decode_need(a4, 2.0)), 76);
        assert_eq!(mb(sift_need(a4, 2.0)), 487);
        assert_eq!(mb(tile_need(a4, 2.0)), 487);
        assert_eq!(work_bytes(a4, 2.0), 2_174_960);
    }

    #[test]
    fn tiles_at_once() {
        let gb = 1u64 << 30;
        assert_eq!(concurrent_tiles(4 * gb, &[gb, gb, gb], 8), Ok(3));
        assert_eq!(concurrent_tiles(4 * gb, &[gb; 10], 8), Ok(4));
        assert_eq!(concurrent_tiles(4 * gb, &[gb; 10], 2), Ok(2));
        assert_eq!(concurrent_tiles(gb, &[gb / 2, 2 * gb, gb / 2], 8), Err(1));
        assert_eq!(concurrent_tiles(gb, &[gb], 8), Ok(1));
        assert_eq!(concurrent_tiles(gb, &[2 * gb, 2 * gb], 8), Err(0));
        assert_eq!(concurrent_tiles(gb, &[], 8), Ok(1));
        assert_eq!(concurrent_tiles(gb, &[0, 0], 8), Ok(2));
    }

    #[test]
    fn budget_given_or_default() {
        assert_eq!(budget(Some(100)), 100 << 20);
        assert!(budget(None) > 0);
    }

    #[test]
    fn header_without_decoding() {
        let d = std::env::temp_dir().join(format!("fs-hdr-{}.png", std::process::id()));
        let m = opencv::core::Mat::new_rows_cols_with_default(
            30,
            50,
            opencv::core::CV_8UC3,
            opencv::core::Scalar::all(0.0),
        )
        .unwrap();
        opencv::imgcodecs::imwrite(d.to_str().unwrap(), &m, &opencv::core::Vector::<i32>::new())
            .unwrap();
        assert_eq!(header_size(&d), Some(Size { w: 50, h: 30 }));
        assert_eq!(header_size(Path::new("/nonexistent.png")), None);
        std::fs::remove_file(&d).ok();
    }
}
