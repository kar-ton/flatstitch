//! The update bar (О-3…О-5): when to look for a new version, what the
//! window shows and what its buttons do. Downloading and installing is in
//! `flatstitch-update`.

use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flatstitch_i18n::t;
use flatstitch_update::{Done, Error, Kind, CURRENT, ERROR_VAR, OFFICIAL};

use crate::{job, Config, Dialog, DialogKind, Update};

const AUTO_KEY: &str = "update_check";
const LAST_KEY: &str = "update_last_check";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateAction {
    Install,
    News,
    Later,
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateButton {
    pub action: UpdateAction,
    pub label: String,
    pub enabled: bool,
}

/// A line above the rest of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateBar {
    pub text: String,
    pub buttons: Vec<UpdateButton>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Idle,
    Checking { by_button: bool },
    Available(String),
    Installing(String),
    Installed(String),
}

enum Event {
    Checked(Result<Option<String>, Error>),
    Installed(Result<Done, Error>),
}

pub(crate) struct Updates {
    state: State,
    worker: Option<Receiver<Event>>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

pub(crate) fn automatic(cfg: &Config) -> bool {
    cfg.values.get(AUTO_KEY).and_then(|v| v.as_bool()) != Some(false)
}

pub(crate) fn set_automatic(cfg: &mut Config, on: bool) {
    cfg.set(AUTO_KEY, on);
    let _ = cfg.save_default();
}

fn since_epoch() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

/// Is it time for the daily check? Also when the last one lies in the
/// future: the clock was wrong then or is now.
fn due(cfg: &Config, now: Duration) -> bool {
    let last = cfg.values.get(LAST_KEY).and_then(|v| v.as_u64());
    automatic(cfg)
        && last.is_none_or(|s| {
            now.checked_sub(Duration::from_secs(s))
                .is_none_or(|d| d >= DAY)
        })
}

fn message(kind: DialogKind, body: String) -> Update {
    Update::Dialog(Dialog {
        title: t!("gui.update.title"),
        body,
        kind,
    })
}

fn explain(e: &Error) -> String {
    let error = e.text();
    match e {
        Error::Download(_) => t!("gui.update.download_failed", error = error),
        Error::Signature(_) => t!("gui.update.signature_failed", error = error),
        Error::Install(_) => t!("gui.update.install_failed", error = error),
        Error::Cancelled => t!("gui.update.cancelled"),
    }
}

impl Updates {
    pub(crate) fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Updates {
        Updates {
            state: State::Idle,
            worker: None,
            wake,
        }
    }

    /// The window has opened.
    pub(crate) fn on_start(&mut self, cfg: &Config, out: &mut Vec<Update>) {
        // The Windows helper reopened the window after a failure.
        if let Ok(error) = std::env::var(ERROR_VAR) {
            out.push(message(
                DialogKind::Error,
                if error.is_empty() {
                    explain(&Error::Cancelled)
                } else {
                    explain(&Error::Install(error))
                },
            ));
        }
        if due(cfg, since_epoch()) {
            self.check(false);
        }
    }

    pub(crate) fn check(&mut self, by_button: bool) {
        match &mut self.state {
            // The background check is under way: answer for it instead.
            State::Checking { by_button: b } => *b |= by_button,
            State::Idle | State::Available(_) => {
                self.state = State::Checking { by_button };
                self.run(|| Event::Checked(flatstitch_update::check(&OFFICIAL, CURRENT)));
            }
            State::Installing(_) | State::Installed(_) => {}
        }
    }

    fn run(&mut self, work: impl FnOnce() -> Event + Send + 'static) {
        let (tx, rx) = channel();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            wake();
        });
        self.worker = Some(rx);
    }

    /// Nothing else may start: on Windows the program is about to close.
    pub(crate) fn installing(&self) -> bool {
        matches!(self.state, State::Installing(_))
    }

    pub(crate) fn bar(&self, stitching: bool) -> Option<UpdateBar> {
        use UpdateAction::*;
        let (text, actions): (String, &[UpdateAction]) = match &self.state {
            State::Idle | State::Checking { by_button: false } => return None,
            State::Checking { by_button: true } => (t!("gui.update.checking"), &[]),
            State::Available(v) => (
                t!("gui.update.available", version = v),
                &[Install, News, Later],
            ),
            State::Installing(v) => (t!("gui.update.installing", version = v), &[]),
            State::Installed(v) => (t!("gui.update.installed", version = v), &[Restart, Later]),
        };
        let button = |&action: &UpdateAction| UpdateButton {
            action,
            label: match action {
                Install => t!("gui.update.install"),
                News => t!("gui.update.whats_new"),
                Later => t!("gui.update.later"),
                Restart => t!("gui.update.restart"),
            },
            enabled: !(stitching && matches!(action, Install | Restart)),
        };
        Some(UpdateBar {
            text,
            buttons: actions.iter().map(button).collect(),
        })
    }

    pub(crate) fn act(&mut self, action: UpdateAction, stitching: bool, out: &mut Vec<Update>) {
        let open = |url: String, out: &mut Vec<Update>| {
            if let Err(e) = job::open(&url) {
                out.push(message(DialogKind::Error, format!("{url}\n{e}")));
            }
        };
        let releases = OFFICIAL.releases;
        match (action, self.state.clone()) {
            (UpdateAction::News, State::Available(v)) => open(format!("{releases}/tag/v{v}"), out),
            (UpdateAction::Later, State::Available(_) | State::Installed(_)) => {
                self.state = State::Idle;
            }
            (UpdateAction::Install, State::Available(v)) if !stitching => {
                let kind = flatstitch_update::detect();
                if kind == Kind::Manual {
                    return open(format!("{releases}/tag/v{v}"), out);
                }
                self.state = State::Installing(v.clone());
                self.run(move || {
                    Event::Installed(
                        flatstitch_update::download(&OFFICIAL, &kind, &v)
                            .and_then(|dir| flatstitch_update::install(&v, &dir)),
                    )
                });
            }
            (UpdateAction::Restart, State::Installed(_)) if !stitching => {
                match flatstitch_update::restart() {
                    Ok(()) => out.push(Update::Close),
                    Err(e) => out.push(message(DialogKind::Error, e.to_string())),
                }
            }
            _ => {}
        }
    }

    pub(crate) fn poll(&mut self, cfg: &mut Config, out: &mut Vec<Update>) {
        let Some(event) = self.worker.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            return;
        };
        self.worker = None;
        if matches!(event, Event::Checked(Ok(_))) {
            cfg.set(LAST_KEY, since_epoch().as_secs());
            let _ = cfg.save_default();
        }
        self.finish(event, out);
    }

    fn finish(&mut self, event: Event, out: &mut Vec<Update>) {
        out.push(Update::Progress);
        let state = std::mem::replace(&mut self.state, State::Idle);
        let by_button = state == State::Checking { by_button: true };
        match (event, state) {
            (Event::Checked(Ok(Some(v))), _) => self.state = State::Available(v),
            (Event::Checked(Ok(None)), _) if by_button => {
                let body = t!("gui.update.up_to_date", version = CURRENT);
                out.push(message(DialogKind::Info, body));
            }
            (Event::Checked(Err(e)), _) if by_button => {
                let body = t!("gui.update.check_failed", error = e.text());
                out.push(message(DialogKind::Error, body));
            }
            // О-3: the automatic check has nothing to say.
            (Event::Checked(_), _) => {}
            (Event::Installed(Ok(Done::Installed)), State::Installing(v)) => {
                self.state = State::Installed(v);
            }
            (Event::Installed(Ok(Done::Exit)), _) => out.push(Update::Close),
            (Event::Installed(Err(e)), State::Installing(v)) => {
                // Still on offer: the old version works and may try again.
                self.state = State::Available(v);
                if e != Error::Cancelled {
                    out.push(message(DialogKind::Error, explain(&e)));
                }
            }
            (Event::Installed(_), _) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flatstitch_i18n::{tr_in, SUPPORTED_LANGUAGES};

    fn updates(state: State) -> Updates {
        Updates {
            state,
            ..Updates::new(Arc::new(|| {}))
        }
    }

    fn dialogs(out: &[Update]) -> Vec<DialogKind> {
        out.iter()
            .filter_map(|u| match u {
                Update::Dialog(d) => Some(d.kind),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn automatic_check_runs_once_a_day_and_can_be_switched_off() {
        let now = Duration::from_secs(1_800_000_000);
        let mut cfg = Config::default();
        assert!(due(&cfg, now));
        for (ago, want) in [(60, false), (86_399, false), (86_400, true)] {
            cfg.set(LAST_KEY, now.as_secs() - ago);
            assert_eq!(due(&cfg, now), want, "{ago} s ago");
        }
        cfg.set(LAST_KEY, now.as_secs() + 999);
        assert!(due(&cfg, now), "the clock was set back");
        cfg.set(AUTO_KEY, false);
        assert!(!due(&cfg, now));
    }

    #[test]
    fn only_the_button_reports_what_it_found() {
        let offline = || Event::Checked(Err(Error::Download("offline".into())));
        for (by_button, event, want) in [
            (false, offline(), vec![]),
            (true, offline(), vec![DialogKind::Error]),
            (false, Event::Checked(Ok(None)), vec![]),
            (true, Event::Checked(Ok(None)), vec![DialogKind::Info]),
        ] {
            let mut u = updates(State::Checking { by_button });
            let mut out = Vec::new();
            u.finish(event, &mut out);
            assert_eq!(dialogs(&out), want);
            assert_eq!(u.bar(false), None);
        }
    }

    #[test]
    fn offer_can_be_postponed_but_not_installed_while_stitching() {
        let mut u = updates(State::Checking { by_button: false });
        let mut out = Vec::new();
        u.finish(Event::Checked(Ok(Some("9.9.9".into()))), &mut out);
        let enabled = |u: &Updates, stitching| -> Vec<bool> {
            let bar = u.bar(stitching).unwrap();
            assert!(bar.text.contains("9.9.9"));
            bar.buttons.iter().map(|b| b.enabled).collect()
        };
        assert_eq!(enabled(&u, false), [true, true, true]);
        assert_eq!(enabled(&u, true), [false, true, true]);
        u.act(UpdateAction::Install, true, &mut out);
        assert_eq!(u.state, State::Available("9.9.9".into()));
        u.act(UpdateAction::Later, false, &mut out);
        assert_eq!(u.bar(false), None);
    }

    #[test]
    fn failed_update_is_explained_and_stays_on_offer() {
        for (error, want) in [
            (Error::Download("x".into()), vec![DialogKind::Error]),
            (Error::Signature("x".into()), vec![DialogKind::Error]),
            (Error::Install("x".into()), vec![DialogKind::Error]),
            (Error::Cancelled, vec![]),
        ] {
            let mut u = updates(State::Installing("9.9.9".into()));
            assert!(u.installing());
            let mut out = Vec::new();
            u.finish(Event::Installed(Err(error)), &mut out);
            assert_eq!(dialogs(&out), want);
            assert_eq!(u.state, State::Available("9.9.9".into()));
            assert!(!out.iter().any(|u| matches!(u, Update::Close)));
        }
    }

    #[test]
    fn texts_are_translated_with_their_values() {
        for (lang, _, _) in SUPPORTED_LANGUAGES {
            for key in [
                "gui.update.available",
                "gui.update.installing",
                "gui.update.installed",
                "gui.update.up_to_date",
            ] {
                let s = tr_in(lang, key, &[("version", &"9.9.9")]);
                assert!(s.contains("9.9.9"), "{lang} {key}: {s}");
            }
            for key in [
                "gui.update.check_failed",
                "gui.update.download_failed",
                "gui.update.signature_failed",
                "gui.update.install_failed",
            ] {
                let s = tr_in(lang, key, &[("error", &"E77")]);
                assert!(s.contains("E77"), "{lang} {key}: {s}");
            }
        }
    }
}
