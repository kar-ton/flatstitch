//! `flatstitch-ui`: the universal interface (egui), used on Windows and
//! as the Linux fallback when neither GTK nor Qt fits (TZ §4.3). All
//! behaviour lives in `flatstitch-app`; this file only draws it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

use eframe::egui::{self, RichText, TextureHandle, TextureOptions};
use flatstitch_app::settings::{
    cpu_count, BACKGROUNDS, COMPRESSIONS, DETECTORS, DOWNSCALE_RANGE, DOWNSCALE_STEP,
    INTERPOLATIONS, JOBS_RANGE, MIN_INLIERS_RANGE, SHARPEN_RANGE, SHARPEN_STEP,
};
use flatstitch_app::thumbs::{PreviewLoader, RESULT_SIZE, THUMB_SIZE};
use flatstitch_app::{job, Config, FileList, Job, JobEvent, Settings};
use flatstitch_core::preview::Rgb8;
use flatstitch_core::Background;
use flatstitch_i18n::t;

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    Log,
    Result,
}

enum Picked {
    Files(Vec<PathBuf>),
    Output(PathBuf),
}

struct Dialog {
    title: String,
    body: String,
}

struct FlatstitchUi {
    cfg: Config,
    settings: Settings,
    files: FileList,
    output: String,
    thumbs: HashMap<PathBuf, TextureHandle>,
    loader: PreviewLoader,
    job: Option<Job>,
    progress: f32,
    status: String,
    log: String,
    tab: Tab,
    written: Vec<PathBuf>,
    result_preview: Option<TextureHandle>,
    result_preview_failed: bool,
    dialogs: Vec<Dialog>,
    picker: Option<Receiver<Picked>>,
    /// Settings as last written to the config (G-8: saved on change).
    saved_settings: Settings,
    /// The output field holds a generated default name.
    output_is_auto: bool,
}

fn background_label(b: Background) -> String {
    match b {
        Background::Transparent => t!("gui.background.transparent"),
        Background::White => t!("gui.background.white"),
        Background::Black => t!("gui.background.black"),
    }
}

fn to_color_image(img: &Rgb8) -> egui::ColorImage {
    egui::ColorImage::from_rgb([img.width, img.height], &img.data)
}

/// Fonts with CJK glyphs, appended as fallbacks so that Chinese and
/// Japanese labels render. The first file found is used.
fn install_fallback_fonts(ctx: &egui::Context) {
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\YuGothM.ttc",
            r"C:\Windows\Fonts\meiryo.ttc",
            r"C:\Windows\Fonts\simsun.ttc",
        ]
    } else {
        &[
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/wqy-microhei/wqy-microhei.ttc",
        ]
    };
    let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "cjk".into(),
        std::sync::Arc::new(egui::FontData::from_owned(bytes)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(family).or_default().push("cjk".into());
    }
    ctx.set_fonts(fonts);
}

impl FlatstitchUi {
    fn new(cc: &eframe::CreationContext<'_>, cfg: Config, initial: Vec<PathBuf>) -> Self {
        install_fallback_fonts(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let mut ui = FlatstitchUi {
            settings: Settings::from_config(&cfg),
            saved_settings: Settings::from_config(&cfg),
            output_is_auto: false,
            cfg,
            files: FileList::default(),
            output: String::new(),
            thumbs: HashMap::new(),
            loader: PreviewLoader::new(move || ctx.request_repaint()),
            job: None,
            progress: 0.0,
            status: t!("gui.action.status_ready"),
            log: String::new(),
            tab: Tab::Log,
            written: Vec::new(),
            result_preview: None,
            result_preview_failed: false,
            dialogs: Vec::new(),
            picker: None,
        };
        ui.add_paths(&initial);
        ui
    }

    fn add_paths(&mut self, paths: &[PathBuf]) {
        let added = self.files.add_paths(paths);
        for p in &added {
            self.loader.request(p.clone(), THUMB_SIZE);
        }
        // As in v1.1.0: suggest the default name once files are added.
        if !added.is_empty() && self.output.trim().is_empty() {
            self.set_auto_output();
        }
    }

    /// Fill the output field with the next free default name (F-11).
    fn set_auto_output(&mut self) {
        let p = flatstitch_core::pipeline::default_output_path(self.files.items());
        self.output = p.display().to_string();
        self.output_is_auto = true;
    }

    fn running(&self) -> bool {
        self.job.is_some()
    }

    fn save_config(&mut self) {
        self.settings.write_to(&mut self.cfg);
        let _ = self.cfg.save_default();
        self.saved_settings = self.settings.clone();
    }

    fn pick_async(
        &mut self,
        ctx: &egui::Context,
        f: impl FnOnce() -> Option<Picked> + Send + 'static,
    ) {
        if self.picker.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            if let Some(p) = f() {
                let _ = tx.send(p);
            }
            ctx.request_repaint();
        });
        self.picker = Some(rx);
    }

    fn start(&mut self, ctx: &egui::Context) {
        if let Some((title, body)) = flatstitch_app::validate(&self.files) {
            self.dialogs.push(Dialog { title, body });
            return;
        }
        self.save_config();
        let inputs = self.files.items().to_vec();
        if self.output.trim().is_empty() {
            self.set_auto_output();
        }
        let output = flatstitch_app::resolve_output(&self.output, &inputs);
        self.log.clear();
        self.written.clear();
        self.result_preview = None;
        self.result_preview_failed = false;
        self.progress = 0.0;
        self.status = t!("gui.action.status_processing");
        self.tab = Tab::Log;
        let c = ctx.clone();
        self.job = Some(Job::start(inputs, output, &self.settings, move || {
            c.request_repaint()
        }));
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.picker {
            match rx.try_recv() {
                Ok(Picked::Files(v)) => {
                    self.picker = None;
                    self.add_paths(&v);
                }
                Ok(Picked::Output(p)) => {
                    self.picker = None;
                    self.output = p.display().to_string();
                    self.output_is_auto = false;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.picker = None,
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }

        let mut finished = None;
        if let Some(job) = &self.job {
            for ev in job.poll() {
                match ev {
                    JobEvent::Log { text, .. } => {
                        self.log.push_str(&text);
                        self.log.push('\n');
                    }
                    JobEvent::Progress { fraction, text } => {
                        self.progress = fraction;
                        if !job.is_cancelling() {
                            self.status = text;
                        }
                    }
                    JobEvent::Finished(o) => finished = Some(o),
                }
            }
        }
        if let Some(o) = finished {
            self.job = None;
            match o.result {
                Ok(paths) => {
                    // An automatic name now exists: move on to the next free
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
                    self.tab = Tab::Result;
                    if !o.warnings.is_empty() {
                        self.dialogs.push(Dialog {
                            title: t!("gui.dialog.warnings_title"),
                            body: o.warnings.join("\n\n"),
                        });
                    }
                }
                Err(_) if o.cancelled => {
                    self.progress = 0.0;
                    self.status = t!("gui.action.status_cancelled");
                }
                Err(e) => {
                    self.status = t!("gui.action.status_error");
                    self.log.push_str(&t!("cli.error.prefix", error = &e));
                    self.log.push('\n');
                    self.dialogs.push(Dialog {
                        title: t!("gui.dialog.stitch_failed_title"),
                        body: e,
                    });
                }
            }
        }
    }

    fn poll_previews(&mut self, ctx: &egui::Context) {
        for (path, r) in self.loader.poll() {
            let is_result = self.written.first() == Some(&path);
            match r {
                Ok(img) if is_result => {
                    self.result_preview = Some(ctx.load_texture(
                        "result",
                        to_color_image(&img),
                        TextureOptions::LINEAR,
                    ));
                }
                Ok(img) => {
                    let tex = ctx.load_texture(
                        path.display().to_string(),
                        to_color_image(&img),
                        TextureOptions::LINEAR,
                    );
                    self.thumbs.insert(path, tex);
                }
                Err(_) if is_result => self.result_preview_failed = true,
                Err(e) => {
                    // As in v1.1.0: unreadable files leave the list with a message.
                    self.files.remove(&path);
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    self.dialogs.push(Dialog {
                        title: t!("gui.dialog.read_error_title"),
                        body: format!("{name}: {e}"),
                    });
                }
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!self.running(), |ui| {
                if ui.button(t!("gui.toolbar.add_files")).clicked() {
                    let (title, filter) = (
                        t!("gui.dialog.add_files_title"),
                        t!("gui.dialog.filetype_images"),
                    );
                    self.pick_async(&ctx, move || {
                        rfd::FileDialog::new()
                            .set_title(title)
                            .add_filter(filter, &flatstitch_core::inputs::IMAGE_EXTS)
                            .add_filter(t!("gui.dialog.filetype_all"), &["*"])
                            .pick_files()
                            .map(Picked::Files)
                    });
                }
                if ui.button(t!("gui.toolbar.add_folder")).clicked() {
                    let title = t!("gui.dialog.add_folder_title");
                    self.pick_async(&ctx, move || {
                        rfd::FileDialog::new()
                            .set_title(title)
                            .pick_folder()
                            .map(|d| Picked::Files(vec![d]))
                    });
                }
                if ui.button(t!("gui.toolbar.clear_list")).clicked() {
                    self.files.clear();
                    self.thumbs.clear();
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(self.files.count_text());
            });
        });
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let current = flatstitch_i18n::current_language();
                let current_name = flatstitch_app::languages()
                    .into_iter()
                    .find(|l| l.0 == current)
                    .map(|l| l.1)
                    .unwrap_or(current);
                let mut chosen = None;
                egui::ComboBox::from_id_salt("lang")
                    .selected_text(current_name)
                    .show_ui(ui, |ui| {
                        for (code, name) in flatstitch_app::languages() {
                            if ui.selectable_label(code == current, name).clicked() {
                                chosen = Some(code);
                            }
                        }
                    });
                ui.label(t!("gui.settings.language_label"));
                if let Some(code) = chosen {
                    flatstitch_app::switch_language(&mut self.cfg, code);
                    if !self.running() {
                        self.status = t!("gui.action.status_ready");
                    }
                }
            });
        });
    }

    fn file_list(&mut self, ui: &mut egui::Ui) {
        let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let frame = egui::Frame::group(ui.style()).stroke(if hovering {
            egui::Stroke::new(2.0, ui.visuals().selection.bg_fill)
        } else {
            ui.visuals().widgets.noninteractive.bg_stroke
        });
        ui.label(RichText::new(t!("gui.body.scans_label")).strong());
        frame.show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            egui::ScrollArea::vertical()
                .id_salt("files")
                .min_scrolled_height(150.0)
                .max_height(ui.available_height().max(150.0) * 0.45)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if self.files.is_empty() {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| ui.label(t!("gui.body.drop_hint_with_dnd")));
                        ui.add_space(40.0);
                        return;
                    }
                    let mut remove = None;
                    for p in self.files.items() {
                        ui.horizontal(|ui| {
                            let size = egui::vec2(THUMB_SIZE.0 as f32, THUMB_SIZE.1 as f32);
                            match self.thumbs.get(p) {
                                Some(tex) => {
                                    ui.add_sized(size, egui::Image::new(tex).max_size(size));
                                }
                                None => {
                                    ui.add_sized(size, egui::Spinner::new());
                                }
                            }
                            ui.label(
                                p.file_name()
                                    .map(|n| n.to_string_lossy())
                                    .unwrap_or_default(),
                            )
                            .on_hover_text(p.display().to_string());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let b = ui.add_enabled(!self.running(), egui::Button::new("×"));
                                    if b.on_hover_text(t!("gui.list.remove_tooltip")).clicked() {
                                        remove = Some(p.clone());
                                    }
                                },
                            );
                        });
                        ui.separator();
                    }
                    if let Some(p) = remove {
                        self.files.remove(&p);
                        self.thumbs.remove(&p);
                    }
                });
        });
    }

    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.settings;
        ui.horizontal(|ui| {
            ui.label(t!("gui.settings.detector_label"));
            egui::ComboBox::from_id_salt("detector")
                .selected_text(s.detector.name())
                .show_ui(ui, |ui| {
                    for d in DETECTORS {
                        ui.selectable_value(&mut s.detector, d, d.name());
                    }
                });
            ui.label(t!("gui.settings.background_label"));
            egui::ComboBox::from_id_salt("background")
                .selected_text(background_label(s.background))
                .show_ui(ui, |ui| {
                    for b in BACKGROUNDS {
                        ui.selectable_value(&mut s.background, b, background_label(b));
                    }
                });
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut s.bundle_adjustment, t!("gui.settings.bundle_checkbox"));
            ui.checkbox(&mut s.auto_orient, t!("gui.settings.auto_orient_checkbox"));
        });
        egui::CollapsingHeader::new(t!("gui.settings.advanced_toggle"))
            .id_salt("advanced")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(t!("gui.advanced.downscale_label"));
                    ui.add(
                        egui::DragValue::new(&mut s.downscale)
                            .range(DOWNSCALE_RANGE)
                            .speed(DOWNSCALE_STEP)
                            .fixed_decimals(1),
                    );
                    ui.label(t!("gui.advanced.min_inliers_label"));
                    ui.add(egui::DragValue::new(&mut s.min_inliers).range(MIN_INLIERS_RANGE));
                    ui.label(t!("gui.advanced.sharpen_label"));
                    ui.add(
                        egui::DragValue::new(&mut s.sharpen_power)
                            .range(SHARPEN_RANGE)
                            .speed(SHARPEN_STEP * 0.2)
                            .fixed_decimals(1),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label(t!("gui.advanced.compression_label"));
                    egui::ComboBox::from_id_salt("compression")
                        .selected_text(s.compression.name())
                        .show_ui(ui, |ui| {
                            for c in COMPRESSIONS {
                                ui.selectable_value(&mut s.compression, c, c.name());
                            }
                        });
                    ui.label(t!("gui.advanced.interpolation_label"));
                    egui::ComboBox::from_id_salt("interpolation")
                        .selected_text(s.interpolation.name())
                        .show_ui(ui, |ui| {
                            for i in INTERPOLATIONS {
                                ui.selectable_value(&mut s.interpolation, i, i.name());
                            }
                        });
                    ui.label(t!("gui.advanced.jobs_label"));
                    ui.add(egui::DragValue::new(&mut s.jobs).range(JOBS_RANGE))
                        .on_hover_text(format!("1 … {}", cpu_count()));
                });
            });
    }

    fn output_and_actions(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.label(t!("gui.output.label"));
            let browse = t!("gui.output.browse_button");
            let w = ui.available_width() - ui.spacing().interact_size.x - 60.0;
            let edit = ui.add_enabled(
                !self.running(),
                egui::TextEdit::singleline(&mut self.output).desired_width(w.max(100.0)),
            );
            if edit.changed() {
                self.output_is_auto = false;
            }
            if ui
                .add_enabled(!self.running(), egui::Button::new(browse))
                .clicked()
            {
                let title = t!("gui.dialog.save_as_title");
                let start = flatstitch_app::resolve_output(&self.output, self.files.items());
                self.pick_async(&ctx, move || {
                    let mut d = rfd::FileDialog::new()
                        .set_title(title)
                        .add_filter("TIFF", &["tiff", "tif"]);
                    if let Some(dir) = start.parent() {
                        d = d.set_directory(dir);
                    }
                    if let Some(name) = start.file_name() {
                        d = d.set_file_name(name.to_string_lossy());
                    }
                    d.save_file().map(Picked::Output)
                });
            }
        });
        ui.horizontal(|ui| {
            if self.running() {
                let cancelling = self.job.as_ref().is_some_and(Job::is_cancelling);
                if ui
                    .add_enabled(
                        !cancelling,
                        egui::Button::new(t!("gui.action.cancel_button")),
                    )
                    .clicked()
                {
                    if let Some(j) = &self.job {
                        j.cancel();
                    }
                    self.status = t!("gui.action.status_cancelling");
                }
            } else {
                let stitch =
                    egui::Button::new(RichText::new(t!("gui.action.stitch_button")).strong())
                        .fill(ui.visuals().selection.bg_fill);
                if ui.add(stitch).clicked() {
                    self.start(&ctx);
                }
            }
            let status_w = 220.0;
            ui.add(
                egui::ProgressBar::new(self.progress)
                    .desired_width((ui.available_width() - status_w).max(80.0))
                    .animate(self.running()),
            );
            ui.label(&self.status);
        });
    }

    fn tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.tab, Tab::Log, t!("gui.notebook.log_tab"));
            ui.selectable_value(&mut self.tab, Tab::Result, t!("gui.notebook.result_tab"));
        });
        ui.separator();
        match self.tab {
            Tab::Log => {
                egui::ScrollArea::vertical()
                    .id_salt("log")
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut text = self.log.as_str();
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });
            }
            Tab::Result => {
                egui::ScrollArea::vertical()
                    .id_salt("result")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.written.is_empty() {
                            ui.label(t!("gui.result.placeholder"));
                            return;
                        }
                        ui.label(flatstitch_app::saved_text(&self.written));
                        if ui.button(t!("gui.result.open_folder_button")).clicked() {
                            if let Err(e) = job::open_containing_folder(&self.written[0]) {
                                self.dialogs.push(Dialog {
                                    title: t!("gui.dialog.result_folder_title"),
                                    body: e.to_string(),
                                });
                            }
                        }
                        ui.add_space(8.0);
                        if let Some(tex) = &self.result_preview {
                            // Alpha was composited over white by the preview renderer.
                            ui.add(egui::Image::new(tex));
                        } else if self.result_preview_failed {
                            ui.label(t!("gui.result.preview_failed"));
                        } else {
                            ui.spinner();
                        }
                    });
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialogs.first() else {
            return;
        };
        let mut close = false;
        egui::Modal::new(egui::Id::unique("flatstitch-dialog")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading(&d.title);
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    ui.label(&d.body);
                });
            ui.add_space(6.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("OK").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        });
        if close {
            self.dialogs.remove(0);
        }
    }
}

impl eframe::App for FlatstitchUi {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll();
        self.poll_previews(&ctx);

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() && !self.running() {
            self.add_paths(&dropped);
        }

        ctx.send_viewport_cmd(egui::ViewportCommand::Title(t!("gui.window_title")));
        egui::CentralPanel::default().show(ui, |ui| {
            self.toolbar(ui);
            self.file_list(ui);
            ui.add_space(4.0);
            self.settings_ui(ui);
            ui.add_space(4.0);
            self.output_and_actions(ui);
            ui.add_space(4.0);
            self.tabs(ui);
        });
        self.dialogs(&ctx);
        // Save on change, but not on every frame of a drag.
        if self.settings != self.saved_settings && !ctx.input(|i| i.pointer.any_down()) {
            self.save_config();
        }
        if self.picker.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(j) = &self.job {
            j.cancel();
        }
        self.save_config();
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--probe") {
        // Nothing to load beyond this binary; the launcher only asks
        // whether it starts.
        return std::process::ExitCode::SUCCESS;
    }
    let cfg = Config::load_default();
    flatstitch_app::init_language(&cfg);
    let initial = flatstitch_app::paths_from_args(args);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(t!("gui.window_title"))
            .with_app_id("flatstitch")
            .with_inner_size([1080.0, 820.0])
            .with_min_inner_size([720.0, 560.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    match eframe::run_native(
        "flatstitch",
        options,
        Box::new(move |cc| Ok(Box::new(FlatstitchUi::new(cc, cfg, initial)))),
    ) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("flatstitch-ui: {e}");
            std::process::ExitCode::from(1)
        }
    }
}
