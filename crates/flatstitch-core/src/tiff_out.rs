//! Lossless TIFF output (port of `io_utils.save_tiff`): 8/16 bit, gray /
//! gray+alpha / RGB / RGBA, alpha tagged as unassociated (UNASSALPHA),
//! automatic BigTIFF above 3.8 GiB (TZ F-9, F-12).
//!
//! A small writer of its own rather than the `tiff` crate's encoder, so
//! that strips are compressed in parallel - like `tifffile` does - which
//! makes LZW/Deflate output an order of magnitude faster on large sheets.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::str::FromStr;

use rayon::prelude::*;

use crate::compositor::{OutputImage, Pixels};
use crate::error::Result;

/// Classic TIFF stops at 4 GiB; switch to BigTIFF with some margin.
pub const BIGTIFF_THRESHOLD_BYTES: u64 = (3.8 * 1024.0 * 1024.0 * 1024.0) as u64;

/// Target uncompressed strip size.
const STRIP_BYTES: usize = 256 * 1024;
/// Strips compressed per parallel batch (bounds the memory held).
const BATCH: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Compression {
    #[default]
    Lzw,
    Zlib,
    None,
}

impl Compression {
    pub fn name(self) -> &'static str {
        match self {
            Compression::Lzw => "lzw",
            Compression::Zlib => "zlib",
            Compression::None => "none",
        }
    }

    /// Value of the Compression tag: 1 none, 5 LZW, 8 Adobe Deflate (zlib).
    pub fn tag_value(self) -> u16 {
        match self {
            Compression::None => 1,
            Compression::Lzw => 5,
            Compression::Zlib => 8,
        }
    }

    fn compress(self, data: &[u8]) -> std::io::Result<Vec<u8>> {
        match self {
            Compression::None => Ok(data.to_vec()),
            Compression::Lzw => {
                weezl::encode::Encoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8)
                    .encode(data)
                    .map_err(std::io::Error::other)
            }
            Compression::Zlib => {
                let mut e = flate2::write::ZlibEncoder::new(
                    Vec::with_capacity(data.len() / 2),
                    flate2::Compression::new(6),
                );
                e.write_all(data)?;
                e.finish()
            }
        }
    }
}

impl FromStr for Compression {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s {
            "lzw" => Ok(Compression::Lzw),
            "zlib" | "deflate" => Ok(Compression::Zlib),
            "none" => Ok(Compression::None),
            other => Err(other.to_string()),
        }
    }
}

// Field types.
const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const LONG8: u16 = 16;

/// One IFD entry with its value already serialised little-endian.
struct Entry {
    tag: u16,
    typ: u16,
    count: u64,
    bytes: Vec<u8>,
}

fn shorts(tag: u16, v: &[u16]) -> Entry {
    Entry {
        tag,
        typ: SHORT,
        count: v.len() as u64,
        bytes: v.iter().flat_map(|x| x.to_le_bytes()).collect(),
    }
}

fn long(tag: u16, v: u32) -> Entry {
    Entry {
        tag,
        typ: LONG,
        count: 1,
        bytes: v.to_le_bytes().to_vec(),
    }
}

fn offsets(tag: u16, v: &[u64], big: bool) -> Result<Entry> {
    Ok(if big {
        Entry {
            tag,
            typ: LONG8,
            count: v.len() as u64,
            bytes: v.iter().flat_map(|x| x.to_le_bytes()).collect(),
        }
    } else {
        let mut bytes = Vec::with_capacity(v.len() * 4);
        for &x in v {
            let x = u32::try_from(x)
                .map_err(|_| std::io::Error::other("offset exceeds classic TIFF"))?;
            bytes.extend_from_slice(&x.to_le_bytes());
        }
        Entry {
            tag,
            typ: LONG,
            count: v.len() as u64,
            bytes,
        }
    })
}

fn ascii(tag: u16, s: &str) -> Entry {
    let mut bytes = s.as_bytes().to_vec();
    bytes.push(0);
    Entry {
        tag,
        typ: ASCII,
        count: bytes.len() as u64,
        bytes,
    }
}

/// Raw little-endian bytes of rows `y0..y1`.
fn strip_bytes(img: &OutputImage, y0: usize, y1: usize) -> Vec<u8> {
    let row = img.size.w * img.channels;
    match &img.pixels {
        Pixels::U8(v) => v[y0 * row..y1 * row].to_vec(),
        Pixels::U16(v) => v[y0 * row..y1 * row]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect(),
    }
}

fn write_tiff<W: Write + Seek>(
    out: &mut W,
    img: &OutputImage,
    compression: Compression,
    big: bool,
) -> Result<()> {
    let (w, h, spp) = (img.size.w, img.size.h, img.channels);
    let bits: u16 = match img.pixels {
        Pixels::U8(_) => 8,
        Pixels::U16(_) => 16,
    };
    let row_bytes = (w * spp * usize::from(bits / 8)).max(1);
    let rows_per_strip = (STRIP_BYTES / row_bytes).clamp(1, h.max(1));
    let n_strips = h.div_ceil(rows_per_strip);

    // Header; the first IFD offset is patched at the end.
    if big {
        out.write_all(b"II")?;
        out.write_all(&43u16.to_le_bytes())?;
        out.write_all(&8u16.to_le_bytes())?;
        out.write_all(&0u16.to_le_bytes())?;
        out.write_all(&0u64.to_le_bytes())?;
    } else {
        out.write_all(b"II")?;
        out.write_all(&42u16.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?;
    }
    let mut pos: u64 = if big { 16 } else { 8 };

    let mut strip_offsets = Vec::with_capacity(n_strips);
    let mut strip_counts = Vec::with_capacity(n_strips);
    let strips: Vec<usize> = (0..n_strips).collect();
    for batch in strips.chunks(BATCH) {
        let packed: Vec<Vec<u8>> = batch
            .par_iter()
            .map(|&s| {
                let y0 = s * rows_per_strip;
                let y1 = (y0 + rows_per_strip).min(h);
                compression.compress(&strip_bytes(img, y0, y1))
            })
            .collect::<std::io::Result<_>>()?;
        for p in packed {
            strip_offsets.push(pos);
            strip_counts.push(p.len() as u64);
            out.write_all(&p)?;
            pos += p.len() as u64;
        }
    }

    let photometric: u16 = if spp >= 3 { 2 } else { 1 };
    let mut entries = vec![
        long(256, w as u32),
        long(257, h as u32),
        shorts(258, &vec![bits; spp]),
        shorts(259, &[compression.tag_value()]),
        shorts(262, &[photometric]),
        offsets(273, &strip_offsets, big)?,
        shorts(277, &[spp as u16]),
        long(278, rows_per_strip as u32),
        offsets(279, &strip_counts, big)?,
        shorts(284, &[1]),
        ascii(305, concat!("flatstitch ", env!("CARGO_PKG_VERSION"))),
    ];
    if img.has_alpha {
        // 2 = unassociated alpha: colour values are not premultiplied.
        entries.push(shorts(338, &[2]));
    }
    entries.push(shorts(339, &vec![1; spp]));
    entries.sort_by_key(|e| e.tag);

    // Values that do not fit inline go before the IFD, word-aligned.
    let inline = if big { 8 } else { 4 };
    let mut value_offsets = Vec::with_capacity(entries.len());
    for e in &entries {
        if e.bytes.len() > inline {
            if pos % 2 == 1 {
                out.write_all(&[0])?;
                pos += 1;
            }
            value_offsets.push(Some(pos));
            out.write_all(&e.bytes)?;
            pos += e.bytes.len() as u64;
        } else {
            value_offsets.push(None);
        }
    }
    if pos % 2 == 1 {
        out.write_all(&[0])?;
        pos += 1;
    }

    let ifd = pos;
    if big {
        out.write_all(&(entries.len() as u64).to_le_bytes())?;
    } else {
        out.write_all(&(entries.len() as u16).to_le_bytes())?;
    }
    for (e, off) in entries.iter().zip(&value_offsets) {
        out.write_all(&e.tag.to_le_bytes())?;
        out.write_all(&e.typ.to_le_bytes())?;
        let mut field = vec![0u8; inline];
        match off {
            Some(o) if big => field.copy_from_slice(&o.to_le_bytes()),
            Some(o) => field.copy_from_slice(&(*o as u32).to_le_bytes()),
            None => field[..e.bytes.len()].copy_from_slice(&e.bytes),
        }
        if big {
            out.write_all(&e.count.to_le_bytes())?;
        } else {
            out.write_all(&(e.count as u32).to_le_bytes())?;
        }
        out.write_all(&field)?;
    }
    // No further IFDs.
    out.write_all(&vec![0u8; inline])?;

    if big {
        out.seek(SeekFrom::Start(8))?;
        out.write_all(&ifd.to_le_bytes())?;
    } else {
        let ifd =
            u32::try_from(ifd).map_err(|_| std::io::Error::other("file exceeds classic TIFF"))?;
        out.seek(SeekFrom::Start(4))?;
        out.write_all(&ifd.to_le_bytes())?;
    }
    out.flush()?;
    Ok(())
}

/// Write `img` to `path`, creating parent folders. Returns whether
/// BigTIFF was used.
pub fn save_tiff(path: &Path, img: &OutputImage, compression: Compression) -> Result<bool> {
    save_tiff_as(
        path,
        img,
        compression,
        img.byte_len() > BIGTIFF_THRESHOLD_BYTES,
    )
}

/// Like [`save_tiff`] with the container chosen by the caller.
pub fn save_tiff_as(
    path: &Path,
    img: &OutputImage,
    compression: Compression,
    big: bool,
) -> Result<bool> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut file = BufWriter::with_capacity(1 << 20, File::create(path)?);
    write_tiff(&mut file, img, compression, big)?;
    Ok(big)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Size;
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::tags::Tag;

    struct Read {
        data: DecodingResult,
        extra: Vec<u16>,
        compression: u16,
        photometric: u16,
    }

    fn roundtrip(img: &OutputImage, c: Compression, big: bool) -> Read {
        let dir = std::env::temp_dir().join(format!("fs-tiff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(format!(
            "t{}-{}-{}-{big}.tiff",
            img.channels,
            img.byte_len(),
            c.name()
        ));
        save_tiff_as(&p, img, c, big).unwrap();
        let mut dec = Decoder::new(File::open(&p).unwrap()).unwrap();
        let r = Read {
            extra: dec.get_tag_u16_vec(Tag::ExtraSamples).unwrap_or_default(),
            compression: dec.get_tag_u32(Tag::Compression).unwrap() as u16,
            photometric: dec.get_tag_u32(Tag::PhotometricInterpretation).unwrap() as u16,
            data: dec.read_image().unwrap(),
        };
        std::fs::remove_file(&p).ok();
        r
    }

    fn noise8(n: usize) -> Vec<u8> {
        let mut rng = crate::rng::Pcg32::new(7);
        (0..n).map(|_| rng.next_u32() as u8).collect()
    }

    #[test]
    fn rgba8_all_compressions_and_containers() {
        // Tall enough for several strips and batches.
        let (w, h) = (300, 1200);
        let px = noise8(w * h * 4);
        let img = OutputImage {
            size: Size { w, h },
            channels: 4,
            has_alpha: true,
            pixels: Pixels::U8(px.clone()),
        };
        for c in [Compression::Lzw, Compression::Zlib, Compression::None] {
            for big in [false, true] {
                let r = roundtrip(&img, c, big);
                assert_eq!(r.extra, vec![2]);
                assert_eq!(r.compression, c.tag_value());
                assert_eq!(r.photometric, 2);
                assert!(
                    matches!(&r.data, DecodingResult::U8(v) if *v == px),
                    "{c:?} big={big}"
                );
            }
        }
    }

    #[test]
    fn gray16_and_gray_alpha() {
        let px: Vec<u16> = (0..12).map(|v| v * 5000 + 1).collect();
        let img = OutputImage {
            size: Size { w: 4, h: 3 },
            channels: 1,
            has_alpha: false,
            pixels: Pixels::U16(px.clone()),
        };
        let r = roundtrip(&img, Compression::Zlib, false);
        assert!(r.extra.is_empty());
        assert_eq!(r.photometric, 1);
        assert!(matches!(r.data, DecodingResult::U16(v) if v == px));

        let ga = OutputImage {
            size: Size { w: 3, h: 2 },
            channels: 2,
            has_alpha: true,
            pixels: Pixels::U16((0..12).map(|v| v * 4000).collect()),
        };
        let r = roundtrip(&ga, Compression::Lzw, true);
        assert_eq!(r.extra, vec![2]);
        assert!(
            matches!(r.data, DecodingResult::U16(v) if v == (0..12).map(|v| v * 4000).collect::<Vec<u16>>())
        );
    }
}
