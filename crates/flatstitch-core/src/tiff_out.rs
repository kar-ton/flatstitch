//! Lossless TIFF output: 8/16 bit, gray / gray+alpha / RGB / RGBA, alpha
//! tagged as unassociated (UNASSALPHA), automatic BigTIFF above 3.8 GiB
//! (TZ F-9, F-12), resolution and ICC profile (Я-1).
//!
//! A small writer of its own rather than the `tiff` crate's encoder: the
//! strips are compressed by the threads that blend them (Ш-6) and only
//! appended here, and the tags, which need every strip's position, come
//! last. The file grows under a temporary name and gets its real one when
//! it is complete (Я-4).

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::canvas::Size;
use crate::error::Result;

/// Classic TIFF stops at 4 GiB; switch to BigTIFF with some margin.
pub const BIGTIFF_THRESHOLD_BYTES: u64 = (3.8 * 1024.0 * 1024.0 * 1024.0) as u64;

/// Target uncompressed strip size.
const STRIP_BYTES: usize = 256 * 1024;
/// Canvas rows blended as one piece (Ш-5). Strips divide it evenly.
pub const BAND_ROWS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Compression {
    Lzw,
    /// Deflate, level 1: faster than LZW and smaller (Ш-6).
    #[default]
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
}

/// Level 1. Not `CompressionLvl::fastest()`: that is level 0, which does
/// not compress at all.
const DEFLATE_LEVEL: libdeflater::CompressionLvl = match libdeflater::CompressionLvl::new(1) {
    Ok(l) => l,
    Err(_) => libdeflater::CompressionLvl::best(),
};

/// Compresses strips; one per thread, as Deflate reuses its tables.
pub struct Packer {
    compression: Compression,
    deflate: libdeflater::Compressor,
}

impl Packer {
    pub fn new(compression: Compression) -> Packer {
        Packer {
            compression,
            deflate: libdeflater::Compressor::new(DEFLATE_LEVEL),
        }
    }

    pub fn pack(&mut self, data: &[u8]) -> std::io::Result<Vec<u8>> {
        match self.compression {
            Compression::None => Ok(data.to_vec()),
            Compression::Lzw => {
                weezl::encode::Encoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8)
                    .encode(data)
                    .map_err(std::io::Error::other)
            }
            Compression::Zlib => {
                let mut out = vec![0; self.deflate.zlib_compress_bound(data.len())];
                let n = self
                    .deflate
                    .zlib_compress(data, &mut out)
                    .map_err(std::io::Error::other)?;
                out.truncate(n);
                out.shrink_to_fit(); // finished strips wait in a queue
                Ok(out)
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
const RATIONAL: u16 = 5;
const UNDEFINED: u16 = 7;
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

/// Dots per inch as a fraction: whole numbers stay whole.
fn rational(tag: u16, v: f64) -> Entry {
    let (num, den) = if v.fract() == 0.0 {
        (v as u32, 1u32)
    } else {
        ((v * 10_000.0).round() as u32, 10_000)
    };
    Entry {
        tag,
        typ: RATIONAL,
        count: 1,
        bytes: [num.to_le_bytes(), den.to_le_bytes()].concat(),
    }
}

/// Everything about the image except its pixels.
#[derive(Clone, Copy, Debug)]
pub struct TiffSpec<'a> {
    pub size: Size,
    /// Samples per pixel, alpha included.
    pub channels: usize,
    /// Bits per sample, 8 or 16.
    pub bits: u16,
    pub has_alpha: bool,
    pub compression: Compression,
    /// Dots per inch, horizontal and vertical.
    pub dpi: Option<[f64; 2]>,
    pub icc: Option<&'a [u8]>,
}

impl TiffSpec<'_> {
    pub fn row_bytes(&self) -> usize {
        self.size.w * self.channels * usize::from(self.bits / 8)
    }

    /// Whether the uncompressed image needs BigTIFF (F-12).
    pub fn needs_big(&self) -> bool {
        self.row_bytes() as u64 * self.size.h as u64 > BIGTIFF_THRESHOLD_BYTES
    }

    /// Rows per strip: the largest power of two up to [`BAND_ROWS`] that
    /// keeps a strip near [`STRIP_BYTES`], so a band is whole strips.
    pub fn rows_per_strip(&self) -> usize {
        let fit = (STRIP_BYTES / self.row_bytes().max(1)).clamp(1, BAND_ROWS);
        1 << fit.ilog2()
    }
}

/// Appends compressed strips, top to bottom, then the tags.
pub struct TiffWriter<'a, W: Write + Seek> {
    out: W,
    spec: TiffSpec<'a>,
    big: bool,
    pos: u64,
    strip_offsets: Vec<u64>,
    strip_counts: Vec<u64>,
}

impl<'a, W: Write + Seek> TiffWriter<'a, W> {
    pub fn new(mut out: W, spec: TiffSpec<'a>, big: bool) -> Result<Self> {
        // Header; the first IFD offset is patched at the end.
        out.write_all(b"II")?;
        if big {
            out.write_all(&43u16.to_le_bytes())?;
            out.write_all(&8u16.to_le_bytes())?;
            out.write_all(&0u16.to_le_bytes())?;
            out.write_all(&0u64.to_le_bytes())?;
        } else {
            out.write_all(&42u16.to_le_bytes())?;
            out.write_all(&0u32.to_le_bytes())?;
        }
        Ok(TiffWriter {
            out,
            spec,
            big,
            pos: if big { 16 } else { 8 },
            strip_offsets: Vec::new(),
            strip_counts: Vec::new(),
        })
    }

    /// The next strip: [`TiffSpec::rows_per_strip`] rows (the last one
    /// may be shorter), compressed by a [`Packer`].
    pub fn strip(&mut self, packed: &[u8]) -> Result<()> {
        self.strip_offsets.push(self.pos);
        self.strip_counts.push(packed.len() as u64);
        self.out.write_all(packed)?;
        self.pos += packed.len() as u64;
        Ok(())
    }

    /// Writes the tags and flushes; returns the underlying file.
    pub fn finish(self) -> Result<W> {
        let TiffWriter {
            mut out,
            spec,
            big,
            mut pos,
            strip_offsets,
            strip_counts,
        } = self;
        let spp = spec.channels;
        let photometric: u16 = if spp >= 3 { 2 } else { 1 };
        let mut entries = vec![
            long(256, spec.size.w as u32),
            long(257, spec.size.h as u32),
            shorts(258, &vec![spec.bits; spp]),
            shorts(259, &[spec.compression.tag_value()]),
            shorts(262, &[photometric]),
            offsets(273, &strip_offsets, big)?,
            shorts(277, &[spp as u16]),
            long(278, spec.rows_per_strip() as u32),
            offsets(279, &strip_counts, big)?,
            shorts(284, &[1]),
            ascii(305, concat!("flatstitch ", env!("CARGO_PKG_VERSION"))),
        ];
        if let Some([x, y]) = spec.dpi {
            entries.push(rational(282, x));
            entries.push(rational(283, y));
            entries.push(shorts(296, &[2])); // inch
        }
        if spec.has_alpha {
            // 2 = unassociated alpha: colour values are not premultiplied.
            entries.push(shorts(338, &[2]));
        }
        entries.push(shorts(339, &vec![1; spp]));
        if let Some(icc) = spec.icc {
            entries.push(Entry {
                tag: 34675,
                typ: UNDEFINED,
                count: icc.len() as u64,
                bytes: icc.to_vec(),
            });
        }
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
            let ifd = u32::try_from(ifd)
                .map_err(|_| std::io::Error::other("file exceeds classic TIFF"))?;
            out.seek(SeekFrom::Start(4))?;
            out.write_all(&ifd.to_le_bytes())?;
        }
        out.flush()?;
        Ok(out)
    }
}

/// A file that appears under its name only when complete (Я-4): written
/// beside it under a temporary name, removed again unless [`commit`]
/// is reached.
///
/// [`commit`]: PendingFile::commit
pub struct PendingFile {
    tmp: tempfile::NamedTempFile,
    dest: PathBuf,
}

impl PendingFile {
    /// Creates missing parent folders. A symbolic link is followed, so
    /// its target is replaced and not the link.
    pub fn create(dest: &Path) -> Result<PendingFile> {
        let dest = std::fs::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
        // Renaming would replace a device or a folder itself.
        if std::fs::metadata(&dest).is_ok_and(|m| !m.is_file()) {
            return Err(std::io::Error::other(format!("not a file: {}", dest.display())).into());
        }
        let folder = match dest.parent() {
            Some(p) if !p.as_os_str().is_empty() => {
                std::fs::create_dir_all(p)?;
                p
            }
            _ => Path::new("."),
        };
        let mut b = tempfile::Builder::new();
        // Not an image extension: a leftover of a killed process must not
        // be taken for a scan.
        b.prefix(".flatstitch-").suffix(".part");
        #[cfg(unix)]
        {
            // Ordinary permissions (less the umask), not owner-only.
            use std::os::unix::fs::PermissionsExt;
            b.permissions(std::fs::Permissions::from_mode(0o666));
        }
        let tmp = b.tempfile_in(folder)?;
        if let Ok(old) = std::fs::metadata(&dest) {
            // A replaced file keeps its permissions; not worth failing for.
            let _ = tmp.as_file().set_permissions(old.permissions());
        }
        Ok(PendingFile { tmp, dest })
    }

    pub fn file(&self) -> &File {
        self.tmp.as_file()
    }

    /// Give the finished file its name, replacing an existing file.
    pub fn commit(self) -> Result<()> {
        self.tmp.persist(&self.dest).map_err(|e| e.error)?;
        Ok(())
    }
}

/// Buffered [`TiffWriter`] on a pending file.
pub fn writer_on<'a>(
    file: &'a PendingFile,
    spec: TiffSpec<'a>,
    big: bool,
) -> Result<TiffWriter<'a, BufWriter<&'a File>>> {
    TiffWriter::new(BufWriter::with_capacity(1 << 20, file.file()), spec, big)
}

/// Pixels of a whole image held in memory (tests only).
#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Pixels {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

#[cfg(test)]
pub(crate) struct OutputImage {
    pub size: Size,
    pub channels: usize,
    pub has_alpha: bool,
    pub pixels: Pixels,
}

/// Write a whole image with the container chosen by the caller.
#[cfg(test)]
pub(crate) fn save_tiff_as(
    path: &Path,
    img: &OutputImage,
    compression: Compression,
    big: bool,
) -> Result<()> {
    let (bits, bytes) = match &img.pixels {
        Pixels::U8(v) => (8, v.clone()),
        Pixels::U16(v) => (16, v.iter().flat_map(|s| s.to_le_bytes()).collect()),
    };
    let spec = TiffSpec {
        size: img.size,
        channels: img.channels,
        bits,
        has_alpha: img.has_alpha,
        compression,
        dpi: None,
        icc: None,
    };
    let file = PendingFile::create(path)?;
    let mut w = writer_on(&file, spec, big)?;
    let mut packer = Packer::new(compression);
    for strip in bytes.chunks(spec.row_bytes() * spec.rows_per_strip()) {
        w.strip(&packer.pack(strip)?)?;
    }
    w.finish()?;
    file.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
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
            img.size.h,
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

    #[test]
    fn resolution_and_profile_tags() {
        use crate::meta::{tests::fake_icc, ScanMeta};
        let dir = std::env::temp_dir().join(format!("fs-tiff-meta-{}", std::process::id()));
        let icc = fake_icc(b"GRAY", 999);
        for big in [false, true] {
            for dpi in [[600.0, 600.0], [299.72, 300.0]] {
                let spec = TiffSpec {
                    size: Size { w: 3, h: 1 },
                    channels: 1,
                    bits: 8,
                    has_alpha: false,
                    compression: Compression::None,
                    dpi: Some(dpi),
                    icc: Some(&icc),
                };
                let p = dir.join("m.tiff");
                let f = PendingFile::create(&p).unwrap();
                let mut w = writer_on(&f, spec, big).unwrap();
                w.strip(&[1, 2, 3]).unwrap();
                w.finish().unwrap();
                f.commit().unwrap();
                let m = ScanMeta::read(&std::fs::read(&p).unwrap());
                assert_eq!(m.dpi, Some(dpi));
                assert_eq!(m.icc.as_deref(), Some(icc.as_slice()));
                let mut d = Decoder::new(File::open(&p).unwrap()).unwrap();
                assert_eq!(d.get_tag_u32(Tag::ResolutionUnit).unwrap(), 2);
                assert!(matches!(d.read_image().unwrap(), DecodingResult::U8(v) if v == [1, 2, 3]));
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn strips_divide_a_band() {
        for w in [1, 500, 7020, 100_000] {
            let spec = TiffSpec {
                size: Size { w, h: 1000 },
                channels: 4,
                bits: 8,
                has_alpha: true,
                compression: Compression::None,
                dpi: None,
                icc: None,
            };
            let r = spec.rows_per_strip();
            assert!(r >= 1 && BAND_ROWS.is_multiple_of(r), "{w}: {r}");
        }
    }

    /// Я-4: an abandoned file leaves nothing behind and an existing one
    /// untouched; a finished one has ordinary permissions.
    #[test]
    fn pending_file_appears_only_when_complete() {
        let dir = std::env::temp_dir().join(format!("fs-pending-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let dest = dir.join("sub/out.tiff");
        let names = || std::fs::read_dir(dir.join("sub")).unwrap().count();

        let f = PendingFile::create(&dest).unwrap();
        f.file().write_all(b"half").unwrap();
        assert!(!dest.exists());
        drop(f);
        assert_eq!(names(), 0);

        std::fs::write(&dest, b"old").unwrap();
        let f = PendingFile::create(&dest).unwrap();
        f.file().write_all(b"new").unwrap();
        drop(f);
        assert_eq!(std::fs::read(&dest).unwrap(), b"old");
        let f = PendingFile::create(&dest).unwrap();
        f.file().write_all(b"new").unwrap();
        f.commit().unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
        assert_eq!(names(), 1);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            let plain = dir.join("plain");
            std::fs::write(&plain, b"x").unwrap();
            let fresh = dir.join("fresh.tiff");
            PendingFile::create(&fresh).unwrap().commit().unwrap();
            assert_eq!(mode(&fresh), mode(&plain));
            // A link stays a link; its target is replaced.
            let link = dir.join("link.tiff");
            std::os::unix::fs::symlink(&dest, &link).unwrap();
            let f = PendingFile::create(&link).unwrap();
            f.file().write_all(b"via link").unwrap();
            f.commit().unwrap();
            assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(std::fs::read(&dest).unwrap(), b"via link");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// libdeflater's "fastest" level only stores the data: files were as
    /// large as without compression.
    #[test]
    fn deflate_compresses() {
        // A drawing: paper with a little noise and lines.
        let strip: Vec<u8> = (0..200_000u32)
            .map(|k| match (k / 4) % 97 {
                0..=3 => 30,
                m => 250 + (m.wrapping_mul(k / 4) >> 3 & 1) as u8,
            })
            .collect();
        let size = |c| Packer::new(c).pack(&strip).unwrap().len();
        let (zlib, none) = (size(Compression::Zlib), size(Compression::None));
        assert!(zlib < none / 3, "{zlib} of {none} bytes");
    }
}
