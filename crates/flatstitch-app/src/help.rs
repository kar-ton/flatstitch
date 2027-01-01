//! The help window (О-1, О-2): version, text and links for every GUI.

pub const GITHUB_URL: &str = "https://github.com/kar-ton/flatstitch";
pub const ISSUES_URL: &str = "https://github.com/kar-ton/flatstitch/issues";

/// Window title: the program and its version.
pub fn title() -> String {
    concat!("flatstitch ", env!("CARGO_PKG_VERSION")).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flatstitch_i18n::{tr_in, SUPPORTED_LANGUAGES};

    /// The help quotes buttons by name: they must read as in the window.
    #[test]
    fn help_is_translated_and_names_the_real_buttons() {
        let en = tr_in("en", "gui.help.body", &[]);
        for (lang, _, _) in SUPPORTED_LANGUAGES {
            let body = tr_in(lang, "gui.help.body", &[]);
            assert!(*lang == "en" || body != en, "{lang}: not translated");
            assert_eq!(body.lines().count(), 17, "{lang}");
            assert!(body.contains("300 dpi") && body.contains("TIFF"), "{lang}");
            for key in [
                "gui.toolbar.add_files",
                "gui.output.label",
                "gui.action.stitch_button",
                "gui.notebook.result_tab",
            ] {
                let name = tr_in(lang, key, &[]);
                let name = name.trim_end_matches([':', '：', ' ']);
                assert!(body.contains(name), "{lang}: no {name:?}");
            }
            for key in ["gui.help.button", "gui.help.github", "gui.help.report_bug"] {
                assert_ne!(tr_in(lang, key, &[]), key, "{lang}");
            }
        }
        assert!(title().ends_with(env!("CARGO_PKG_VERSION")));
        assert!(ISSUES_URL.starts_with(GITHUB_URL));
    }
}
