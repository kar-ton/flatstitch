//! Minimal i18n for flatstitch: JSON catalogs keyed by short string IDs,
//! with named `{placeholder}` substitution.
//!
//! The catalogs are the very same `flatstitch/locales/*.json` files the
//! Python version uses, embedded at compile time, so both versions can
//! never drift apart and a missing translation is a build-time-visible
//! data problem rather than a runtime file lookup.
//!
//! Resolution order (same as Python): explicit [`set_language`] (CLI
//! `--lang`, GUI picker), then the environment (`LC_ALL`, `LC_MESSAGES`,
//! `LANG`), then English. A key missing from the active language falls back to
//! English, then to the key itself.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// (code, English name, native name), in the order the GUI lists them.
pub const SUPPORTED_LANGUAGES: &[(&str, &str, &str)] = &[
    ("en", "English", "English"),
    ("uk", "Ukrainian", "Українська"),
    ("es", "Spanish", "Español"),
    ("fr", "French", "Français"),
    ("de", "German", "Deutsch"),
    ("pt_BR", "Portuguese (Brazil)", "Português (Brasil)"),
    ("it", "Italian", "Italiano"),
    ("pl", "Polish", "Polski"),
    ("zh_CN", "Chinese (Simplified)", "简体中文"),
    ("ja", "Japanese", "日本語"),
];

pub const DEFAULT_LANGUAGE: &str = "en";

macro_rules! catalog_sources {
    ($($code:literal),* $(,)?) => {
        &[$(($code, include_str!(concat!("../../../flatstitch/locales/", $code, ".json")))),*]
    };
}

const SOURCES: &[(&str, &str)] =
    catalog_sources!("en", "uk", "es", "fr", "de", "pt_BR", "it", "pl", "zh_CN", "ja");

type Catalog = HashMap<String, String>;

fn catalogs() -> &'static HashMap<&'static str, Catalog> {
    static CATALOGS: OnceLock<HashMap<&'static str, Catalog>> = OnceLock::new();
    CATALOGS.get_or_init(|| {
        SOURCES
            .iter()
            .map(|(code, src)| {
                // A malformed catalog degrades to "no translations" for
                // that language instead of crashing (mirrors Python).
                let cat: Catalog = serde_json::from_str(src).unwrap_or_default();
                (*code, cat)
            })
            .collect()
    })
}

fn current() -> &'static RwLock<&'static str> {
    static CURRENT: OnceLock<RwLock<&'static str>> = OnceLock::new();
    CURRENT.get_or_init(|| RwLock::new(detect_from(|v| std::env::var(v).ok())))
}

/// `true` if `code` is one of [`SUPPORTED_LANGUAGES`].
pub fn is_supported(code: &str) -> bool {
    canonical(code).is_some()
}

fn canonical(code: &str) -> Option<&'static str> {
    SUPPORTED_LANGUAGES.iter().map(|l| l.0).find(|c| *c == code)
}

/// Language from locale-style environment variables, e.g. `uk_UA.UTF-8`
/// -> `uk`, `pt_BR.UTF-8` -> `pt_BR`; `C`/`POSIX`/unset are skipped.
pub fn detect_from(get: impl Fn(&str) -> Option<String>) -> &'static str {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        let Some(val) = get(var) else { continue };
        if val.is_empty() || val == "C" || val == "POSIX" {
            continue;
        }
        let base = val.split('.').next().unwrap_or("");
        let base = base.split('@').next().unwrap_or("");
        if let Some(c) = canonical(base) {
            return c;
        }
        if let Some(c) = canonical(base.split('_').next().unwrap_or("")) {
            return c;
        }
    }
    DEFAULT_LANGUAGE
}

/// Language of the running system (environment on Unix; on Windows the
/// GUI layer may pass the UI language in via [`set_language`]).
pub fn detect_system_language() -> &'static str {
    detect_from(|v| std::env::var(v).ok())
}

/// Set the active language; `None` or an unsupported code re-detects /
/// falls back to English. Returns the language actually applied.
pub fn set_language(lang: Option<&str>) -> &'static str {
    let applied = match lang.filter(|l| !l.is_empty()) {
        Some(l) => canonical(l).unwrap_or(DEFAULT_LANGUAGE),
        None => detect_system_language(),
    };
    *current().write().unwrap_or_else(|e| e.into_inner()) = applied;
    applied
}

pub fn current_language() -> &'static str {
    *current().read().unwrap_or_else(|e| e.into_inner())
}

/// Translate `key` in the active language, substituting `{name}`
/// placeholders from `args`. Unknown placeholders are left as is.
pub fn tr(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    tr_in(current_language(), key, args)
}

/// Like [`tr`] but for an explicit language.
pub fn tr_in(lang: &str, key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let cats = catalogs();
    let template = cats
        .get(lang)
        .and_then(|c| c.get(key))
        .or_else(|| cats.get(DEFAULT_LANGUAGE).and_then(|c| c.get(key)))
        .map(String::as_str)
        .unwrap_or(key);
    if args.is_empty() {
        return template.to_owned();
    }
    format_named(template, args)
}

fn format_named(template: &str, args: &[(&str, &dyn std::fmt::Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                let name = &after[..close];
                match args.iter().find(|(n, _)| *n == name) {
                    Some((_, v)) => out.push_str(&v.to_string()),
                    None => {
                        out.push('{');
                        out.push_str(name);
                        out.push('}');
                    }
                }
                rest = &after[close + 1..];
            }
            None => {
                out.push_str(&rest[open..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// All keys of a language's catalog (for completeness checks).
pub fn keys(lang: &str) -> Vec<&'static str> {
    let mut k: Vec<&'static str> = catalogs()
        .get(lang)
        .map(|c| c.keys().map(String::as_str).collect())
        .unwrap_or_default();
    k.sort_unstable();
    k
}

/// `t!("key")` or `t!("key", n = 5, path = p.display())`.
#[macro_export]
macro_rules! t {
    ($key:expr) => { $crate::tr($key, &[]) };
    ($key:expr, $($name:ident = $val:expr),+ $(,)?) => {
        $crate::tr($key, &[$((stringify!($name), &$val as &dyn ::std::fmt::Display)),+])
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholders(s: &str) -> Vec<String> {
        let mut v = Vec::new();
        let mut rest = s;
        while let Some(o) = rest.find('{') {
            let a = &rest[o + 1..];
            match a.find('}') {
                Some(c) => {
                    v.push(a[..c].to_owned());
                    rest = &a[c + 1..];
                }
                None => break,
            }
        }
        v.sort();
        v
    }

    #[test]
    fn every_catalog_parses_and_has_the_same_keys_and_placeholders() {
        let en = &catalogs()[DEFAULT_LANGUAGE];
        assert!(en.len() > 50, "English catalog looks empty");
        for (code, _, _) in SUPPORTED_LANGUAGES {
            let cat = &catalogs()[code];
            assert_eq!(
                keys(code),
                keys(DEFAULT_LANGUAGE),
                "key set differs in {code}"
            );
            for (k, v) in en {
                assert_eq!(
                    placeholders(&cat[k]),
                    placeholders(v),
                    "placeholders differ: {code} {k}"
                );
            }
        }
    }

    #[test]
    fn substitutes_and_falls_back() {
        assert_eq!(
            format_named("{n} of {m} {x}", &[("n", &1), ("m", &"two")]),
            "1 of two {x}"
        );
        assert_eq!(tr_in("uk", "no.such.key", &[]), "no.such.key");
        assert!(!tr_in("uk", "cli.description", &[]).is_empty());
    }

    #[test]
    fn detects_from_locale_variables() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |v: &str| pairs.iter().find(|p| p.0 == v).map(|p| p.1.to_owned())
        };
        assert_eq!(detect_from(env(&[("LANG", "uk_UA.UTF-8")])), "uk");
        assert_eq!(detect_from(env(&[("LANG", "pt_BR.UTF-8")])), "pt_BR");
        assert_eq!(
            detect_from(env(&[("LC_ALL", "C"), ("LANG", "de_DE")])),
            "de"
        );
        assert_eq!(detect_from(env(&[("LANG", "ko_KR.UTF-8")])), "en");
        assert_eq!(detect_from(env(&[])), "en");
    }
}
