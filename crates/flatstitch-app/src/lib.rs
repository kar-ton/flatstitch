//! Everything the flatstitch GUIs share apart from widgets (TZ §3.1):
//! settings and config, the file list, the background stitch job,
//! previews, languages. Each GUI (egui, GTK, Qt) is a thin view on this.

pub mod ahead;
pub mod config;
pub mod controller;
pub mod files;
pub mod help;
pub mod job;
pub mod settings;
pub mod thumbs;
mod updates;

pub use config::Config;
pub use controller::{Controller, Dialog, DialogKind, Update};
pub use files::FileList;
pub use job::{Job, JobEvent, LogLevel, Outcome};
pub use settings::Settings;
pub use updates::{UpdateAction, UpdateBar, UpdateButton};

use std::path::{Path, PathBuf};

use flatstitch_i18n::{t, SUPPORTED_LANGUAGES};

/// `(code, native name)` of every interface language, sorted by native
/// name as in v1.1.0.
pub fn languages() -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<_> = SUPPORTED_LANGUAGES.iter().map(|l| (l.0, l.2)).collect();
    v.sort_by(|a, b| a.1.cmp(b.1));
    v
}

/// Apply `lang` now and remember it in the config.
pub fn switch_language(cfg: &mut Config, lang: &str) -> &'static str {
    let active = flatstitch_i18n::set_language(Some(lang));
    cfg.set("lang", active);
    let _ = cfg.save_default();
    active
}

/// Activate the language saved in the config, or the system one.
pub fn init_language(cfg: &Config) -> &'static str {
    flatstitch_i18n::set_language(cfg.lang())
}

/// Output path to use: the typed one, or the default next to the first
/// input (F-11) when the field is empty.
pub fn resolve_output(typed: &str, inputs: &[PathBuf]) -> PathBuf {
    let typed = typed.trim();
    if typed.is_empty() {
        flatstitch_core::pipeline::default_output_path(inputs)
    } else {
        PathBuf::from(typed)
    }
}

/// Validation before starting a job (G-7): `(title, body)` of the dialog
/// to show, if any.
pub fn validate(files: &FileList) -> Option<(String, String)> {
    (files.len() < 2).then(|| {
        (
            t!("gui.dialog.too_few_images_title"),
            t!("gui.dialog.too_few_images_body"),
        )
    })
}

/// Paths given on the command line that exist (G-9, "Open with").
pub fn paths_from_args<I: IntoIterator<Item = String>>(args: I) -> Vec<PathBuf> {
    args.into_iter()
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .filter(|p: &PathBuf| Path::exists(p))
        .collect()
}

/// "Saved:\n<names>" for the result tab.
pub fn saved_text(paths: &[PathBuf]) -> String {
    let names = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    t!("gui.result.saved_prefix", names = names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_and_output() {
        let l = languages();
        assert_eq!(l.len(), 10);
        assert!(l.windows(2).all(|w| w[0].1 <= w[1].1));
        assert_eq!(
            resolve_output(" /x/y.tiff ", &[]),
            PathBuf::from("/x/y.tiff")
        );
        let p = resolve_output("", &[PathBuf::from("/nonexistent/a.png")]);
        assert!(p.ends_with("stitched.tiff"));
        assert!(validate(&FileList::default()).is_some());
    }
}
