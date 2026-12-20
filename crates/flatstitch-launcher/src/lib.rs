//! Desktop -> GUI toolkit selection, ported from `flatstitch_launcher.py`.
//!
//! ```text
//!   GNOME, Cinnamon, XFCE, MATE, LXDE, Budgie, Pantheon, Unity -> gtk
//!   KDE Plasma, LXQt, Deepin                                   -> qt
//!   anything else (sway, i3, COSMIC, unknown ...)               -> ui
//!   An unusable gtk/qt falls back to the other one, then to ui.
//! ```
//!
//! Override (first match wins): `--gui gtk|qt|ui|auto`, then
//! `FLATSTITCH_GUI`, then `"gui"` in the config file, then auto. `tk` is accepted as an alias of
//! `ui` so configs and scripts written for 1.x keep working.
//!
//! Everything here is pure (environment and availability are passed in)
//! so the whole decision table is unit-testable.

use std::fmt;

pub const GTK_DESKTOPS: &[&str] = &[
    "gnome",
    "gnome-classic",
    "gnome-flashback",
    "ubuntu",
    "unity",
    "x-cinnamon",
    "cinnamon",
    "xfce",
    "mate",
    "lxde",
    "budgie",
    "pantheon",
    "endeavouros",
];
pub const QT_DESKTOPS: &[&str] = &["kde", "plasma", "lxqt", "deepin", "dde"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Toolkit {
    Gtk,
    Qt,
    /// The universal, dependency-free interface (replaces 1.x's Tk one).
    Ui,
}

impl Toolkit {
    pub fn name(self) -> &'static str {
        match self {
            Toolkit::Gtk => "gtk",
            Toolkit::Qt => "qt",
            Toolkit::Ui => "ui",
        }
    }

    /// Binary that implements this toolkit's interface.
    pub fn binary(self) -> &'static str {
        match self {
            Toolkit::Gtk => "flatstitch-gtk",
            Toolkit::Qt => "flatstitch-qt",
            Toolkit::Ui => "flatstitch-ui",
        }
    }

    /// Fallback order when this toolkit is unusable (the other native one
    /// before the universal interface).
    pub fn fallbacks(self) -> &'static [Toolkit] {
        match self {
            Toolkit::Gtk => &[Toolkit::Qt, Toolkit::Ui],
            Toolkit::Qt => &[Toolkit::Gtk, Toolkit::Ui],
            Toolkit::Ui => &[],
        }
    }
}

impl fmt::Display for Toolkit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requested {
    Auto,
    Explicit(Toolkit),
}

/// Parse a user-supplied choice; unknown values mean `auto` (as in 1.x).
pub fn parse_choice(s: &str) -> Requested {
    match s.trim().to_ascii_lowercase().as_str() {
        "gtk" => Requested::Explicit(Toolkit::Gtk),
        "qt" => Requested::Explicit(Toolkit::Qt),
        "ui" | "tk" => Requested::Explicit(Toolkit::Ui),
        _ => Requested::Auto,
    }
}

/// Lower-cased desktop identifiers, most specific first.
/// `XDG_CURRENT_DESKTOP` is a colon-separated list ("ubuntu:GNOME",
/// "X-Cinnamon"); session variables are used as a fallback.
pub fn desktop_tokens(get: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    for var in [
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_DESKTOP",
        "DESKTOP_SESSION",
    ] {
        let val = get(var).unwrap_or_default();
        for part in val.replace(';', ":").split(':') {
            let part = part.trim().to_lowercase();
            if !part.is_empty() && !tokens.contains(&part) {
                tokens.push(part);
            }
        }
    }
    tokens
}

/// Toolkit that fits the desktop (no availability check). Qt desktops are
/// checked first so KDE/LXQt win over a stray generic token.
pub fn preferred_toolkit(tokens: &[String]) -> Toolkit {
    if tokens.iter().any(|t| QT_DESKTOPS.contains(&t.as_str())) {
        return Toolkit::Qt;
    }
    if tokens.iter().any(|t| GTK_DESKTOPS.contains(&t.as_str())) {
        return Toolkit::Gtk;
    }
    Toolkit::Ui
}

/// Explicit user choice (CLI > env > config) and the remaining arguments.
/// `config_gui` is the config file's `"gui"` value, if any.
pub fn requested_from(
    argv: &[String],
    env_gui: Option<String>,
    config_gui: Option<String>,
) -> (Requested, Vec<String>) {
    let mut rest = Vec::new();
    let mut choice: Option<String> = None;
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == "--gui" {
            choice = Some(it.next().cloned().unwrap_or_else(|| "auto".into()));
        } else if let Some(v) = a.strip_prefix("--gui=") {
            choice = Some(v.to_owned());
        } else {
            rest.push(a.clone());
        }
    }
    let choice = choice.or(env_gui).or(config_gui);
    (
        choice.map(|c| parse_choice(&c)).unwrap_or(Requested::Auto),
        rest,
    )
}

/// Pick the toolkit to run. `available` says whether a toolkit's binary
/// exists and actually starts (see `probe` in main.rs); `Ui` is assumed
/// to always be available. Returns the toolkit and a human-readable reason.
pub fn choose(
    requested: Requested,
    tokens: &[String],
    available: impl Fn(Toolkit) -> bool,
) -> (Toolkit, String) {
    let (wanted, why) = match requested {
        Requested::Auto => {
            let desk = if tokens.is_empty() {
                "unknown".to_owned()
            } else {
                tokens.join("/")
            };
            (preferred_toolkit(tokens), format!("desktop {desk}"))
        }
        Requested::Explicit(t) => (t, "chosen explicitly".to_owned()),
    };
    if wanted == Toolkit::Ui || available(wanted) {
        return (wanted, why);
    }
    for &alt in wanted.fallbacks() {
        if alt == Toolkit::Ui || available(alt) {
            return (
                alt,
                format!("{wanted} interface not usable ({why}); falling back to {alt}"),
            );
        }
    }
    (
        Toolkit::Ui,
        format!("{wanted} interface not usable ({why}); falling back to ui"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(xdg: &str) -> Vec<String> {
        let xdg = xdg.to_owned();
        desktop_tokens(move |v| (v == "XDG_CURRENT_DESKTOP").then(|| xdg.clone()))
    }
    fn all(_: Toolkit) -> bool {
        true
    }

    #[test]
    fn desktop_table() {
        for (xdg, want) in [
            ("GNOME", Toolkit::Gtk),
            ("ubuntu:GNOME", Toolkit::Gtk),
            ("X-Cinnamon", Toolkit::Gtk),
            ("XFCE", Toolkit::Gtk),
            ("MATE", Toolkit::Gtk),
            ("LXDE", Toolkit::Gtk),
            ("Budgie:GNOME", Toolkit::Gtk),
            ("Pantheon", Toolkit::Gtk),
            ("Unity", Toolkit::Gtk),
            ("KDE", Toolkit::Qt),
            ("LXQt", Toolkit::Qt),
            ("Deepin", Toolkit::Qt),
            ("sway", Toolkit::Ui),
            ("i3", Toolkit::Ui),
            ("COSMIC", Toolkit::Ui),
            ("", Toolkit::Ui),
        ] {
            assert_eq!(choose(Requested::Auto, &toks(xdg), all).0, want, "{xdg}");
        }
    }

    #[test]
    fn qt_wins_over_generic_gtk_token() {
        assert_eq!(preferred_toolkit(&toks("GNOME:KDE")), Toolkit::Qt);
    }

    #[test]
    fn tokens_merge_session_vars_without_duplicates() {
        let t = desktop_tokens(|v| match v {
            "XDG_CURRENT_DESKTOP" => Some("ubuntu:GNOME".into()),
            "XDG_SESSION_DESKTOP" => Some("ubuntu".into()),
            "DESKTOP_SESSION" => Some("ubuntu-wayland".into()),
            _ => None,
        });
        assert_eq!(t, ["ubuntu", "gnome", "ubuntu-wayland"]);
    }

    #[test]
    fn fallback_chains() {
        let gnome = toks("GNOME");
        let kde = toks("KDE");
        assert_eq!(
            choose(Requested::Auto, &gnome, |t| t != Toolkit::Gtk).0,
            Toolkit::Qt
        );
        assert_eq!(choose(Requested::Auto, &gnome, |_| false).0, Toolkit::Ui);
        assert_eq!(
            choose(Requested::Auto, &kde, |t| t != Toolkit::Qt).0,
            Toolkit::Gtk
        );
        assert_eq!(choose(Requested::Auto, &kde, |_| false).0, Toolkit::Ui);
        let (tk, why) = choose(Requested::Auto, &gnome, |_| false);
        assert_eq!(tk, Toolkit::Ui);
        assert!(why.contains("falling back"), "{why}");
    }

    #[test]
    fn override_priority_cli_env_config() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let (r, rest) = requested_from(
            &a(&["--gui", "qt", "x.tif"]),
            Some("gtk".into()),
            Some("ui".into()),
        );
        assert_eq!(r, Requested::Explicit(Toolkit::Qt));
        assert_eq!(rest, ["x.tif"]);
        let (r, _) = requested_from(&a(&["--gui=gtk"]), None, None);
        assert_eq!(r, Requested::Explicit(Toolkit::Gtk));
        let (r, _) = requested_from(&[], Some("gtk".into()), Some("qt".into()));
        assert_eq!(r, Requested::Explicit(Toolkit::Gtk));
        let (r, _) = requested_from(&[], None, Some("tk".into()));
        assert_eq!(r, Requested::Explicit(Toolkit::Ui));
        let (r, _) = requested_from(&[], None, Some("bogus".into()));
        assert_eq!(r, Requested::Auto);
        let (r, _) = requested_from(&a(&["--gui"]), Some("qt".into()), None);
        assert_eq!(
            r,
            Requested::Auto,
            "bare --gui means auto and wins over env"
        );
    }

    #[test]
    fn explicit_choice_is_honoured_and_falls_back() {
        let gnome = toks("GNOME");
        assert_eq!(
            choose(Requested::Explicit(Toolkit::Qt), &gnome, all).0,
            Toolkit::Qt
        );
        assert_eq!(
            choose(Requested::Explicit(Toolkit::Ui), &gnome, all).0,
            Toolkit::Ui
        );
        assert_eq!(
            choose(Requested::Explicit(Toolkit::Qt), &gnome, |t| t
                != Toolkit::Qt)
            .0,
            Toolkit::Gtk
        );
    }
}
