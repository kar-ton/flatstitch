//! The window's state machine, shared by every interface (egui, GTK, Qt).
//! A toolkit forwards user actions here and applies the [`Update`]s that
//! [`Controller::poll`] returns; it holds no behaviour of its own.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use flatstitch_core::preview::Rgb8;
use flatstitch_i18n::t;

use crate::ahead::Ahead;
use crate::updates::{self, Updates};
use crate::{Config, FileList, Job, JobEvent, Settings, UpdateAction, UpdateBar};

/// How long the settings must stay the same before the features are
/// searched for again: a number may be changed in many small steps.
const SETTINGS_DELAY: Duration = Duration::from_millis(400);

/// A message box to show: `(title, body)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dialog {
    pub title: String,
    pub body: String,
    pub kind: DialogKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    Error,
    Warning,
    Info,
}

/// What changed since the last poll, for toolkits that update widgets
/// one by one. Immediate-mode toolkits can just redraw from the state.
#[derive(Debug)]
pub enum Update {
    /// Thumbnail of a listed file is ready.
    Thumb(PathBuf, Rgb8),
    /// A listed file could not be read and was taken off the list.
    Removed(PathBuf),
    /// Preview of the first written file (Err: there is none).
    ResultPreview(Result<Rgb8, String>),
    /// A line was appended to the log.
    Log(String),
    /// Progress fraction or status text changed.
    Progress,
    /// The output field was filled in automatically.
    Output,
    /// The job ended; buttons and tabs should follow `running()`.
    Finished {
        show_result: bool,
    },
    Dialog(Dialog),
    /// Close the window as if the user did: an update takes over.
    Close,
}

pub struct Controller {
    pub cfg: Config,
    pub settings: Settings,
    saved_settings: Settings,
    pub files: FileList,
    output: String,
    output_is_auto: bool,
    job: Option<Job>,
    pub progress: f32,
    pub status: String,
    pub log: String,
    pub written: Vec<PathBuf>,
    ahead: Ahead,
    /// Of the running job, shown if it succeeds.
    preview: Option<Rgb8>,
    pending: Vec<Update>,
    updates: Updates,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Controller {
    /// `wake` is called from worker threads whenever `poll` has
    /// something new; it must make the toolkit's main loop call `poll`.
    pub fn new(cfg: Config, wake: impl Fn() + Send + Sync + 'static) -> Controller {
        let settings = Settings::from_config(&cfg);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let w = wake.clone();
        Controller {
            saved_settings: settings.clone(),
            settings,
            cfg,
            files: FileList::default(),
            output: String::new(),
            output_is_auto: false,
            job: None,
            progress: 0.0,
            status: t!("gui.action.status_ready"),
            log: String::new(),
            written: Vec::new(),
            ahead: Ahead::new(move || w()),
            preview: None,
            pending: Vec::new(),
            updates: Updates::new(wake.clone()),
            wake,
        }
    }

    pub fn running(&self) -> bool {
        self.job.is_some()
    }

    pub fn is_cancelling(&self) -> bool {
        self.job.as_ref().is_some_and(Job::is_cancelling)
    }

    pub fn output(&self) -> &str {
        &self.output
    }

    /// The user typed into the output field.
    pub fn set_output(&mut self, text: &str) {
        if text != self.output {
            self.output = text.to_owned();
            self.output_is_auto = false;
        }
    }

    /// Path to suggest in the "Save as" dialog.
    pub fn output_suggestion(&self) -> PathBuf {
        crate::resolve_output(&self.output, self.files.items())
    }

    /// Add files or folders; returns the paths actually added, in order,
    /// so a toolkit can create their rows. Thumbnails follow as updates.
    pub fn add_paths(&mut self, paths: &[PathBuf]) -> Vec<PathBuf> {
        if self.running() {
            return Vec::new();
        }
        let added = self.files.add_paths(paths);
        if !added.is_empty() {
            self.look_ahead(Duration::ZERO);
        }
        // As in v1.1.0: suggest the default name once files are added.
        if !added.is_empty() && self.output.trim().is_empty() {
            self.set_auto_output();
        }
        added
    }

    pub fn remove(&mut self, path: &std::path::Path) {
        if !self.running() {
            self.files.remove(path);
            self.look_ahead(Duration::ZERO);
        }
    }

    pub fn clear(&mut self) {
        if !self.running() {
            self.files.clear();
            self.look_ahead(Duration::ZERO);
        }
    }

    /// Thumbnails and features of the listed files in the background
    /// (Ш-8). A running job does this itself.
    fn look_ahead(&self, delay: Duration) {
        if !self.running() {
            let options = self.settings.to_options();
            self.ahead.request(self.files.items(), options, delay);
        }
    }

    /// Fill the output field with the next free default name (F-11).
    fn set_auto_output(&mut self) {
        let p = flatstitch_core::pipeline::default_output_path(self.files.items());
        self.output = p.display().to_string();
        self.output_is_auto = true;
        self.pending.push(Update::Output);
    }

    /// Write settings to the config if they changed (G-8).
    pub fn save_settings(&mut self) {
        if self.settings != self.saved_settings {
            self.settings.write_to(&mut self.cfg);
            let _ = self.cfg.save_default();
            let search = |s: &Settings| (s.detector, s.to_options().downscale);
            let other_features = search(&self.settings) != search(&self.saved_settings);
            self.saved_settings = self.settings.clone();
            if other_features {
                self.look_ahead(SETTINGS_DELAY);
            }
        }
    }

    /// Call once when the window opens: looks for a new version if it is
    /// time to. Not part of `new`, which must not use the network.
    pub fn check_updates_on_start(&mut self) {
        self.updates.on_start(&self.cfg, &mut self.pending);
        if !self.pending.is_empty() {
            (self.wake)();
        }
    }

    /// "Check for updates" pressed.
    pub fn check_updates(&mut self) {
        self.updates.check(true);
        self.pending.push(Update::Progress);
        (self.wake)();
    }

    pub fn automatic_updates(&self) -> bool {
        updates::automatic(&self.cfg)
    }

    pub fn set_automatic_updates(&mut self, on: bool) {
        updates::set_automatic(&mut self.cfg, on);
    }

    /// What to show above the toolbar, if anything.
    pub fn update_bar(&self) -> Option<UpdateBar> {
        self.updates.bar(self.running())
    }

    /// A button of the update bar was pressed.
    pub fn update_action(&mut self, action: UpdateAction) {
        let stitching = self.running();
        self.updates.act(action, stitching, &mut self.pending);
        self.pending.push(Update::Progress);
        (self.wake)();
    }

    /// Switch the interface language; the toolkit then relabels widgets.
    pub fn switch_language(&mut self, code: &str) {
        crate::switch_language(&mut self.cfg, code);
        if !self.running() {
            self.status = t!("gui.action.status_ready");
        }
    }

    /// "Stitch" pressed. Returns false (and queues a dialog) when the
    /// job cannot start.
    pub fn start(&mut self) -> bool {
        if self.running() {
            return false;
        }
        if self.updates.installing() {
            self.pending.push(Update::Dialog(Dialog {
                title: t!("gui.update.title"),
                body: t!("gui.update.busy"),
                kind: DialogKind::Warning,
            }));
            return false;
        }
        if let Some((title, body)) = crate::validate(&self.files) {
            self.pending.push(Update::Dialog(Dialog {
                title,
                body,
                kind: DialogKind::Warning,
            }));
            return false;
        }
        self.save_settings();
        if self.output.trim().is_empty() {
            self.set_auto_output();
        }
        let inputs = self.files.items().to_vec();
        let output = crate::resolve_output(&self.output, &inputs);
        self.log.clear();
        self.written.clear();
        self.progress = 0.0;
        self.status = t!("gui.action.status_processing");
        let wake = self.wake.clone();
        self.preview = None;
        let ahead = self.ahead.pause();
        self.job = Some(Job::start_after(
            inputs,
            output,
            &self.settings,
            ahead,
            move || wake(),
        ));
        true
    }

    pub fn cancel(&mut self) {
        if let Some(j) = &self.job {
            j.cancel();
            self.status = t!("gui.action.status_cancelling");
            self.pending.push(Update::Progress);
        }
    }

    /// Window closing: keep the settings and stop the job, also one that
    /// was cancelled a moment ago.
    pub fn shutdown(&mut self) {
        self.save_settings();
        if let Some(j) = &self.job {
            j.cancel();
        }
        self.ahead.stop();
        if let Some(j) = self.job.take() {
            j.stop();
        }
    }

    /// Everything that happened since the last call.
    pub fn poll(&mut self) -> Vec<Update> {
        let mut out = std::mem::take(&mut self.pending);
        self.poll_job(&mut out);
        self.poll_thumbs(&mut out);
        self.updates.poll(&mut self.cfg, &mut out);
        out.append(&mut self.pending);
        out
    }

    fn poll_job(&mut self, out: &mut Vec<Update>) {
        let Some(job) = &self.job else { return };
        let mut finished = None;
        for ev in job.poll() {
            match ev {
                JobEvent::Log { text, .. } => {
                    self.log.push_str(&text);
                    self.log.push('\n');
                    out.push(Update::Log(text));
                }
                JobEvent::Progress { fraction, text } => {
                    self.progress = fraction;
                    if !job.is_cancelling() {
                        self.status = text;
                    }
                    out.push(Update::Progress);
                }
                JobEvent::Preview(img) => self.preview = Some(img),
                JobEvent::Finished(o) => finished = Some(o),
            }
        }
        let Some(o) = finished else { return };
        self.job = None;
        let mut show_result = false;
        match o.result {
            Ok(paths) => {
                // The automatic name now exists: move on to the next free
                // one so a second run never overwrites silently.
                if self.output_is_auto {
                    self.set_auto_output();
                }
                self.progress = 1.0;
                self.status = t!("gui.action.status_done");
                self.written = paths;
                show_result = true;
                if !o.warnings.is_empty() {
                    out.push(Update::Dialog(Dialog {
                        title: t!("gui.dialog.warnings_title"),
                        body: o.warnings.join("\n\n"),
                        kind: DialogKind::Warning,
                    }));
                }
            }
            Err(_) if o.cancelled => {
                self.progress = 0.0;
                self.status = t!("gui.action.status_cancelled");
            }
            Err(e) => {
                self.status = t!("gui.action.status_error");
                let line = t!("cli.error.prefix", error = &e);
                self.log.push_str(&line);
                self.log.push('\n');
                out.push(Update::Log(line));
                out.push(Update::Dialog(Dialog {
                    title: t!("gui.dialog.stitch_failed_title"),
                    body: e,
                    kind: DialogKind::Error,
                }));
            }
        }
        out.push(Update::Progress);
        out.push(Update::Finished { show_result });
        let preview = self.preview.take();
        if show_result {
            let none = || t!("gui.result.preview_failed");
            out.push(Update::ResultPreview(preview.ok_or_else(none)));
        }
        // What the job left undone, for the next one.
        self.look_ahead(Duration::ZERO);
    }

    fn poll_thumbs(&mut self, out: &mut Vec<Update>) {
        let mut unreadable = false;
        for (path, r) in self.ahead.poll() {
            if !self.files.items().contains(&path) {
                continue; // removed while loading
            }
            match r {
                Ok(img) => out.push(Update::Thumb(path, img)),
                Err(e) => {
                    // As in v1.1.0: unreadable files leave the list with a message.
                    self.files.remove(&path);
                    unreadable = true;
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    out.push(Update::Removed(path));
                    out.push(Update::Dialog(Dialog {
                        title: t!("gui.dialog.read_error_title"),
                        body: format!("{name}: {e}"),
                        kind: DialogKind::Error,
                    }));
                }
            }
        }
        if unreadable {
            self.look_ahead(Duration::ZERO);
        }
    }
}
