//! Rust half of the Qt interface: a `Backend` wrapping the shared
//! `Controller`, exposed to the C++ widgets through a `cxx` bridge.

use std::path::{Path, PathBuf};

use flatstitch_app::settings::{BACKGROUNDS, COMPRESSIONS, DETECTORS, INTERPOLATIONS};
use flatstitch_app::thumbs::{RESULT_SIZE, THUMB_SIZE};
use flatstitch_app::{help, job, Config, Controller, DialogKind, Update, UpdateAction};
use flatstitch_core::preview::Rgb8;
use flatstitch_core::Background;
use flatstitch_i18n::t;

// The bridge is the only unsafe code in the crate: cxx checks the
// signatures on both sides and generates the glue.
#[allow(unsafe_code)]
#[cxx::bridge(namespace = "fsqt")]
mod ffi {
    /// Settings as widget values (indices into the option lists).
    struct UiSettings {
        detector: i32,
        background: i32,
        bundle: bool,
        orient: bool,
        downscale_auto: bool,
        downscale: f64,
        min_inliers: i32,
        sharpen: f64,
        compression: i32,
        interpolation: i32,
        jobs: i32,
    }

    /// One `Update`, flattened. `kind`: 1 thumbnail, 2 removed,
    /// 3 result preview (`flag` = ok), 4 log line, 5 progress/status,
    /// 6 output field, 7 finished (`flag` = show result),
    /// 8 dialog (`text` title, `body`, `flag` = error, `info`),
    /// 9 close the window.
    struct Msg {
        kind: u8,
        path: String,
        text: String,
        body: String,
        flag: bool,
        info: bool,
        width: u32,
        height: u32,
        rgb: Vec<u8>,
    }

    /// A button of the update bar; `id` goes back to `update_action`.
    struct UpdateBtn {
        id: u8,
        label: String,
        enabled: bool,
    }

    struct Lang {
        code: String,
        name: String,
    }

    extern "Rust" {
        type Backend;

        fn tr(key: &str) -> String;
        fn help_title() -> String;
        fn github_url() -> String;
        fn issues_url() -> String;
        fn languages() -> Vec<Lang>;
        fn current_language() -> String;
        /// 0 detector, 1 background, 2 compression, 3 interpolation.
        fn option_labels(which: u8) -> Vec<String>;
        fn cpu_count() -> i32;
        fn thumb_width() -> i32;
        fn thumb_height() -> i32;
        fn result_width() -> i32;
        fn result_height() -> i32;
        /// "*.png *.jpg …" for QFileDialog.
        fn image_patterns() -> String;

        fn files(self: &Backend) -> Vec<String>;
        fn count_text(self: &Backend) -> String;
        fn add_paths(self: &mut Backend, paths: Vec<String>);
        fn remove(self: &mut Backend, path: &str);
        fn clear(self: &mut Backend);
        fn settings(self: &Backend) -> UiSettings;
        fn set_settings(self: &mut Backend, s: &UiSettings);
        fn output(self: &Backend) -> String;
        fn set_output(self: &mut Backend, text: &str);
        fn output_suggestion(self: &Backend) -> String;
        fn switch_language(self: &mut Backend, code: &str);
        fn running(self: &Backend) -> bool;
        fn cancelling(self: &Backend) -> bool;
        fn start(self: &mut Backend) -> bool;
        fn cancel(self: &mut Backend);
        fn shutdown(self: &mut Backend);
        fn progress(self: &Backend) -> f64;
        fn status(self: &Backend) -> String;
        fn log(self: &Backend) -> String;
        fn written(self: &Backend) -> Vec<String>;
        fn saved_text(self: &Backend) -> String;
        /// Empty on success, else the error text.
        fn open_folder(self: &Backend) -> String;
        fn check_updates_on_start(self: &mut Backend);
        fn check_updates(self: &mut Backend);
        fn automatic_updates(self: &Backend) -> bool;
        fn set_automatic_updates(self: &mut Backend, on: bool);
        /// Text of the update bar; empty: no bar.
        fn update_text(self: &Backend) -> String;
        fn update_buttons(self: &Backend) -> Vec<UpdateBtn>;
        fn update_action(self: &mut Backend, id: u8);
        fn poll(self: &mut Backend) -> Vec<Msg>;
    }

    unsafe extern "C++" {
        include!("flatstitch-qt/cpp/window.h");

        /// Show the window and run the event loop; returns the exit code.
        fn run(backend: Box<Backend>, initial: Vec<String>) -> i32;
        /// Can a QApplication be created on this display?
        fn probe() -> bool;
        /// Thread-safe: ask the GUI thread to call `Backend::poll`.
        fn wake();
    }
}

use ffi::{Lang, Msg, UiSettings, UpdateBtn};

const ACTIONS: [UpdateAction; 4] = [
    UpdateAction::Install,
    UpdateAction::News,
    UpdateAction::Later,
    UpdateAction::Restart,
];

pub struct Backend {
    c: Controller,
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

fn tr(key: &str) -> String {
    flatstitch_i18n::tr(key, &[])
}

fn help_title() -> String {
    help::title()
}
fn github_url() -> String {
    help::GITHUB_URL.into()
}
fn issues_url() -> String {
    help::ISSUES_URL.into()
}

fn languages() -> Vec<Lang> {
    flatstitch_app::languages()
        .into_iter()
        .map(|(code, name)| Lang {
            code: code.into(),
            name: name.into(),
        })
        .collect()
}

fn current_language() -> String {
    flatstitch_i18n::current_language().into()
}

fn background_label(b: Background) -> String {
    match b {
        Background::Transparent => t!("gui.background.transparent"),
        Background::White => t!("gui.background.white"),
        Background::Black => t!("gui.background.black"),
    }
}

fn option_labels(which: u8) -> Vec<String> {
    match which {
        0 => DETECTORS.iter().map(|x| x.name().into()).collect(),
        1 => BACKGROUNDS.iter().map(|x| background_label(*x)).collect(),
        2 => COMPRESSIONS.iter().map(|x| x.name().into()).collect(),
        _ => INTERPOLATIONS.iter().map(|x| x.name().into()).collect(),
    }
}

fn cpu_count() -> i32 {
    flatstitch_app::settings::cpu_count() as i32
}
fn thumb_width() -> i32 {
    THUMB_SIZE.0 as i32
}
fn thumb_height() -> i32 {
    THUMB_SIZE.1 as i32
}
fn result_width() -> i32 {
    RESULT_SIZE.0 as i32
}
fn result_height() -> i32 {
    RESULT_SIZE.1 as i32
}

fn image_patterns() -> String {
    flatstitch_core::inputs::IMAGE_EXTS
        .iter()
        .flat_map(|e| [format!("*.{e}"), format!("*.{}", e.to_uppercase())])
        .collect::<Vec<_>>()
        .join(" ")
}

fn index_of<T: PartialEq>(list: &[T], v: &T) -> i32 {
    list.iter().position(|x| x == v).unwrap_or(0) as i32
}

fn pick<T: Copy>(list: &[T], i: i32) -> T {
    list[(i.max(0) as usize).min(list.len() - 1)]
}

fn msg(kind: u8) -> Msg {
    Msg {
        kind,
        path: String::new(),
        text: String::new(),
        body: String::new(),
        flag: false,
        info: false,
        width: 0,
        height: 0,
        rgb: Vec::new(),
    }
}

fn with_image(mut m: Msg, img: Rgb8) -> Msg {
    m.width = img.width as u32;
    m.height = img.height as u32;
    m.rgb = img.data;
    m
}

impl Backend {
    fn files(&self) -> Vec<String> {
        self.c.files.items().iter().map(|p| s(p)).collect()
    }
    fn count_text(&self) -> String {
        self.c.files.count_text()
    }
    fn add_paths(&mut self, paths: Vec<String>) {
        let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        self.c.add_paths(&paths);
    }
    fn remove(&mut self, path: &str) {
        self.c.remove(Path::new(path));
    }
    fn clear(&mut self) {
        self.c.clear();
    }
    fn settings(&self) -> UiSettings {
        let st = &self.c.settings;
        UiSettings {
            detector: index_of(&DETECTORS, &st.detector),
            background: index_of(&BACKGROUNDS, &st.background),
            bundle: st.bundle_adjustment,
            orient: st.auto_orient,
            downscale_auto: st.downscale_auto,
            downscale: st.downscale,
            min_inliers: st.min_inliers as i32,
            sharpen: st.sharpen_power,
            compression: index_of(&COMPRESSIONS, &st.compression),
            interpolation: index_of(&INTERPOLATIONS, &st.interpolation),
            jobs: st.jobs as i32,
        }
    }
    fn set_settings(&mut self, u: &UiSettings) {
        let st = &mut self.c.settings;
        st.detector = pick(&DETECTORS, u.detector);
        st.background = pick(&BACKGROUNDS, u.background);
        st.bundle_adjustment = u.bundle;
        st.auto_orient = u.orient;
        st.downscale_auto = u.downscale_auto;
        st.downscale = u.downscale;
        st.min_inliers = u.min_inliers.max(0) as usize;
        st.sharpen_power = u.sharpen;
        st.compression = pick(&COMPRESSIONS, u.compression);
        st.interpolation = pick(&INTERPOLATIONS, u.interpolation);
        st.jobs = u.jobs.max(1) as usize;
        self.c.save_settings();
    }
    fn output(&self) -> String {
        self.c.output().into()
    }
    fn set_output(&mut self, text: &str) {
        self.c.set_output(text);
    }
    fn output_suggestion(&self) -> String {
        s(&self.c.output_suggestion())
    }
    fn switch_language(&mut self, code: &str) {
        self.c.switch_language(code);
    }
    fn running(&self) -> bool {
        self.c.running()
    }
    fn cancelling(&self) -> bool {
        self.c.is_cancelling()
    }
    fn start(&mut self) -> bool {
        self.c.start()
    }
    fn cancel(&mut self) {
        self.c.cancel();
    }
    fn shutdown(&mut self) {
        self.c.shutdown();
    }
    fn progress(&self) -> f64 {
        self.c.progress as f64
    }
    fn status(&self) -> String {
        self.c.status.clone()
    }
    fn log(&self) -> String {
        self.c.log.clone()
    }
    fn written(&self) -> Vec<String> {
        self.c.written.iter().map(|p| s(p)).collect()
    }
    fn saved_text(&self) -> String {
        flatstitch_app::saved_text(&self.c.written)
    }
    fn open_folder(&self) -> String {
        match self.c.written.first() {
            Some(p) => match job::open_containing_folder(p) {
                Ok(()) => String::new(),
                Err(e) => e.to_string(),
            },
            None => String::new(),
        }
    }
    fn check_updates_on_start(&mut self) {
        self.c.check_updates_on_start();
    }
    fn check_updates(&mut self) {
        self.c.check_updates();
    }
    fn automatic_updates(&self) -> bool {
        self.c.automatic_updates()
    }
    fn set_automatic_updates(&mut self, on: bool) {
        self.c.set_automatic_updates(on);
    }
    fn update_text(&self) -> String {
        self.c.update_bar().map(|b| b.text).unwrap_or_default()
    }
    fn update_buttons(&self) -> Vec<UpdateBtn> {
        let buttons = self.c.update_bar().map(|b| b.buttons).unwrap_or_default();
        buttons
            .into_iter()
            .map(|b| UpdateBtn {
                id: index_of(&ACTIONS, &b.action) as u8,
                label: b.label,
                enabled: b.enabled,
            })
            .collect()
    }
    fn update_action(&mut self, id: u8) {
        self.c.update_action(pick(&ACTIONS, id.into()));
    }
    fn poll(&mut self) -> Vec<Msg> {
        self.c
            .poll()
            .into_iter()
            .map(|u| match u {
                Update::Thumb(p, img) => {
                    let mut m = msg(1);
                    m.path = s(&p);
                    with_image(m, img)
                }
                Update::Removed(p) => {
                    let mut m = msg(2);
                    m.path = s(&p);
                    m
                }
                Update::ResultPreview(r) => {
                    let mut m = msg(3);
                    m.flag = r.is_ok();
                    match r {
                        Ok(img) => with_image(m, img),
                        Err(_) => m,
                    }
                }
                Update::Log(line) => {
                    let mut m = msg(4);
                    m.text = line;
                    m
                }
                Update::Progress => msg(5),
                Update::Output => msg(6),
                Update::Finished { show_result } => {
                    let mut m = msg(7);
                    m.flag = show_result;
                    m
                }
                Update::Dialog(d) => {
                    let mut m = msg(8);
                    m.text = d.title;
                    m.body = d.body;
                    m.flag = d.kind == DialogKind::Error;
                    m.info = d.kind == DialogKind::Info;
                    m
                }
                Update::Close => msg(9),
            })
            .collect()
    }
}

pub fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--probe") {
        return if ffi::probe() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::from(1)
        };
    }
    let cfg = Config::load_default();
    flatstitch_app::init_language(&cfg);
    let initial: Vec<String> = flatstitch_app::paths_from_args(args)
        .iter()
        .map(|p| s(p))
        .collect();
    let backend = Box::new(Backend {
        c: Controller::new(cfg, ffi::wake),
    });
    match ffi::run(backend, initial) {
        0 => std::process::ExitCode::SUCCESS,
        _ => std::process::ExitCode::from(1),
    }
}
