//! Expanding command-line / drag-and-drop inputs into image paths (port
//! of `cli.gather_input_paths`, TZ C-2).

use std::collections::HashSet;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flatstitch_i18n::t;
use tracing::info;

/// Extensions picked up from folders, in this order (each sorted).
pub const IMAGE_EXTS: [&str; 6] = ["tif", "tiff", "png", "jpg", "jpeg", "bmp"];

/// Whether a path looks like an input image, by extension.
pub fn is_image_path(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Value of the TIFF Software tag (305) that flatstitch writes.
const SOFTWARE_PREFIX: &[u8] = b"flatstitch ";

/// Whether `p` is a TIFF that flatstitch wrote, judged by the Software
/// tag of its first IFD (К-4). Reads only the header and that IFD; any
/// read error means "no".
pub fn is_flatstitch_output(p: &Path) -> bool {
    let is_tiff = p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"));
    is_tiff
        && File::open(p)
            .ok()
            .and_then(|f| software_tag(&mut BufReader::new(f)))
            .is_some_and(|s| s.starts_with(SOFTWARE_PREFIX))
}

/// The Software tag of the first IFD, classic or BigTIFF, either byte order.
fn software_tag<R: Read + Seek>(r: &mut R) -> Option<Vec<u8>> {
    let mut head = [0u8; 16];
    r.read_exact(&mut head[..8]).ok()?;
    let le = match &head[..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let u16_at = |b: &[u8]| {
        let a = [b[0], b[1]];
        if le {
            u16::from_le_bytes(a)
        } else {
            u16::from_be_bytes(a)
        }
    };
    let u32_at = |b: &[u8]| {
        let a = [b[0], b[1], b[2], b[3]];
        if le {
            u32::from_le_bytes(a)
        } else {
            u32::from_be_bytes(a)
        }
    };
    let u64_at = |b: &[u8]| {
        let mut a = [0u8; 8];
        a.copy_from_slice(&b[..8]);
        if le {
            u64::from_le_bytes(a)
        } else {
            u64::from_be_bytes(a)
        }
    };
    let big = match u16_at(&head[2..4]) {
        42 => false,
        43 => true,
        _ => return None,
    };
    let ifd = if big {
        r.read_exact(&mut head[8..16]).ok()?;
        u64_at(&head[8..16])
    } else {
        u64::from(u32_at(&head[4..8]))
    };
    r.seek(SeekFrom::Start(ifd)).ok()?;
    let (count, entry_len, inline) = if big {
        let mut c = [0u8; 8];
        r.read_exact(&mut c).ok()?;
        (u64_at(&c), 20usize, 8usize)
    } else {
        let mut c = [0u8; 2];
        r.read_exact(&mut c).ok()?;
        (u64::from(u16_at(&c)), 12, 4)
    };
    // Entries are sorted by tag; a real IFD has a few dozen at most.
    let mut e = vec![0u8; entry_len];
    for _ in 0..count.min(1024) {
        r.read_exact(&mut e).ok()?;
        let tag = u16_at(&e[0..2]);
        if tag < 305 {
            continue;
        }
        if tag > 305 || u16_at(&e[2..4]) != 2 {
            return None; // absent, or not ASCII
        }
        let n = if big {
            u64_at(&e[4..12])
        } else {
            u64::from(u32_at(&e[4..8]))
        };
        let n = usize::try_from(n.min(256)).ok()?;
        let field = &e[entry_len - inline..];
        if n <= inline {
            return Some(field[..n].to_vec());
        }
        let off = if big {
            u64_at(field)
        } else {
            u64::from(u32_at(field))
        };
        let mut v = vec![0u8; n];
        r.seek(SeekFrom::Start(off)).ok()?;
        r.read_exact(&mut v).ok()?;
        return Some(v);
    }
    None
}

fn sorted_glob(pattern: &str) -> Vec<PathBuf> {
    let opts = glob::MatchOptions {
        // Windows file names are case-insensitive, and cmd/PowerShell do
        // not expand wildcards, so we do it ourselves.
        case_sensitive: !cfg!(windows),
        require_literal_separator: false,
        require_literal_leading_dot: false,
    };
    let mut out: Vec<PathBuf> = match glob::glob_with(pattern, opts) {
        Ok(paths) => paths.filter_map(|p| p.ok()).collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}

/// Folders contribute their images (not recursively, grouped by
/// extension), except earlier flatstitch results (К-4); other items are
/// glob patterns, kept verbatim when they match nothing. Duplicates are
/// dropped, first occurrence wins.
pub fn gather_input_paths<S: AsRef<str>>(inputs: &[S]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for item in inputs {
        let item = item.as_ref();
        let p = Path::new(item);
        if p.is_dir() {
            let escaped = glob::Pattern::escape(item);
            for ext in IMAGE_EXTS {
                let pattern = Path::new(&escaped).join(format!("*.{ext}"));
                paths.extend(
                    sorted_glob(&pattern.to_string_lossy())
                        .into_iter()
                        .filter(|f| !skip_own_output(f)),
                );
            }
        } else {
            let matches = sorted_glob(item);
            if matches.is_empty() {
                paths.push(p.to_path_buf());
            } else {
                paths.extend(matches);
            }
        }
    }
    let mut seen = HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    paths
}

/// К-4: a result of an earlier run found in a folder is not an input;
/// returns true, with a log line, for such a file.
pub fn skip_own_output(p: &Path) -> bool {
    let own = is_flatstitch_output(p);
    if own {
        info!(
            "{}",
            t!("inputs.log.skipped_own_output", path = p.display())
        );
    }
    own
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_globs_and_dedup() {
        let dir = std::env::temp_dir().join(format!("fs-inputs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["b.png", "a.png", "c.tif", "notes.txt"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let d = dir.to_string_lossy().into_owned();
        let got = gather_input_paths(&[d.clone(), format!("{d}/a.png"), "missing.png".into()]);
        let names: Vec<String> = got
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["c.tif", "a.png", "b.png", "missing.png"]);
        assert!(is_image_path(Path::new("x.TIFF")));
        assert!(!is_image_path(Path::new("x.txt")));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// К-4: results of earlier runs (classic and BigTIFF) are skipped in
    /// folders but kept when named; other TIFFs are kept.
    #[test]
    fn folders_skip_own_results() {
        use crate::canvas::Size;
        use crate::compositor::{OutputImage, Pixels};
        use crate::tiff_out::{save_tiff_as, Compression};

        let dir = std::env::temp_dir().join(format!("fs-inputs-own-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let img = OutputImage {
            size: Size { w: 2, h: 2 },
            channels: 1,
            has_alpha: false,
            pixels: Pixels::U8(vec![0, 1, 2, 3]),
        };
        save_tiff_as(&dir.join("old.tiff"), &img, Compression::Lzw, false).unwrap();
        save_tiff_as(&dir.join("old_big.tif"), &img, Compression::None, true).unwrap();
        // A scanner TIFF: big-endian, Software "ScanSoft 1.0" out of line.
        let mut t = b"MM\x00\x2a\x00\x00\x00\x08\x00\x01".to_vec();
        t.extend_from_slice(&[0x01, 0x31, 0x00, 0x02, 0, 0, 0, 13, 0, 0, 0, 26]);
        t.extend_from_slice(&[0, 0, 0, 0]);
        t.extend_from_slice(b"ScanSoft 1.0\x00");
        std::fs::write(dir.join("scan.tif"), &t).unwrap();
        std::fs::write(dir.join("a.png"), b"x").unwrap();

        assert!(is_flatstitch_output(&dir.join("old.tiff")));
        assert!(is_flatstitch_output(&dir.join("old_big.tif")));
        assert!(!is_flatstitch_output(&dir.join("scan.tif")));
        assert!(!is_flatstitch_output(&dir.join("a.png")));

        let d = dir.to_string_lossy().into_owned();
        let names = |v: Vec<PathBuf>| -> Vec<String> {
            v.iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(
            names(gather_input_paths(std::slice::from_ref(&d))),
            ["scan.tif", "a.png"]
        );
        let named = format!("{d}/old.tiff");
        assert_eq!(names(gather_input_paths(&[named])), ["old.tiff"]);
        std::fs::remove_dir_all(&dir).ok();
    }
}
