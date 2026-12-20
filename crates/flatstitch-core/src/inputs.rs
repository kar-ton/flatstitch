//! Expanding command-line / drag-and-drop inputs into image paths (port
//! of `cli.gather_input_paths`, TZ C-2).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Extensions picked up from folders, in this order (each sorted).
pub const IMAGE_EXTS: [&str; 6] = ["tif", "tiff", "png", "jpg", "jpeg", "bmp"];

/// Whether a path looks like an input image, by extension.
pub fn is_image_path(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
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
/// extension); other items are glob patterns, kept verbatim when they
/// match nothing. Duplicates are dropped, first occurrence wins.
pub fn gather_input_paths<S: AsRef<str>>(inputs: &[S]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for item in inputs {
        let item = item.as_ref();
        let p = Path::new(item);
        if p.is_dir() {
            let escaped = glob::Pattern::escape(item);
            for ext in IMAGE_EXTS {
                let pattern = Path::new(&escaped).join(format!("*.{ext}"));
                paths.extend(sorted_glob(&pattern.to_string_lossy()));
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
}
