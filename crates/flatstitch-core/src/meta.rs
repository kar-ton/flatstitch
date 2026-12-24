//! Resolution and colour profile of a scan (Я-1), read from the file's
//! own headers: OpenCV gives pixels only. PNG, JPEG, TIFF and BMP.
//! Anything damaged or unknown simply counts as "not stated".

use std::sync::Arc;

/// What a scan's file says besides its pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanMeta {
    /// Horizontal and vertical resolution, dots per inch.
    pub dpi: Option<[f64; 2]>,
    /// Embedded ICC profile.
    pub icc: Option<Arc<[u8]>>,
}

/// Profiles larger than this are ignored: real ones take kilobytes, CMYK
/// ones a few megabytes.
const MAX_ICC: usize = 16 << 20;

impl ScanMeta {
    pub fn read(file: &[u8]) -> ScanMeta {
        let m = if file.starts_with(b"\x89PNG\r\n\x1a\n") {
            png(file)
        } else if file.starts_with(b"\xff\xd8") {
            jpeg(file)
        } else if file.starts_with(b"BM") {
            bmp(file)
        } else {
            Tiff::open(file).map(|t| t.meta()).unwrap_or_default()
        };
        ScanMeta {
            dpi: m.dpi.and_then(plausible),
            icc: m.icc.filter(|p| is_icc(p)),
        }
    }
}

/// Drops nonsense such as 1 x 1 and undoes unit rounding: PNG stores
/// whole pixels per metre, so 600 dpi comes back as 599.9988.
fn plausible(dpi: [f64; 2]) -> Option<[f64; 2]> {
    let ok = |v: f64| v.is_finite() && (2.0..=100_000.0).contains(&v);
    let snap = |v: f64| {
        let r = v.round();
        if (v - r).abs() <= 0.013 {
            r
        } else {
            v
        }
    };
    (ok(dpi[0]) && ok(dpi[1])).then(|| dpi.map(snap))
}

fn is_icc(p: &[u8]) -> bool {
    p.len() >= 128 && p.len() <= MAX_ICC && p.get(36..40) == Some(b"acsp".as_slice())
}

/// Colour space of an ICC profile, e.g. `b"RGB "` or `b"GRAY"`.
pub fn icc_space(p: &[u8]) -> Option<&[u8]> {
    p.get(16..20)
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

fn png(f: &[u8]) -> ScanMeta {
    let mut m = ScanMeta::default();
    let mut at = 8;
    // Both chunks come before the pixels.
    while let (Some(len), Some(kind)) = (be32(f, at), f.get(at + 4..at + 8)) {
        let start = at + 8;
        let Some(body) = f.get(start..start.saturating_add(len as usize)) else {
            break;
        };
        match kind {
            b"IDAT" | b"IEND" => break,
            b"pHYs" => {
                if let (Some(x), Some(y), Some(1)) = (be32(body, 0), be32(body, 4), body.get(8)) {
                    m.dpi = Some([x, y].map(|v| f64::from(v) * 0.0254));
                }
            }
            b"iCCP" => {
                // Name, zero, compression method, zlib data.
                if let Some(z) = body.iter().position(|&c| c == 0) {
                    m.icc = body.get(z + 2..).and_then(inflate).map(Arc::from);
                }
            }
            _ => {}
        }
        at = start + len as usize + 4;
    }
    m
}

/// zlib data of unknown unpacked size, up to [`MAX_ICC`].
fn inflate(data: &[u8]) -> Option<Vec<u8>> {
    let mut size = 64 << 10;
    while size <= MAX_ICC {
        let mut out = vec![0; size];
        match libdeflater::Decompressor::new().zlib_decompress(data, &mut out) {
            Ok(n) => {
                out.truncate(n);
                return Some(out);
            }
            Err(libdeflater::DecompressionError::InsufficientSpace) => size *= 4,
            Err(_) => return None,
        }
    }
    None
}

fn jpeg(f: &[u8]) -> ScanMeta {
    let (mut jfif, mut exif) = (None, None);
    let mut icc: Vec<(u8, &[u8])> = Vec::new();
    let mut at = 2;
    while f.get(at) == Some(&0xff) {
        let Some(&marker) = f.get(at + 1) else { break };
        if marker == 0xff {
            at += 1; // padding
            continue;
        }
        if marker == 0xda || marker == 0xd9 {
            break; // pixels follow
        }
        let Some(len) = be16(f, at + 2) else { break };
        let Some(body) = f.get(at + 4..at + 2 + (len as usize).max(2)) else {
            break;
        };
        match marker {
            0xe0 if body.starts_with(b"JFIF\0") => {
                if let (Some(&unit), Some(x), Some(y)) =
                    (body.get(7), be16(body, 8), be16(body, 10))
                {
                    let k = match unit {
                        1 => 1.0,
                        2 => 2.54,
                        _ => 0.0, // aspect ratio only
                    };
                    jfif = plausible([x, y].map(|v| f64::from(v) * k));
                }
            }
            0xe1 if body.starts_with(b"Exif\0\0") => {
                exif = Tiff::open(&body[6..]).and_then(|t| t.meta().dpi);
            }
            0xe2 if body.starts_with(b"ICC_PROFILE\0") => {
                // Part number, number of parts, data.
                if let (Some(&n), Some(d)) = (body.get(12), body.get(14..)) {
                    icc.push((n, d));
                }
            }
            _ => {}
        }
        at += 2 + (len as usize).max(2);
    }
    icc.sort_by_key(|p| p.0);
    ScanMeta {
        dpi: jfif.or(exif),
        icc: (!icc.is_empty()).then(|| icc.iter().flat_map(|p| p.1).copied().collect()),
    }
}

fn bmp(f: &[u8]) -> ScanMeta {
    let le = |at: usize| be32(f, at).map(u32::swap_bytes);
    let dpi = match (le(14), le(38), le(42)) {
        (Some(header), Some(x), Some(y)) if header >= 40 => {
            Some([x, y].map(|v| f64::from(v) * 0.0254))
        }
        _ => None,
    };
    ScanMeta { dpi, icc: None }
}

/// First IFD of a TIFF or BigTIFF file (also the body of Exif data).
struct Tiff<'a> {
    f: &'a [u8],
    le: bool,
    big: bool,
    ifd: usize,
}

impl<'a> Tiff<'a> {
    fn open(f: &'a [u8]) -> Option<Self> {
        let le = match f.get(..2)? {
            b"II" => true,
            b"MM" => false,
            _ => return None,
        };
        let mut t = Tiff {
            f,
            le,
            big: false,
            ifd: 0,
        };
        t.big = match t.uint(2, 2)? {
            42 => false,
            43 => true,
            _ => return None,
        };
        t.ifd = usize::try_from(if t.big { t.uint(8, 8)? } else { t.uint(4, 4)? }).ok()?;
        Some(t)
    }

    /// Unsigned number of `n` bytes at `at`.
    fn uint(&self, at: usize, n: usize) -> Option<u64> {
        let s = self.f.get(at..at.checked_add(n)?)?;
        let add = |v: u64, &b: &u8| (v << 8) | u64::from(b);
        Some(if self.le {
            s.iter().rev().fold(0, add)
        } else {
            s.iter().fold(0, add)
        })
    }

    /// Type, count and position of a tag's value.
    fn tag(&self, tag: u64) -> Option<(u64, usize, usize)> {
        let (head, entry, inline) = if self.big { (8, 20, 8) } else { (2, 12, 4) };
        let n = usize::try_from(self.uint(self.ifd, head)?).ok()?;
        let first = self.ifd.checked_add(head)?;
        let at = (0..n.min(4096))
            .map(|k| first + k * entry)
            .find(|&at| self.uint(at, 2) == Some(tag))?;
        let typ = self.uint(at + 2, 2)?;
        let count = usize::try_from(self.uint(at + 4, inline)?).ok()?;
        let size = match typ {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            _ => 8,
        };
        let field = at + 4 + inline;
        let pos = if count.checked_mul(size)? <= inline {
            field
        } else {
            usize::try_from(self.uint(field, inline)?).ok()?
        };
        Some((typ, count, pos))
    }

    fn rational(&self, tag: u64) -> Option<f64> {
        let (typ, _, at) = self.tag(tag)?;
        if typ != 5 {
            return None;
        }
        let (num, den) = (self.uint(at, 4)?, self.uint(at.checked_add(4)?, 4)?);
        (den > 0).then_some(num as f64 / den as f64)
    }

    fn meta(&self) -> ScanMeta {
        // ResolutionUnit: 2 inch (also when absent), 3 cm, 1 no unit.
        let unit = self.tag(296).and_then(|(_, _, at)| self.uint(at, 2));
        let k = match unit {
            None | Some(2) => Some(1.0),
            Some(3) => Some(2.54),
            _ => None,
        };
        let dpi = match (self.rational(282), self.rational(283), k) {
            (Some(x), Some(y), Some(k)) => Some([x * k, y * k]),
            _ => None,
        };
        let icc = self
            .tag(34675)
            .and_then(|(_, n, at)| self.f.get(at..at.checked_add(n)?))
            .map(Arc::from);
        ScanMeta { dpi, icc }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal profile: only the fields that are looked at.
    pub(crate) fn fake_icc(space: &[u8; 4], len: usize) -> Vec<u8> {
        let mut p: Vec<u8> = (0..len).map(|k| (k * 7 % 251) as u8).collect();
        p[16..20].copy_from_slice(space);
        p[36..40].copy_from_slice(b"acsp");
        p
    }

    fn chunk(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut c = (body.len() as u32).to_be_bytes().to_vec();
        c.extend_from_slice(kind);
        c.extend_from_slice(body);
        c.extend_from_slice(&[0; 4]); // CRC is not checked here
        c
    }

    #[test]
    fn png_resolution_and_profile() {
        let icc = fake_icc(b"RGB ", 100_000);
        let mut z = libdeflater::Compressor::new(libdeflater::CompressionLvl::default());
        let mut packed = vec![0; z.zlib_compress_bound(icc.len())];
        let n = z.zlib_compress(&icc, &mut packed).unwrap();
        let mut f = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut phys = 23622u32.to_be_bytes().repeat(2);
        phys.push(1);
        f.extend(chunk(b"IHDR", &[0; 13]));
        f.extend(chunk(b"pHYs", &phys));
        f.extend(chunk(
            b"iCCP",
            &[b"x\0\0".as_slice(), &packed[..n]].concat(),
        ));
        f.extend(chunk(b"IDAT", &[]));
        let m = ScanMeta::read(&f);
        assert_eq!(m.dpi, Some([600.0, 600.0]));
        assert_eq!(m.icc.as_deref(), Some(icc.as_slice()));
        // Unit 0 is an aspect ratio; a cut file is not an error.
        phys[8] = 0;
        let mut g = b"\x89PNG\r\n\x1a\n".to_vec();
        g.extend(chunk(b"pHYs", &phys));
        assert_eq!(ScanMeta::read(&g), ScanMeta::default());
        for cut in 0..f.len().min(300) {
            ScanMeta::read(&f[..cut]);
        }
    }

    #[test]
    fn jpeg_units_exif_and_split_profile() {
        let seg = |m: u8, body: &[u8]| {
            let mut s = vec![0xff, m];
            s.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
            s.extend_from_slice(body);
            s
        };
        let jfif = |unit: u8, d: u16| {
            let mut b = b"JFIF\0\x01\x02".to_vec();
            b.push(unit);
            b.extend_from_slice(&d.to_be_bytes().repeat(2));
            b.extend_from_slice(&[0, 0]);
            seg(0xe0, &b)
        };
        let file = |parts: &[Vec<u8>]| [&[0xff, 0xd8][..], &parts.concat(), &[0xff, 0xda]].concat();
        let dpi = |f: &[u8]| ScanMeta::read(f).dpi;
        assert_eq!(dpi(&file(&[jfif(1, 300)])), Some([300.0; 2]));
        assert_eq!(dpi(&file(&[jfif(2, 100)])), Some([254.0; 2]));
        assert_eq!(dpi(&file(&[jfif(0, 1)])), None);
        let exif = seg(
            0xe1,
            &[b"Exif\0\0".to_vec(), tiff(false, 400, 1, 2)].concat(),
        );
        assert_eq!(dpi(&file(&[jfif(0, 1), exif])), Some([400.0; 2]));

        let icc = fake_icc(b"GRAY", 1000);
        let part = |n: u8, d: &[u8]| seg(0xe2, &[b"ICC_PROFILE\0".as_slice(), &[n, 2], d].concat());
        // Parts out of order.
        let f = file(&[part(2, &icc[600..]), part(1, &icc[..600])]);
        assert_eq!(ScanMeta::read(&f).icc.as_deref(), Some(icc.as_slice()));
        for cut in 0..f.len() {
            ScanMeta::read(&f[..cut]);
        }
    }

    /// TIFF header with tags 282, 283 (`num`/`den`) and 296.
    fn tiff(le: bool, num: u32, den: u32, unit: u16) -> Vec<u8> {
        let b2 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let b4 = |v: u32| if le { v.to_le_bytes() } else { v.to_be_bytes() };
        let mut f = if le { b"II".to_vec() } else { b"MM".to_vec() };
        f.extend(b2(42));
        f.extend(b4(8));
        f.extend(b2(3));
        let values = 8 + 2 + 3 * 12 + 4;
        for tag in [282, 283] {
            f.extend(b2(tag));
            f.extend(b2(5));
            f.extend(b4(1));
            f.extend(b4(values));
        }
        f.extend(b2(296));
        f.extend(b2(3));
        f.extend(b4(1));
        f.extend(b2(unit));
        f.extend([0; 6]);
        f.extend(b4(num));
        f.extend(b4(den));
        f
    }

    #[test]
    fn tiff_units_and_byte_orders() {
        for le in [true, false] {
            let dpi = |n, d, u| ScanMeta::read(&tiff(le, n, d, u)).dpi;
            assert_eq!(dpi(6000, 10, 2), Some([600.0; 2]));
            assert_eq!(dpi(100, 1, 3), Some([254.0; 2]));
            assert_eq!(dpi(300, 1, 1), None, "no unit");
            assert_eq!(dpi(1, 0, 2), None, "zero denominator");
            let f = tiff(le, 300, 1, 2);
            for cut in 0..f.len() {
                ScanMeta::read(&f[..cut]);
            }
        }
        assert_eq!(ScanMeta::read(b""), ScanMeta::default());
    }

    #[test]
    fn bmp_resolution() {
        let mut f = b"BM".to_vec();
        f.resize(14, 0);
        f.extend(40u32.to_le_bytes());
        f.resize(38, 0);
        f.extend(11811u32.to_le_bytes().repeat(2));
        f.resize(54, 0);
        assert_eq!(ScanMeta::read(&f).dpi, Some([300.0; 2]));
    }
}
