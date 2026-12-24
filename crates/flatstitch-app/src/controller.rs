//! The window's state machine, shared by every interface (egui, GTK, Qt).
//! A toolkit forwards user actions here and applies the [`Update`]s that
//! [`Controller::poll`] returns; it holds no behaviour of its own.

use std::path::PathBuf;
use std::sync::Arc;

use flatstitch_core::preview::Rgb8;
use flatstitch_i18n::t;

use crate::thumbs::{PreviewLoader, RESULT_SIZE, THUMB_SIZE};
use crate::{Config, FileList, Job, JobEvent, Settings};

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
}

/// What changed since the last poll, for toolkits that update widgets
/// one by one. Immediate-mode toolkits can just redraw from the state.
#[derive(Debug)]
pub enum Update {
    /// Thumbnail of a listed file is ready.
    Thumb(PathBuf, Rgb8),
    /// A listed file could not be read and was taken off the list.
    Removed(PathBuf),
    /// Preview of the first written file (Err: could not render it).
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
    loader: PreviewLoader,
    pending: Vec<Update>,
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
            loader: PreviewLoader::new(move || w()),
            pending: Vec::new(),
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
        for p in &added {
            self.loader.request(p.clone(), THUMB_SIZE);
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
        }
    }

    pub fn clear(&mut self) {
        if !self.running() {
            self.files.clear();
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
            self.saved_settings = self.settings.clone();
        }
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
        self.job = Some(Job::start(inputs, output, &self.settings, move || wake()));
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
        self.loader.stop();
        match self.job.take() {
            Some(j) => j.stop(),
            None => flatstitch_core::wait_for_abandoned(|| false),
        }
    }

    /// Everything that happened since the last call.
    pub fn poll(&mut self) -> Vec<Update> {
        let mut out = std::mem::take(&mut self.pending);
        self.poll_job(&mut out);
        self.poll_previews(&mut out);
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
                if let Some(first) = paths.first() {
                    self.loader.request(first.clone(), RESULT_SIZE);
                }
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
    }

    fn poll_previews(&mut self, out: &mut Vec<Update>) {
        for (path, r) in self.loader.poll() {
            if self.written.first() == Some(&path) {
                out.push(Update::ResultPreview(r));
                continue;
            }
            if !self.files.items().contains(&path) {
                continue; // removed while loading
            }
            match r {
                Ok(img) => out.push(Update::Thumb(path, img)),
                Err(e) => {
                    // As in v1.1.0: unreadable files leave the list with a message.
                    self.files.remove(&path);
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
    }
}
