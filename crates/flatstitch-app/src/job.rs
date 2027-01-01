//! Running a stitch in a background thread (TZ G-5, G-6, G-7, N-3): log
//! lines, progress and the outcome arrive over a channel the GUI drains
//! from its own event loop; cancellation is cooperative.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use flatstitch_core::preview::Rgb8;
use flatstitch_core::{stitch_with, Observer, Scans, Stage, StitchError};
use flatstitch_i18n::t;
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};

use crate::ahead::Paused;
use crate::settings::Settings;
use crate::thumbs::RESULT_SIZE;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    /// Written files, or the localised error message.
    pub result: Result<Vec<PathBuf>, String>,
    pub cancelled: bool,
    /// Warnings logged during the run (disconnected groups, gaps), for a
    /// dialog after the run.
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JobEvent {
    Log {
        level: LogLevel,
        text: String,
    },
    Progress {
        fraction: f32,
        text: String,
    },
    /// Of the first written file; the job may still fail after it.
    Preview(Rgb8),
    Finished(Outcome),
}

type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct Sink {
    tx: Sender<JobEvent>,
    wake: Wake,
}

impl Sink {
    fn send(&self, e: JobEvent) {
        let _ = self.tx.send(e);
        (self.wake)();
    }
}

/// Forwards `tracing` events of the worker thread into the channel.
struct ChannelLayer {
    sink: Sink,
    warnings: Arc<Mutex<Vec<String>>>,
}

#[derive(Default)]
struct Message(String);

impl Visit for Message {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.0 = value.to_string();
        }
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

impl<S: Subscriber> Layer<S> for ChannelLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let level = match *event.metadata().level() {
            Level::ERROR => LogLevel::Error,
            Level::WARN => LogLevel::Warning,
            Level::INFO => LogLevel::Info,
            _ => return,
        };
        let mut m = Message::default();
        event.record(&mut m);
        if level == LogLevel::Warning {
            self.warnings
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(m.0.clone());
        }
        self.sink.send(JobEvent::Log { level, text: m.0 });
    }
}

struct JobObserver {
    sink: Sink,
    cancel: Arc<AtomicBool>,
    /// Highest fraction sent so far: pairs finish on several threads and
    /// may report slightly out of order, the bar must never move back.
    shown: Mutex<f32>,
}

/// Overall fraction and label for a pipeline stage.
pub fn progress_of(stage: Stage, done: usize, total: usize) -> (f32, String) {
    let part = if total == 0 {
        1.0
    } else {
        done as f32 / total as f32
    };
    match stage {
        Stage::Features => (
            0.30 * part,
            t!("gui.progress.features", done = done, total = total),
        ),
        Stage::Matching => (
            0.30 + 0.20 * part,
            t!("gui.progress.matching", done = done, total = total),
        ),
        Stage::Layout { group, groups } => (
            0.50 + 0.50 * group as f32 / groups.max(1) as f32,
            t!("gui.progress.layout", group = group + 1, groups = groups),
        ),
        Stage::Compositing { group, groups } => (
            0.50 + 0.50 * (group as f32 + 0.9 * part) / groups.max(1) as f32,
            t!(
                "gui.progress.compositing",
                group = group + 1,
                groups = groups,
                done = done,
                total = total
            ),
        ),
        Stage::Saving { group, groups } => (
            0.50 + 0.50 * (group as f32 + 0.9 + 0.1 * part) / groups.max(1) as f32,
            t!("gui.progress.saving", group = group + 1, groups = groups),
        ),
    }
}

impl Observer for JobObserver {
    fn progress(&self, stage: Stage, done: usize, total: usize) {
        let (fraction, text) = progress_of(stage, done, total);
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        if fraction < *shown {
            return;
        }
        *shown = fraction;
        self.sink.send(JobEvent::Progress { fraction, text });
    }
    fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    fn preview_size(&self, group: usize) -> Option<(usize, usize)> {
        (group == 0).then_some(RESULT_SIZE)
    }
    fn preview(&self, _path: &Path, img: Rgb8) {
        self.sink.send(JobEvent::Preview(img));
    }
}

/// A running (or finished) stitch.
pub struct Job {
    rx: Receiver<JobEvent>,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Job {
    /// Start stitching `inputs` into `output`. `wake` is called from the
    /// worker after every event, so the GUI can schedule a redraw.
    pub fn start(
        inputs: Vec<PathBuf>,
        output: PathBuf,
        settings: &Settings,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Job {
        Self::launch(inputs, output, settings, Arc::default(), None, wake)
    }

    /// [`Self::start`] with what was found ahead (Ш-8), once the search
    /// has stopped.
    pub fn start_after(
        inputs: Vec<PathBuf>,
        output: PathBuf,
        settings: &Settings,
        (scans, paused): (Arc<Scans>, Paused),
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Job {
        Self::launch(inputs, output, settings, scans, Some(paused), wake)
    }

    fn launch(
        inputs: Vec<PathBuf>,
        output: PathBuf,
        settings: &Settings,
        scans: Arc<Scans>,
        paused: Option<Paused>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Job {
        let (tx, rx) = channel();
        let sink = Sink {
            tx,
            wake: Arc::new(wake),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let options = settings.to_options();
        let obs = JobObserver {
            sink: sink.clone(),
            cancel: cancel.clone(),
            shown: Mutex::new(0.0),
        };
        let handle = std::thread::Builder::new()
            .name("flatstitch-job".into())
            .spawn(move || {
                let warnings = Arc::new(Mutex::new(Vec::new()));
                let subscriber = tracing_subscriber::registry().with(ChannelLayer {
                    sink: sink.clone(),
                    warnings: warnings.clone(),
                });
                let collected = tracing::subscriber::with_default(subscriber, || {
                    tracing::info!("{}", t!("cli.found_images", n = inputs.len()));
                    for p in &inputs {
                        tracing::info!("  - {}", p.display());
                    }
                    // Both set OpenCV's thread count. Waited for here, not
                    // in the window's thread.
                    if let Some(p) = &paused {
                        p.wait(|| obs.is_cancelled());
                    }
                    catch_unwind(AssertUnwindSafe(|| {
                        stitch_with(&inputs, &output, &options, &obs, &scans)
                    }))
                });
                let (result, was_cancelled) = match collected {
                    Ok(Ok(paths)) => (Ok(paths), false),
                    Ok(Err(StitchError::Cancelled)) => {
                        (Err(StitchError::Cancelled.to_string()), true)
                    }
                    Ok(Err(e)) => (Err(e.to_string()), false),
                    Err(panic) => {
                        let what = panic
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_else(|| "internal error".into());
                        (Err(t!("gui.error.internal", error = what)), false)
                    }
                };
                let warnings =
                    std::mem::take(&mut *warnings.lock().unwrap_or_else(|e| e.into_inner()));
                sink.send(JobEvent::Finished(Outcome {
                    result,
                    cancelled: was_cancelled,
                    warnings,
                }));
            })
            .ok();
        Job { rx, cancel, handle }
    }

    /// Ask the worker to stop at the next tile or pair.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Cancel and wait until nothing of the job is running, so that the
    /// program can exit: the unfinished output is removed and OpenCV is
    /// not unloaded in the middle of a computation.
    pub fn stop(mut self) {
        self.cancel();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        flatstitch_core::wait_for_abandoned(|| false);
    }

    pub fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// Events that arrived since the last call (never blocks).
    pub fn poll(&self) -> Vec<JobEvent> {
        let mut v: Vec<JobEvent> = self.rx.try_iter().collect();
        if self.handle.is_none() && v.is_empty() {
            v.push(JobEvent::Finished(Outcome {
                result: Err(t!(
                    "gui.error.internal",
                    error = "could not start worker thread"
                )),
                cancelled: false,
                warnings: Vec::new(),
            }));
        }
        v
    }
}

/// Open the folder containing `path` in the system file manager.
pub fn open_containing_folder(path: &Path) -> std::io::Result<()> {
    let dir = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent().map(Path::to_path_buf).unwrap_or_default()
    };
    open(dir)
}

/// Open a folder or a web address with the system's program for it.
pub fn open(target: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
    let cmd = if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    std::process::Command::new(cmd)
        .arg(target)
        .spawn()
        .map(|_| ())
}
