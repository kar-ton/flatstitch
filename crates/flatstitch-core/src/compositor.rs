//! Warping and feather blending by horizontal bands (Ш-5).
//!
//! What every tile covers is known from its pose alone, so the output
//! size, the gaps and the rows with a single tile are settled before any
//! pixel is touched ([`Plan`]). Bands of [`BAND_ROWS`] rows are then
//! rendered independently, on any thread and in any order: a band warps
//! only the pieces of the tiles it needs, and floating-point buffers
//! exist for one row. Memory therefore does not grow with the canvas, and
//! the result does not depend on the number of threads.

use std::ops::Range;
use std::str::FromStr;
use std::sync::Arc;

use opencv::core::{self, Mat, Scalar};
use opencv::imgproc;
use opencv::prelude::*;

use crate::canvas::{tile_bbox, Size};
use crate::cv_threads;
use crate::error::{try_zeroed, Result};
use crate::geometry::Rigid;
use crate::image::Depth;
use crate::tiff_out::BAND_ROWS;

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

/// Smallest weight: `x^6` of a pixel at the very edge must not underflow.
const MIN_WEIGHT: f32 = 1e-30;

/// Where one tile lies on the canvas.
struct Placed {
    affine: Rigid,
    /// Canvas pixel -> tile pixel.
    inv: Rigid,
    w: f64,
    h: f64,
    /// 2 / min(W, H): scales distances to 0...1.
    norm: f64,
    /// Canvas columns covered in each row from `y0` on.
    spans: Vec<Range<u32>>,
    y0: usize,
}

impl Placed {
    fn new(tile: Size, affine: &Rigid, canvas: Size) -> Placed {
        let (x0, y0, x1, y1) = tile_bbox(tile, affine, canvas);
        let mut p = Placed {
            affine: *affine,
            inv: affine.inverse(),
            w: tile.w as f64,
            h: tile.h as f64,
            norm: 2.0 / tile.w.min(tile.h).max(1) as f64,
            spans: Vec::with_capacity(y1.saturating_sub(y0)),
            y0,
        };
        for y in y0..y1 {
            let s = p.span(y, x0..x1.max(x0));
            p.spans.push(s);
        }
        p
    }

    /// К-3: distance in tile pixels from canvas pixel `(x, y)` to the
    /// nearest side of the tile rectangle; positive inside, whatever the
    /// tilt.
    #[inline(always)]
    fn distance(&self, x: f64, row: [f64; 2]) -> f64 {
        // Pixel k spans k-0.5 .. k+0.5, so its centre is k+0.5 from the side.
        let u = self.inv.r[(0, 0)] * x + row[0];
        let v = self.inv.r[(1, 0)] * x + row[1];
        u.min(self.w - u).min(v.min(self.h - v))
    }

    /// The part of [`Placed::distance`] that is constant along row `y`.
    fn row(&self, y: usize) -> [f64; 2] {
        let y = y as f64;
        [
            self.inv.r[(0, 1)] * y + self.inv.t.x + 0.5,
            self.inv.r[(1, 1)] * y + self.inv.t.y + 0.5,
        ]
    }

    /// Columns of row `y` inside the tile, within `cols`.
    fn span(&self, y: usize, cols: Range<usize>) -> Range<u32> {
        let row = self.row(y);
        let (mut lo, mut hi) = (cols.start as f64, cols.end as f64);
        for (slope, at0, len) in [
            (self.inv.r[(0, 0)], row[0], self.w),
            (self.inv.r[(1, 0)], row[1], self.h),
        ] {
            if slope.abs() > 1e-9 {
                let (a, b) = (-at0 / slope, (len - at0) / slope);
                lo = lo.max(a.min(b) - 1.0);
                hi = hi.min(a.max(b) + 2.0);
            }
        }
        // The estimate is a little wide; the exact ends are where the
        // distance itself turns positive.
        let (mut a, mut b) = (lo.max(0.0) as usize, hi.max(0.0) as usize);
        let inside = |x: usize| self.distance(x as f64, row) > 0.0;
        while a < b && !inside(a) {
            a += 1;
        }
        while a < b && !inside(b - 1) {
            b -= 1;
        }
        if a < b {
            a as u32..b as u32
        } else {
            0..0
        }
    }

    fn span_at(&self, y: usize) -> Range<u32> {
        y.checked_sub(self.y0)
            .and_then(|k| self.spans.get(k))
            .cloned()
            .unwrap_or(0..0)
    }
}

/// How the group is blended; the same for every tile and band.
#[derive(Clone, Copy, Debug)]
pub struct BlendOptions {
    /// Colour channels of the result: 1 or 3.
    pub colors: usize,
    pub depth: Depth,
    /// Append an alpha channel: opaque where covered, else 0.
    pub alpha: bool,
    /// Exponent of the feather weight.
    pub power: f32,
    /// Value of uncovered pixels: black instead of white.
    pub black: bool,
    pub interpolation: Interpolation,
}

impl BlendOptions {
    /// Samples per output pixel.
    pub fn channels(&self) -> usize {
        self.colors + usize::from(self.alpha)
    }

    fn sample_bytes(&self) -> usize {
        match self.depth {
            Depth::U8 => 1,
            Depth::U16 => 2,
        }
    }
}

/// Coverage of one group's canvas, computed from the poses.
pub struct Plan {
    tiles: Vec<Placed>,
    x: Range<usize>,
    y: Range<usize>,
    /// Uncovered pixels inside the output.
    pub gaps: usize,
}

impl Plan {
    /// `tiles`: size and pose (tile pixel -> canvas pixel) of each tile.
    pub fn new(tiles: &[(Size, Rigid)], canvas: Size) -> Plan {
        let tiles: Vec<Placed> = tiles
            .iter()
            .map(|(s, a)| Placed::new(*s, a, canvas))
            .collect();
        // Output: the bounding box of what is covered.
        let (mut x0, mut x1, mut y0, mut y1) = (u32::MAX, 0, usize::MAX, 0);
        for t in &tiles {
            for (k, s) in t.spans.iter().enumerate().filter(|(_, s)| !s.is_empty()) {
                (x0, x1) = (x0.min(s.start), x1.max(s.end));
                (y0, y1) = (y0.min(t.y0 + k), y1.max(t.y0 + k + 1));
            }
        }
        let (x, y) = if x0 < x1 {
            (x0..x1, y0..y1)
        } else {
            (0..0, 0..0)
        };
        let width = (x.end - x.start) as usize;
        let mut spans = Vec::new();
        let gaps = y
            .clone()
            .map(|row| {
                spans.clear();
                spans.extend(
                    tiles
                        .iter()
                        .map(|t| t.span_at(row))
                        .filter(|s| !s.is_empty()),
                );
                spans.sort_unstable_by_key(|s| s.start);
                let (mut covered, mut end) = (0, 0);
                for s in &spans {
                    covered += s.end.saturating_sub(s.start.max(end)) as usize;
                    end = end.max(s.end);
                }
                width - covered
            })
            .sum();
        Plan {
            tiles,
            x: x.start as usize..x.end as usize,
            y,
            gaps,
        }
    }

    /// Size of the output image.
    pub fn size(&self) -> Size {
        Size {
            w: self.x.len(),
            h: self.y.len(),
        }
    }

    pub fn bands(&self) -> usize {
        self.y.len().div_ceil(BAND_ROWS)
    }

    /// Canvas rows of band `b`.
    fn rows(&self, b: usize) -> Range<usize> {
        let y0 = self.y.start + b * BAND_ROWS;
        y0..(y0 + BAND_ROWS).min(self.y.end)
    }

    /// Canvas columns of tile `k` within `rows`; empty when it has none.
    fn columns(&self, k: usize, rows: Range<usize>) -> Range<usize> {
        let t = &self.tiles[k];
        let (mut a, mut b) = (u32::MAX, 0);
        for s in rows.map(|y| t.span_at(y)).filter(|s| !s.is_empty()) {
            a = a.min(s.start);
            b = b.max(s.end);
        }
        if a < b {
            a as usize..b as usize
        } else {
            0..0
        }
    }

    /// Tiles that band `b` needs.
    pub fn tiles_of(&self, b: usize) -> Vec<usize> {
        (0..self.tiles.len())
            .filter(|&k| !self.columns(k, self.rows(b)).is_empty())
            .collect()
    }

    /// Most memory one band takes: its warped pieces and its output.
    pub fn band_bytes(&self, o: &BlendOptions) -> u64 {
        let px = |n: usize, c: usize| (n * BAND_ROWS * c * o.sample_bytes()) as u64;
        (0..self.bands())
            .map(|b| {
                let pieces: u64 = (0..self.tiles.len())
                    .map(|k| px(self.columns(k, self.rows(b)).len(), o.colors))
                    .sum();
                // Twice: the pixels and their compressed form.
                pieces + 2 * px(self.x.len(), o.channels())
            })
            .max()
            .unwrap_or(0)
    }
}

/// Buffers a thread reuses from band to band.
#[derive(Default)]
pub struct Scratch {
    pieces: Vec<Mat>,
    weights: Vec<f32>,
    farthest: Vec<f32>,
    row: Row,
}

/// Weighted sums of one stretch of one row.
#[derive(Default)]
struct Row {
    sums: Vec<f32>,
    weights: Vec<f32>,
}

/// Sample type of the result.
trait Sample: Copy + Default {
    const MAX: f32;
    /// К-2: 8 bit becomes 16 bit by multiplying by 257, so that 255 maps
    /// to 65535.
    fn from_u8(v: u8) -> Self;
    fn from_u16(v: u16) -> Self;
    fn rounded(v: f32) -> Self;
}

impl Sample for u8 {
    const MAX: f32 = 255.0;
    fn from_u8(v: u8) -> u8 {
        v
    }
    fn from_u16(v: u16) -> u8 {
        (v / 257) as u8 // not used: the result has the deepest samples
    }
    #[inline(always)]
    fn rounded(v: f32) -> u8 {
        (v + 0.5) as u8
    }
}

impl Sample for u16 {
    const MAX: f32 = 65535.0;
    fn from_u8(v: u8) -> u16 {
        u16::from(v) * 257
    }
    fn from_u16(v: u16) -> u16 {
        v
    }
    #[inline(always)]
    fn rounded(v: f32) -> u16 {
        (v + 0.5) as u16
    }
}

/// Warped piece of a tile: canvas pixels from `(x0, y0)`, `w` per row.
struct Piece<'a> {
    tile: usize,
    x0: usize,
    w: usize,
    channels: usize,
    samples: Samples<'a>,
}

enum Samples<'a> {
    U8(&'a [u8]),
    U16(&'a [u16]),
}

/// Call `$f` with the piece's samples and a conversion to the output
/// type, whichever type they are.
macro_rules! with_samples {
    ($samples:expr, $T:ty, |$s:ident, $conv:ident| $body:expr) => {
        match $samples {
            Samples::U8(s) => {
                let ($s, $conv) = (*s, <$T as Sample>::from_u8);
                $body
            }
            Samples::U16(s) => {
                let ($s, $conv) = (*s, <$T as Sample>::from_u16);
                $body
            }
        }
    };
}

/// Pixels with one tile only: copied, not averaged. `C` colours out,
/// `S` channels in (1 for a grey tile in a colour group).
#[inline(always)]
fn copy_run<T: Sample, V: Copy, const C: usize, const S: usize, const O: usize>(
    src: &[V],
    conv: fn(V) -> T,
    out: &mut [T],
) {
    let opaque = T::rounded(T::MAX);
    for (d, s) in out
        .as_chunks_mut::<O>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<S>().0)
    {
        for c in 0..C {
            d[c] = conv(s[c.min(S - 1)]);
        }
        if O > C {
            d[C] = opaque;
        }
    }
}

#[inline(always)]
fn add_run<V: Copy + Into<f32>, const C: usize, const S: usize>(
    src: &[V],
    scale: f32,
    weights: &[f32],
    row: &mut Row,
) {
    let sums = row.sums.as_chunks_mut::<C>().0.iter_mut();
    let px = src.as_chunks::<S>().0;
    for (((sum, total), s), &w) in sums.zip(&mut row.weights).zip(px).zip(weights) {
        let k = w * scale;
        for c in 0..C {
            sum[c] += s[c.min(S - 1)].into() * k;
        }
        *total += w;
    }
}

#[inline(always)]
fn finish_run<T: Sample, const C: usize, const O: usize>(row: &Row, out: &mut [T]) {
    let opaque = T::rounded(T::MAX);
    let sums = row.sums.as_chunks::<C>().0;
    for ((d, s), &w) in out
        .as_chunks_mut::<O>()
        .0
        .iter_mut()
        .zip(sums)
        .zip(&row.weights)
    {
        let k = 1.0 / w;
        for c in 0..C {
            d[c] = T::rounded((s[c] * k).min(T::MAX));
        }
        if O > C {
            d[C] = opaque;
        }
    }
}

/// Renders bands of one group.
pub struct Renderer<'a> {
    pub plan: &'a Plan,
    pub options: BlendOptions,
    /// Pixels of tile `k` of the plan: 8 or 16 bit, 1 or 3 channels.
    pub tile: &'a (dyn Fn(usize) -> Result<Arc<Mat>> + Sync),
}

impl Renderer<'_> {
    /// Band `b` as the little-endian bytes of its rows, into `out`.
    pub fn band(&self, b: usize, scratch: &mut Scratch, out: &mut Vec<u8>) -> Result<()> {
        out.clear();
        match self.options.depth {
            Depth::U8 => *out = self.samples::<u8>(b, scratch)?,
            Depth::U16 => {
                let px = self.samples::<u16>(b, scratch)?;
                out.reserve_exact(px.len() * 2);
                out.extend(px.iter().flat_map(|v| v.to_le_bytes()));
            }
        }
        Ok(())
    }

    fn samples<T: Sample>(&self, b: usize, scratch: &mut Scratch) -> Result<Vec<T>> {
        // The loops below are compiled per channel layout.
        match (self.options.colors, self.options.alpha) {
            (1, false) => self.render::<T, 1, 1>(b, scratch),
            (1, true) => self.render::<T, 1, 2>(b, scratch),
            (_, false) => self.render::<T, 3, 3>(b, scratch),
            (_, true) => self.render::<T, 3, 4>(b, scratch),
        }
    }

    /// `C` colours, `O` output channels.
    fn render<T: Sample, const C: usize, const O: usize>(
        &self,
        b: usize,
        scratch: &mut Scratch,
    ) -> Result<Vec<T>> {
        let plan = self.plan;
        let rows = plan.rows(b);
        let Scratch {
            pieces: mats,
            weights,
            farthest,
            row,
        } = scratch;

        // Warp what the band needs of each tile.
        let mut places = Vec::new();
        for k in 0..plan.tiles.len() {
            let cols = plan.columns(k, rows.clone());
            if cols.is_empty() {
                continue;
            }
            if mats.len() == places.len() {
                mats.push(Mat::default());
            }
            let img = (self.tile)(k)?;
            self.warp(
                &img,
                &plan.tiles[k].affine,
                &cols,
                &rows,
                &mut mats[places.len()],
            )?;
            places.push((k, cols));
        }
        let flat = mats[..places.len()]
            .iter()
            .map(|m| m.reshape(1, 0))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut pieces = Vec::with_capacity(places.len());
        for ((m, (k, cols)), whole) in flat.iter().zip(&places).zip(mats.iter()) {
            pieces.push(Piece {
                tile: *k,
                x0: cols.start,
                w: cols.len(),
                channels: whole.channels() as usize,
                samples: match Depth::of(whole) {
                    Depth::U8 => Samples::U8(m.data_typed::<u8>()?),
                    Depth::U16 => Samples::U16(m.data_typed::<u16>()?),
                },
            });
        }

        let width = plan.x.len();
        let mut out: Vec<T> = try_zeroed(width * rows.len() * O)?;
        let fill = if self.options.black {
            T::default()
        } else {
            T::rounded(T::MAX)
        };
        let mut ends: Vec<usize> = Vec::new();
        for (r, y) in rows.clone().enumerate() {
            let line = &mut out[r * width * O..(r + 1) * width * O];
            // Between neighbouring ends the set of tiles does not change.
            let span = |p: &Piece| {
                let s = plan.tiles[p.tile].span_at(y);
                s.start as usize..s.end as usize
            };
            ends.clear();
            ends.extend([plan.x.start, plan.x.end]);
            ends.extend(
                pieces
                    .iter()
                    .map(span)
                    .filter(|s| !s.is_empty())
                    .flat_map(|s| [s.start, s.end]),
            );
            ends.sort_unstable();
            ends.dedup();
            for w in ends.windows(2) {
                let (a, b) = (w[0], w[1]);
                let run = &mut line[(a - plan.x.start) * O..(b - plan.x.start) * O];
                let here = || {
                    pieces.iter().filter(|p| {
                        let s = span(p);
                        s.start <= a && b <= s.end
                    })
                };
                let part = |p: &Piece| {
                    let at = (r * p.w + a - p.x0) * p.channels;
                    at..at + (b - a) * p.channels
                };
                match (here().next(), here().nth(1)) {
                    (None, _) => {
                        for px in run.as_chunks_mut::<O>().0 {
                            px[..C].fill(fill);
                            if O > C {
                                px[C] = T::default();
                            }
                        }
                    }
                    (Some(p), None) => with_samples!(&p.samples, T, |s, conv| {
                        let s = &s[part(p)];
                        if p.channels == C {
                            copy_run::<T, _, C, C, O>(s, conv, run);
                        } else {
                            copy_run::<T, _, C, 1, O>(s, conv, run);
                        }
                    }),
                    _ => {
                        let n = b - a;
                        row.sums.clear();
                        row.sums.resize(n * C, 0.0);
                        row.weights.clear();
                        row.weights.resize(n, 0.0);
                        weights.resize(n, 0.0);
                        let power = self.options.power;
                        if power != 6.0 {
                            farthest.clear();
                            farthest.resize(n, 0.0);
                            for p in here() {
                                let t = &plan.tiles[p.tile];
                                distances(t, a, y, weights);
                                for (m, &d) in farthest.iter_mut().zip(weights.iter()) {
                                    *m = m.max(d);
                                }
                            }
                        }
                        for p in here() {
                            distances(&plan.tiles[p.tile], a, y, weights);
                            if power == 6.0 {
                                for w in weights.iter_mut() {
                                    let d2 = *w * *w;
                                    *w = (d2 * d2 * d2).max(MIN_WEIGHT);
                                }
                            } else {
                                // Relative to the largest one: the ratios
                                // are the same and no power underflows.
                                for (w, &m) in weights.iter_mut().zip(farthest.iter()) {
                                    *w = (*w / m).powf(power);
                                }
                            }
                            match &p.samples {
                                Samples::U8(s) => {
                                    let scale = T::MAX / 255.0;
                                    if p.channels == C {
                                        add_run::<_, C, C>(&s[part(p)], scale, weights, row);
                                    } else {
                                        add_run::<_, C, 1>(&s[part(p)], scale, weights, row);
                                    }
                                }
                                Samples::U16(s) => {
                                    let scale = T::MAX / 65535.0;
                                    if p.channels == C {
                                        add_run::<_, C, C>(&s[part(p)], scale, weights, row);
                                    } else {
                                        add_run::<_, C, 1>(&s[part(p)], scale, weights, row);
                                    }
                                }
                            }
                        }
                        finish_run::<T, C, O>(row, run);
                    }
                }
            }
        }
        Ok(out)
    }

    /// The part of a tile that falls on canvas `cols` x `rows`.
    fn warp(
        &self,
        img: &Mat,
        affine: &Rigid,
        cols: &Range<usize>,
        rows: &Range<usize>,
        out: &mut Mat,
    ) -> Result<()> {
        let a = affine.affine();
        let m = Mat::from_slice_2d(&[
            [a[0][0], a[0][1], a[0][2] - cols.start as f64],
            [a[1][0], a[1][1], a[1][2] - rows.start as f64],
        ])?;
        let _pool = cv_threads::in_use();
        imgproc::warp_affine(
            img,
            out,
            &m,
            core::Size::new(cols.len() as i32, rows.len() as i32),
            self.options.interpolation.flag(),
            // Not black: the outermost pixels are interpolated with what
            // lies beyond the edge.
            core::BORDER_REPLICATE,
            Scalar::all(0.0),
            core::AlgorithmHint::ALGO_HINT_DEFAULT,
        )?;
        Ok(())
    }
}

/// Distance to the tile's nearest side, 1 at its centre, for the pixels
/// of row `y` from column `x0` on.
fn distances(t: &Placed, x0: usize, y: usize, out: &mut [f32]) {
    let row = t.row(y);
    for (k, d) in out.iter_mut().enumerate() {
        *d = (t.distance((x0 + k) as f64, row) * t.norm) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::core::{CV_16UC1, CV_8UC1, CV_8UC3};

    fn flat(w: i32, h: i32, v: f64) -> Mat {
        Mat::new_rows_cols_with_default(h, w, CV_8UC1, Scalar::all(v)).unwrap()
    }

    const GRAY: BlendOptions = BlendOptions {
        colors: 1,
        depth: Depth::U8,
        alpha: false,
        power: 6.0,
        black: false,
        interpolation: Interpolation::Cubic,
    };

    /// Blend tiles onto a `w` x `h` canvas; size, bytes and gap count.
    fn blend(
        w: usize,
        h: usize,
        o: BlendOptions,
        tiles: Vec<(Mat, Rigid)>,
    ) -> (Size, Vec<u8>, usize) {
        let placed: Vec<(Size, Rigid)> = tiles
            .iter()
            .map(|(m, a)| (crate::image::size_of(m), *a))
            .collect();
        let mats: Vec<Arc<Mat>> = tiles.into_iter().map(|(m, _)| Arc::new(m)).collect();
        let plan = Plan::new(&placed, Size { w, h });
        let r = Renderer {
            plan: &plan,
            options: o,
            tile: &|k| Ok(mats[k].clone()),
        };
        let (mut all, mut band, mut scratch) = (Vec::new(), Vec::new(), Scratch::default());
        for b in 0..plan.bands() {
            r.band(b, &mut scratch, &mut band).unwrap();
            all.extend_from_slice(&band);
        }
        (plan.size(), all, plan.gaps)
    }

    fn gray(w: usize, h: usize, power: f32, tiles: Vec<(Mat, Rigid)>) -> (Size, Vec<u8>, usize) {
        blend(w, h, BlendOptions { power, ..GRAY }, tiles)
    }

    /// The spans are exactly the pixels whose centre is inside the tile.
    #[test]
    fn coverage_matches_the_definition() {
        let canvas = Size { w: 90, h: 80 };
        let tile = Size { w: 40, h: 25 };
        for (theta, tx, ty) in [
            (0.0, 3.0, 4.0),
            (0.0, 3.5, 4.4999),
            (1e-13, 3.0, 4.0),
            (1e-7, 3.0, 4.5),
            (0.02, 10.2, 7.7),
            (-0.7, 5.0, 40.0),
            (std::f64::consts::FRAC_PI_2, 60.0, 3.0),
            (3.0, 70.0, 60.0),
        ] {
            let a = Rigid::from_angle(theta, tx, ty);
            let p = Placed::new(tile, &a, canvas);
            let (x0, y0, x1, y1) = tile_bbox(tile, &a, canvas);
            let mut covered = 0;
            for y in 0..canvas.h {
                let s = p.span_at(y);
                for x in 0..canvas.w {
                    let q = a.inverse().apply(&crate::Point::new(x as f64, y as f64));
                    let edge = [q.x + 0.5, 39.5 - q.x, q.y + 0.5, 24.5 - q.y]
                        .into_iter()
                        .fold(f64::MAX, f64::min);
                    let boxed = (x0..x1).contains(&x) && (y0..y1).contains(&y);
                    if edge.abs() > 1e-6 {
                        assert_eq!(
                            s.contains(&(x as u32)),
                            edge > 0.0 && boxed,
                            "{theta} {x},{y}"
                        );
                    }
                    covered += usize::from(s.contains(&(x as u32)));
                }
            }
            let plan = Plan::new(&[(tile, a)], canvas);
            let size = plan.size();
            assert_eq!(plan.gaps, size.w * size.h - covered, "{theta}");
        }
    }

    /// One untilted tile comes back unchanged, in every sample format.
    #[test]
    fn single_tile_is_exact() {
        let noise = |n: usize| -> Vec<u8> { (0..n).map(|k| (k * 37 % 251) as u8).collect() };
        let (w, h) = (50, 300); // three bands
        let rgb = Mat::new_rows_cols_with_data(h, w * 3, &noise((w * h * 3) as usize))
            .unwrap()
            .reshape(3, h)
            .unwrap()
            .try_clone()
            .unwrap();
        let gray8 = Mat::new_rows_cols_with_data(h, w, &noise((w * h) as usize))
            .unwrap()
            .try_clone()
            .unwrap();
        let mut gray16 = Mat::default();
        gray8.convert_to(&mut gray16, CV_16UC1, 200.0, 3.0).unwrap();
        for interpolation in [
            Interpolation::Cubic,
            Interpolation::Linear,
            Interpolation::Lanczos4,
            Interpolation::Nearest,
        ] {
            let run = |m: &Mat, colors, depth, alpha| {
                let o = BlendOptions {
                    colors,
                    depth,
                    alpha,
                    interpolation,
                    ..GRAY
                };
                let (size, px, gaps) = blend(60, 310, o, vec![(m.clone(), Rigid::identity())]);
                assert_eq!((size, gaps), (Size { w: 50, h: 300 }, 0));
                px
            };
            assert_eq!(run(&rgb, 3, Depth::U8, false), noise((w * h * 3) as usize));
            let rgba = run(&rgb, 3, Depth::U8, true);
            for (p, q) in rgba.chunks(4).zip(noise((w * h * 3) as usize).chunks(3)) {
                assert_eq!((&p[..3], p[3]), (q, 255));
            }
            assert_eq!(run(&gray8, 1, Depth::U8, false), noise((w * h) as usize));
            let wide = |px: &[u8]| -> Vec<u16> {
                px.chunks(2)
                    .map(|b| u16::from_le_bytes([b[0], b[1]]))
                    .collect()
            };
            // Grey 8 bit in a colour 16-bit group (К-2).
            let mixed = wide(&run(&gray8, 3, Depth::U16, true));
            for (p, &v) in mixed.chunks(4).zip(&noise((w * h) as usize)) {
                let v = u16::from(v) * 257;
                assert_eq!(p, [v, v, v, 65535]);
            }
            let g = wide(&run(&gray16, 1, Depth::U16, false));
            for (&p, &v) in g.iter().zip(&noise((w * h) as usize)) {
                assert_eq!(p, u16::from(v) * 200 + 3);
            }
        }
    }

    /// Blended pixels of differing formats: an 8-bit grey and a 16-bit
    /// colour tile of the same shade give that shade.
    #[test]
    fn mixed_formats_blend_to_the_same_shade() {
        let a = flat(200, 150, 100.0);
        let b = Mat::new_rows_cols_with_default(
            150,
            200,
            core::CV_MAKETYPE(core::CV_16U, 3),
            Scalar::all(25700.0),
        )
        .unwrap();
        let o = BlendOptions {
            colors: 3,
            depth: Depth::U16,
            alpha: true,
            ..GRAY
        };
        let tiles = vec![
            (a, Rigid::identity()),
            (b, Rigid::from_angle(0.01, 100.0, 0.0)),
        ];
        let (_, px, _) = blend(301, 160, o, tiles);
        for p in px.chunks(8).filter(|p| p[6..] == [255, 255]) {
            for c in p[..6].chunks(2) {
                assert!(u16::from_le_bytes([c[0], c[1]]).abs_diff(25700) <= 1);
            }
        }
    }

    /// Uncovered pixels: white under alpha 0, or the background.
    #[test]
    fn background_of_uncovered_pixels() {
        let tiles = || {
            let m = Mat::new_rows_cols_with_default(20, 20, CV_8UC3, Scalar::all(77.0)).unwrap();
            vec![
                (m.clone(), Rigid::identity()),
                (m, Rigid::from_angle(0.0, 40.0, 40.0)),
            ]
        };
        for (alpha, black, want) in [
            (true, false, vec![255, 255, 255, 0]),
            (false, false, vec![255; 3]),
            (false, true, vec![0; 3]),
        ] {
            let o = BlendOptions {
                colors: 3,
                alpha,
                black,
                ..GRAY
            };
            let (size, px, gaps) = blend(61, 61, o, tiles());
            assert_eq!((size, gaps), (Size { w: 60, h: 60 }, 3600 - 800));
            let at = (30 * 60 + 30) * want.len();
            assert_eq!(px[at..at + want.len()], want);
        }
    }

    /// К-3 as seen on real scans: the untilted reference tile ends in a
    /// white scanner margin, the next tile has paper there.
    #[test]
    fn white_margin_of_untilted_tile_does_not_show() {
        for theta in [0.0, 0.002] {
            let mut a = flat(400, 300, 200.0);
            Mat::roi_mut(&mut a, core::Rect::new(380, 0, 20, 300))
                .unwrap()
                .set_to(&Scalar::all(255.0), &core::no_array())
                .unwrap();
            let b = flat(400, 300, 200.0);
            let (size, px, _) = gray(
                601,
                301,
                6.0,
                vec![
                    (a, Rigid::identity()),
                    (b, Rigid::from_angle(theta, 200.0, 0.0)),
                ],
            );
            for y in 50..250 {
                for x in 210..590 {
                    let v = px[y * size.w + x];
                    assert!((199..=201).contains(&v), "theta {theta}: {v} at {x}, {y}");
                }
            }
        }
    }

    /// П-3 on flat tiles, 20 levels apart, with and without tilt.
    #[test]
    fn seam_is_smooth_with_and_without_tilt() {
        for theta in [0.0, 0.01] {
            let (size, px, _) = gray(
                601,
                310,
                6.0,
                vec![
                    (flat(400, 300, 200.0), Rigid::identity()),
                    (flat(400, 300, 180.0), Rigid::from_angle(theta, 200.0, 0.0)),
                ],
            );
            for y in 55..245 {
                let row = &px[y * size.w + 5..y * size.w + 590];
                for (x, w) in row.windows(2).enumerate() {
                    let step = w[0].abs_diff(w[1]);
                    assert!(step <= 3, "theta {theta}: step {step} at {}, {y}", x + 5);
                }
            }
        }
    }

    /// Weights near the edge must not underflow to "not covered".
    #[test]
    fn covered_up_to_the_edge_at_any_power() {
        for power in [0.0, 1.0, 6.0, 50.0] {
            let (size, px, gaps) = gray(
                400,
                300,
                power,
                vec![(flat(400, 300, 90.0), Rigid::identity())],
            );
            assert_eq!((size, gaps), (Size { w: 400, h: 300 }, 0), "power {power}");
            assert!(px.iter().all(|&v| v == 90), "power {power}");
        }
    }

    /// Narrow overlaps at high powers: the nearer tile wins, nothing
    /// underflows to a gap or an even mix.
    #[test]
    fn high_powers_keep_the_right_tile() {
        let (size, px, gaps) = gray(
            780,
            300,
            100.0,
            vec![
                (flat(400, 300, 200.0), Rigid::identity()),
                (flat(400, 300, 100.0), Rigid::from_angle(0.0, 380.0, 0.0)),
            ],
        );
        assert_eq!(gaps, 0);
        let row = &px[150 * size.w..151 * size.w];
        assert_eq!((row[381], row[398]), (200, 100));
    }
}
