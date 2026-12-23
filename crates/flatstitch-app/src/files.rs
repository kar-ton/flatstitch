//! The list of scans to stitch (TZ G-1).

use std::path::{Path, PathBuf};

use flatstitch_core::inputs::{is_image_path, skip_own_output};
use flatstitch_i18n::t;

#[derive(Clone, Debug, Default)]
pub struct FileList {
    items: Vec<PathBuf>,
}

/// Absolute, symlink-resolved form of `p` when possible.
fn normalise(p: &Path) -> PathBuf {
    dunce::canonicalize(p).unwrap_or_else(|_| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|d| d.join(p))
                .unwrap_or_else(|_| p.to_path_buf())
        }
    })
}

/// Image files directly inside `dir`, sorted by name, without results
/// of earlier runs (К-4).
pub fn images_in_folder(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_file() && is_image_path(p) && !skip_own_output(p))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

impl FileList {
    pub fn items(&self) -> &[PathBuf] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Add files and the images of folders (dropped, chosen or given on
    /// the command line). Non-images and duplicates are skipped. Returns
    /// the newly added paths, in order.
    pub fn add_paths<P: AsRef<Path>>(&mut self, paths: &[P]) -> Vec<PathBuf> {
        let mut added = Vec::new();
        for p in paths {
            let p = p.as_ref();
            let candidates = if p.is_dir() {
                images_in_folder(p)
            } else {
                vec![p.to_path_buf()]
            };
            for c in candidates {
                if !is_image_path(&c) {
                    continue;
                }
                let c = normalise(&c);
                if !self.items.contains(&c) {
                    self.items.push(c.clone());
                    added.push(c);
                }
            }
        }
        added
    }

    pub fn remove(&mut self, path: &Path) {
        self.items.retain(|p| p != path);
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// "No images added" / "Images added: N".
    pub fn count_text(&self) -> String {
        if self.items.is_empty() {
            t!("gui.count.none")
        } else {
            t!("gui.count.some", n = self.items.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_remove_dedup() {
        let dir = std::env::temp_dir().join(format!("fs-files-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for f in ["b.TIF", "a.png", "x.txt"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let mut l = FileList::default();
        let added = l.add_paths(std::slice::from_ref(&dir));
        assert_eq!(added.len(), 2);
        assert!(added[0].ends_with("a.png"));
        assert!(l
            .add_paths(&[dir.join("a.png"), dir.join("x.txt")])
            .is_empty());
        l.remove(&added[0]);
        assert_eq!(l.len(), 1);
        l.clear();
        assert!(l.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
