use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use flatstitch_app::settings::{
    cpu_count, BACKGROUNDS, COMPRESSIONS, DETECTORS, DOWNSCALE_RANGE, DOWNSCALE_STEP,
    INTERPOLATIONS, JOBS_RANGE, MIN_INLIERS_RANGE, SHARPEN_RANGE, SHARPEN_STEP,
};
use flatstitch_app::thumbs::THUMB_SIZE;
use flatstitch_app::{help, job, Config, Controller, Dialog, DialogKind, Update, UpdateBar};
use flatstitch_core::preview::Rgb8;
use flatstitch_core::Background;
use flatstitch_i18n::t;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};

const APP_ID: &str = "org.flatstitch.gtk";

fn background_label(b: Background) -> String {
    match b {
        Background::Transparent => t!("gui.background.transparent"),
        Background::White => t!("gui.background.white"),
        Background::Black => t!("gui.background.black"),
    }
}

fn texture(img: &Rgb8) -> gdk::Texture {
    let bytes = glib::Bytes::from(&img.data[..]);
    gdk::MemoryTexture::new(
        img.width as i32,
        img.height as i32,
        gdk::MemoryFormat::R8g8b8,
        &bytes,
        img.width * 3,
    )
    .upcast()
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Widgets that change after construction. Rebuilt on language switch.
struct Widgets {
    update_box: gtk::Box,
    /// What `update_box` shows now.
    update_shown: RefCell<Option<UpdateBar>>,
    toolbar: Vec<gtk::Widget>,
    count_label: gtk::Label,
    listbox: gtk::ListBox,
    empty_row: gtk::ListBoxRow,
    rows: HashMap<PathBuf, (gtk::ListBoxRow, gtk::Picture)>,
    settings_box: gtk::Box,
    output_entry: gtk::Entry,
    stitch_btn: gtk::Button,
    progress: gtk::ProgressBar,
    status_label: gtk::Label,
    log_view: gtk::TextView,
    notebook: gtk::Notebook,
    result_label: gtk::Label,
    open_btn: gtk::Button,
    result_picture: gtk::Picture,
    result_placeholder: gtk::Label,
    advanced: gtk::Expander,
}

struct State {
    c: Controller,
    window: gtk::ApplicationWindow,
    w: Option<Widgets>,
    thumbs: HashMap<PathBuf, gdk::Texture>,
    result: Option<Result<gdk::Texture, ()>>,
    /// The open file chooser, kept alive until it answers.
    native: Option<gtk::FileChooserNative>,
}

type Shared = Rc<RefCell<State>>;

/// Run `f` on the state unless it is already borrowed: that happens when
/// our own code sets a widget and GTK emits its "changed" signal.
fn with_state(s: &Shared, f: impl FnOnce(&mut State)) {
    if let Ok(mut st) = s.try_borrow_mut() {
        f(&mut st);
    }
}

fn hbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}

fn dropdown(items: &[String], selected: usize) -> gtk::DropDown {
    let refs: Vec<&str> = items.iter().map(String::as_str).collect();
    let d = gtk::DropDown::from_strings(&refs);
    d.set_selected(selected as u32);
    d
}

fn spin(range: (f64, f64), step: f64, digits: u32, value: f64) -> gtk::SpinButton {
    let s = gtk::SpinButton::with_range(range.0, range.1, step);
    s.set_digits(digits);
    s.set_value(value);
    s
}

fn build(state: &Shared) {
    let st = state.borrow();
    let window = st.window.clone();
    let c = &st.c;
    window.set_title(Some(&t!("gui.window_title")));

    let root = gtk::Box::new(gtk::Orientation::Vertical, 6);
    for m in [
        gtk::Widget::set_margin_top,
        gtk::Widget::set_margin_bottom,
        gtk::Widget::set_margin_start,
        gtk::Widget::set_margin_end,
    ] {
        m(root.upcast_ref(), 10);
    }

    let update_box = hbox(6);
    update_box.set_visible(false);
    root.append(&update_box);

    // Toolbar.
    let bar = hbox(6);
    let add_files = gtk::Button::with_label(&t!("gui.toolbar.add_files"));
    let add_folder = gtk::Button::with_label(&t!("gui.toolbar.add_folder"));
    let clear = gtk::Button::with_label(&t!("gui.toolbar.clear_list"));
    let count_label = gtk::Label::new(Some(&c.files.count_text()));
    count_label.set_hexpand(true);
    count_label.set_halign(gtk::Align::End);
    bar.append(&add_files);
    bar.append(&add_folder);
    bar.append(&clear);
    bar.append(&count_label);
    let help_btn = gtk::Button::with_label(&t!("gui.help.button"));
    bar.append(&help_btn);
    root.append(&bar);
    {
        let s = state.clone();
        add_files.connect_clicked(move |_| pick_files(&s));
        let s = state.clone();
        help_btn.connect_clicked(move |_| show_help(&s));
        let s = state.clone();
        add_folder.connect_clicked(move |_| pick_folder(&s));
        let s = state.clone();
        clear.connect_clicked(move |_| {
            with_state(&s, |st| {
                st.c.clear();
                st.thumbs.clear();
            });
            sync_rows(&s);
        });
    }

    // Language row.
    let lang_row = hbox(6);
    let langs = flatstitch_app::languages();
    let current = flatstitch_i18n::current_language();
    let names: Vec<String> = langs.iter().map(|l| l.1.to_owned()).collect();
    let lang = dropdown(
        &names,
        langs.iter().position(|l| l.0 == current).unwrap_or(0),
    );
    let lang_label = gtk::Label::new(Some(&t!("gui.settings.language_label")));
    lang_label.set_hexpand(true);
    lang_label.set_halign(gtk::Align::End);
    lang_row.append(&lang_label);
    lang_row.append(&lang);
    root.append(&lang_row);
    {
        let s = state.clone();
        lang.connect_selected_notify(move |d| {
            let code = langs[d.selected() as usize].0;
            if code == flatstitch_i18n::current_language() {
                return;
            }
            // Rebuild after the signal handler returns: the dropdown is
            // still in use until then.
            let s = s.clone();
            glib::idle_add_local_once(move || {
                s.borrow_mut().c.switch_language(code);
                build(&s);
            });
        });
    }

    // File list.
    let frame = gtk::Frame::new(Some(&t!("gui.body.scans_label")));
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_min_content_height(150);
    scroller.set_vexpand(true);
    let listbox = gtk::ListBox::new();
    listbox.set_selection_mode(gtk::SelectionMode::None);
    let empty_row = gtk::ListBoxRow::new();
    empty_row.set_activatable(false);
    let empty_label = gtk::Label::new(Some(&t!("gui.body.drop_hint_with_dnd")));
    empty_label.set_justify(gtk::Justification::Center);
    empty_label.set_margin_top(40);
    empty_label.set_margin_bottom(40);
    empty_row.set_child(Some(&empty_label));
    listbox.append(&empty_row);
    scroller.set_child(Some(&listbox));
    frame.set_child(Some(&scroller));
    root.append(&frame);
    {
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let s = state.clone();
        drop.connect_drop(move |_, value, _, _| {
            let Ok(list) = value.get::<gdk::FileList>() else {
                return false;
            };
            let paths: Vec<PathBuf> = list.files().iter().filter_map(|f| f.path()).collect();
            add_paths(&s, &paths);
            true
        });
        frame.add_controller(drop);
    }

    // Basic settings.
    let settings_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
    let set = &c.settings;
    let row1 = hbox(10);
    let det_names: Vec<String> = DETECTORS.iter().map(|d| d.name().to_owned()).collect();
    let det = dropdown(
        &det_names,
        DETECTORS
            .iter()
            .position(|d| *d == set.detector)
            .unwrap_or(0),
    );
    let bg_names: Vec<String> = BACKGROUNDS.iter().map(|b| background_label(*b)).collect();
    let bg = dropdown(
        &bg_names,
        BACKGROUNDS
            .iter()
            .position(|b| *b == set.background)
            .unwrap_or(0),
    );
    row1.append(&gtk::Label::new(Some(&t!("gui.settings.detector_label"))));
    row1.append(&det);
    row1.append(&gtk::Label::new(Some(&t!("gui.settings.background_label"))));
    row1.append(&bg);
    let row2 = hbox(10);
    let bundle = gtk::CheckButton::with_label(&t!("gui.settings.bundle_checkbox"));
    bundle.set_active(set.bundle_adjustment);
    let orient = gtk::CheckButton::with_label(&t!("gui.settings.auto_orient_checkbox"));
    orient.set_active(set.auto_orient);
    row2.append(&bundle);
    row2.append(&orient);
    settings_box.append(&row1);
    settings_box.append(&row2);

    // Advanced settings.
    let advanced = gtk::Expander::new(Some(&t!("gui.settings.advanced_toggle")));
    let adv = gtk::Box::new(gtk::Orientation::Vertical, 6);
    adv.set_margin_top(6);
    let a1 = hbox(10);
    let downscale = spin(
        (*DOWNSCALE_RANGE.start(), *DOWNSCALE_RANGE.end()),
        DOWNSCALE_STEP,
        1,
        set.downscale,
    );
    let inliers = spin(
        (
            *MIN_INLIERS_RANGE.start() as f64,
            *MIN_INLIERS_RANGE.end() as f64,
        ),
        1.0,
        0,
        set.min_inliers as f64,
    );
    let sharpen = spin(
        (*SHARPEN_RANGE.start(), *SHARPEN_RANGE.end()),
        SHARPEN_STEP,
        1,
        set.sharpen_power,
    );
    let downscale_auto = gtk::CheckButton::with_label(&t!("gui.advanced.downscale_auto"));
    downscale_auto.set_active(set.downscale_auto);
    downscale.set_sensitive(!set.downscale_auto);
    {
        let spin = downscale.clone();
        downscale_auto.connect_toggled(move |b| spin.set_sensitive(!b.is_active()));
    }
    a1.append(&gtk::Label::new(Some(&t!("gui.advanced.downscale_label"))));
    a1.append(&downscale_auto);
    a1.append(&downscale);
    a1.append(&gtk::Label::new(Some(&t!(
        "gui.advanced.min_inliers_label"
    ))));
    a1.append(&inliers);
    a1.append(&gtk::Label::new(Some(&t!("gui.advanced.sharpen_label"))));
    a1.append(&sharpen);
    let a2 = hbox(10);
    let comp_names: Vec<String> = COMPRESSIONS.iter().map(|x| x.name().to_owned()).collect();
    let comp = dropdown(
        &comp_names,
        COMPRESSIONS
            .iter()
            .position(|x| *x == set.compression)
            .unwrap_or(0),
    );
    let interp_names: Vec<String> = INTERPOLATIONS.iter().map(|x| x.name().to_owned()).collect();
    let interp = dropdown(
        &interp_names,
        INTERPOLATIONS
            .iter()
            .position(|x| *x == set.interpolation)
            .unwrap_or(0),
    );
    let jobs = spin(
        (*JOBS_RANGE.start() as f64, *JOBS_RANGE.end() as f64),
        1.0,
        0,
        set.jobs as f64,
    );
    jobs.set_tooltip_text(Some(&format!("1 … {}", cpu_count())));
    a2.append(&gtk::Label::new(Some(&t!(
        "gui.advanced.compression_label"
    ))));
    a2.append(&comp);
    a2.append(&gtk::Label::new(Some(&t!(
        "gui.advanced.interpolation_label"
    ))));
    a2.append(&interp);
    a2.append(&gtk::Label::new(Some(&t!("gui.advanced.jobs_label"))));
    a2.append(&jobs);
    adv.append(&a1);
    adv.append(&a2);
    advanced.set_child(Some(&adv));
    let was_expanded = st.w.as_ref().is_some_and(|w| w.advanced.is_expanded());
    advanced.set_expanded(was_expanded);
    settings_box.append(&advanced);
    root.append(&settings_box);

    // Every settings widget writes straight into the controller.
    macro_rules! on_change {
        ($w:expr, $sig:ident, |$st:ident, $v:ident| $body:expr) => {{
            let s = state.clone();
            $w.$sig(move |$v| {
                with_state(&s, |$st| {
                    $body;
                    $st.c.save_settings();
                })
            });
        }};
    }
    on_change!(det, connect_selected_notify, |st, d| st
        .c
        .settings
        .detector =
        DETECTORS[d.selected() as usize]);
    on_change!(bg, connect_selected_notify, |st, d| st
        .c
        .settings
        .background =
        BACKGROUNDS[d.selected() as usize]);
    on_change!(bundle, connect_toggled, |st, b| st
        .c
        .settings
        .bundle_adjustment =
        b.is_active());
    on_change!(orient, connect_toggled, |st, b| st.c.settings.auto_orient =
        b.is_active());
    on_change!(downscale_auto, connect_toggled, |st, b| st
        .c
        .settings
        .downscale_auto =
        b.is_active());
    on_change!(downscale, connect_value_changed, |st, b| st
        .c
        .settings
        .downscale =
        b.value());
    on_change!(inliers, connect_value_changed, |st, b| st
        .c
        .settings
        .min_inliers =
        b.value_as_int() as usize);
    on_change!(sharpen, connect_value_changed, |st, b| st
        .c
        .settings
        .sharpen_power =
        b.value());
    on_change!(comp, connect_selected_notify, |st, d| st
        .c
        .settings
        .compression =
        COMPRESSIONS[d.selected() as usize]);
    on_change!(interp, connect_selected_notify, |st, d| st
        .c
        .settings
        .interpolation =
        INTERPOLATIONS[d.selected() as usize]);
    on_change!(jobs, connect_value_changed, |st, b| st.c.settings.jobs =
        b.value_as_int() as usize);

    // Output row.
    let out_row = hbox(6);
    let output_entry = gtk::Entry::new();
    output_entry.set_text(c.output());
    output_entry.set_hexpand(true);
    let browse = gtk::Button::with_label(&t!("gui.output.browse_button"));
    out_row.append(&gtk::Label::new(Some(&t!("gui.output.label"))));
    out_row.append(&output_entry);
    out_row.append(&browse);
    root.append(&out_row);
    {
        let s = state.clone();
        output_entry.connect_changed(move |e| with_state(&s, |st| st.c.set_output(&e.text())));
        let s = state.clone();
        browse.connect_clicked(move |_| pick_output(&s));
    }

    // Action row.
    let act = hbox(10);
    let stitch_btn = gtk::Button::with_label(&t!("gui.action.stitch_button"));
    let progress = gtk::ProgressBar::new();
    progress.set_hexpand(true);
    progress.set_valign(gtk::Align::Center);
    let status_label = gtk::Label::new(None);
    act.append(&stitch_btn);
    act.append(&progress);
    act.append(&status_label);
    root.append(&act);
    {
        let s = state.clone();
        stitch_btn.connect_clicked(move |_| {
            let started = {
                let mut st = s.borrow_mut();
                if st.c.running() {
                    st.c.cancel();
                    false
                } else {
                    let ok = st.c.start();
                    if ok {
                        st.result = None;
                    }
                    ok
                }
            };
            if started {
                let st = s.borrow();
                if let Some(w) = &st.w {
                    w.log_view.buffer().set_text("");
                    w.notebook.set_current_page(Some(0));
                }
            }
            on_poll(&s);
            sync_controls(&s);
        });
    }

    // Log / Result.
    let notebook = gtk::Notebook::new();
    notebook.set_vexpand(true);
    let log_scroller = gtk::ScrolledWindow::new();
    log_scroller.set_min_content_height(200);
    let log_view = gtk::TextView::new();
    log_view.set_editable(false);
    log_view.set_monospace(true);
    log_view.buffer().set_text(&c.log);
    log_scroller.set_child(Some(&log_view));
    notebook.append_page(
        &log_scroller,
        Some(&gtk::Label::new(Some(&t!("gui.notebook.log_tab")))),
    );
    let result_scroller = gtk::ScrolledWindow::new();
    let result_box = gtk::Box::new(gtk::Orientation::Vertical, 8);
    result_box.set_margin_top(10);
    result_box.set_margin_start(10);
    let result_label = gtk::Label::new(None);
    result_label.set_xalign(0.0);
    result_label.set_wrap(true);
    result_label.set_selectable(true);
    let open_btn = gtk::Button::with_label(&t!("gui.result.open_folder_button"));
    open_btn.set_halign(gtk::Align::Start);
    let result_placeholder = gtk::Label::new(None);
    result_placeholder.set_xalign(0.0);
    let result_picture = gtk::Picture::new();
    result_picture.set_halign(gtk::Align::Start);
    result_picture.set_can_shrink(false);
    result_box.append(&result_label);
    result_box.append(&open_btn);
    result_box.append(&result_placeholder);
    result_box.append(&result_picture);
    result_scroller.set_child(Some(&result_box));
    notebook.append_page(
        &result_scroller,
        Some(&gtk::Label::new(Some(&t!("gui.notebook.result_tab")))),
    );
    root.append(&notebook);
    {
        let s = state.clone();
        open_btn.connect_clicked(move |_| {
            let first = s.borrow().c.written.first().cloned();
            if let Some(p) = first {
                if let Err(e) = job::open_containing_folder(&p) {
                    let d = Dialog {
                        title: t!("gui.dialog.result_folder_title"),
                        body: e.to_string(),
                        kind: DialogKind::Error,
                    };
                    show_dialog(&s.borrow().window, &d);
                }
            }
        });
    }

    let prev_page = st.w.as_ref().and_then(|w| w.notebook.current_page());
    drop(st);
    window.set_child(Some(&root));
    if let Some(p) = prev_page {
        notebook.set_current_page(Some(p));
    }

    state.borrow_mut().w = Some(Widgets {
        update_box,
        update_shown: RefCell::new(None),
        toolbar: vec![
            add_files.upcast(),
            add_folder.upcast(),
            clear.upcast(),
            browse.upcast(),
            lang.upcast(),
        ],
        count_label,
        listbox,
        empty_row,
        rows: HashMap::new(),
        settings_box,
        output_entry,
        stitch_btn,
        progress,
        status_label,
        log_view,
        notebook,
        result_label,
        open_btn,
        result_picture,
        result_placeholder,
        advanced,
    });
    sync_rows(state);
    sync_controls(state);
    sync_result(state);
}

/// Make the list rows match `files`, keeping existing rows.
fn sync_rows(state: &Shared) {
    let mut st = state.borrow_mut();
    let State { c, w, thumbs, .. } = &mut *st;
    let Some(w) = w.as_mut() else { return };
    let items = c.files.items().to_vec();
    w.rows.retain(|p, (row, _)| {
        let keep = items.contains(p);
        if !keep {
            w.listbox.remove(row);
        }
        keep
    });
    for p in &items {
        if w.rows.contains_key(p) {
            continue;
        }
        let row = gtk::ListBoxRow::new();
        row.set_activatable(false);
        let h = hbox(10);
        for m in [gtk::Widget::set_margin_top, gtk::Widget::set_margin_bottom] {
            m(h.upcast_ref(), 6);
        }
        h.set_margin_start(6);
        h.set_margin_end(6);
        let pic = gtk::Picture::new();
        pic.set_size_request(THUMB_SIZE.0 as i32, THUMB_SIZE.1 as i32);
        pic.set_keep_aspect_ratio(true);
        if let Some(tex) = thumbs.get(p) {
            pic.set_paintable(Some(tex));
        }
        let name = gtk::Label::new(Some(&file_name(p)));
        name.set_tooltip_text(Some(&p.display().to_string()));
        name.set_hexpand(true);
        name.set_xalign(0.0);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        let rm = gtk::Button::from_icon_name("user-trash-symbolic");
        rm.set_tooltip_text(Some(&t!("gui.list.remove_tooltip")));
        rm.set_valign(gtk::Align::Center);
        rm.add_css_class("flat");
        {
            let s = state.clone();
            let p = p.clone();
            rm.connect_clicked(move |_| {
                // Deferred: the row (and this button) is destroyed below.
                let (s, p) = (s.clone(), p.clone());
                glib::idle_add_local_once(move || {
                    {
                        let mut st = s.borrow_mut();
                        st.c.remove(&p);
                        st.thumbs.remove(&p);
                    }
                    sync_rows(&s);
                });
            });
        }
        h.append(&pic);
        h.append(&name);
        h.append(&rm);
        row.set_child(Some(&h));
        w.listbox.append(&row);
        w.rows.insert(p.clone(), (row, pic));
    }
    w.empty_row.set_visible(items.is_empty());
    w.count_label.set_text(&c.files.count_text());
}

/// The line about a new version, above the toolbar.
fn sync_update_bar(state: &Shared, w: &Widgets, bar: Option<UpdateBar>) {
    if *w.update_shown.borrow() == bar {
        return;
    }
    while let Some(child) = w.update_box.first_child() {
        w.update_box.remove(&child);
    }
    w.update_box.set_visible(bar.is_some());
    if let Some(bar) = &bar {
        let text = gtk::Label::new(Some(&bar.text));
        text.set_hexpand(true);
        text.set_xalign(0.0);
        text.set_wrap(true);
        text.add_css_class("heading");
        w.update_box.append(&text);
        for b in &bar.buttons {
            let button = gtk::Button::with_label(&b.label);
            button.set_sensitive(b.enabled);
            let (s, action) = (state.clone(), b.action);
            // The answer comes through `on_poll`, which replaces this button.
            button.connect_clicked(move |_| with_state(&s, |st| st.c.update_action(action)));
            w.update_box.append(&button);
        }
    }
    w.update_shown.replace(bar);
}

/// Sensitivity, button label, progress and status from the controller.
fn sync_controls(state: &Shared) {
    let st = state.borrow();
    let Some(w) = &st.w else { return };
    let running = st.c.running();
    sync_update_bar(state, w, st.c.update_bar());
    for x in &w.toolbar {
        x.set_sensitive(!running);
    }
    w.settings_box.set_sensitive(!running);
    w.output_entry.set_sensitive(!running);
    for (row, _) in w.rows.values() {
        row.set_sensitive(!running);
    }
    if running {
        w.stitch_btn.set_label(&t!("gui.action.cancel_button"));
        w.stitch_btn.remove_css_class("suggested-action");
        w.stitch_btn.set_sensitive(!st.c.is_cancelling());
    } else {
        w.stitch_btn.set_label(&t!("gui.action.stitch_button"));
        w.stitch_btn.add_css_class("suggested-action");
        w.stitch_btn.set_sensitive(true);
    }
    w.progress.set_fraction(st.c.progress as f64);
    w.status_label.set_text(&st.c.status);
    if w.output_entry.text() != st.c.output() {
        w.output_entry.set_text(st.c.output());
    }
}

fn sync_result(state: &Shared) {
    let st = state.borrow();
    let Some(w) = &st.w else { return };
    let has = !st.c.written.is_empty();
    w.result_label.set_visible(has);
    w.open_btn.set_visible(has);
    if has {
        w.result_label
            .set_text(&flatstitch_app::saved_text(&st.c.written));
    }
    match (&st.result, has) {
        (Some(Ok(tex)), true) => {
            w.result_picture.set_paintable(Some(tex));
            w.result_picture.set_visible(true);
            w.result_placeholder.set_visible(false);
        }
        (other, _) => {
            w.result_picture.set_visible(false);
            w.result_placeholder.set_visible(!has || other.is_some());
            w.result_placeholder.set_text(&if has {
                t!("gui.result.preview_failed")
            } else {
                t!("gui.result.placeholder")
            });
        }
    }
}

fn show_dialog(window: &gtk::ApplicationWindow, d: &Dialog) {
    // MessageDialog / FileChooserNative are deprecated since GTK 4.10, but
    // their replacements do not exist on the GTK 4.6 of Ubuntu 22.04.
    let kind = match d.kind {
        DialogKind::Error => gtk::MessageType::Error,
        DialogKind::Warning => gtk::MessageType::Warning,
        DialogKind::Info => gtk::MessageType::Info,
    };
    let dlg = gtk::MessageDialog::builder()
        .transient_for(window)
        .modal(true)
        .message_type(kind)
        .buttons(gtk::ButtonsType::Ok)
        .text(&d.title)
        .secondary_text(&d.body)
        .build();
    dlg.connect_response(|dlg, _| dlg.destroy());
    dlg.present();
}

fn show_help(state: &Shared) {
    let window = state.borrow().window.clone();
    let dlg = gtk::MessageDialog::builder()
        .transient_for(&window)
        .modal(true)
        .message_type(gtk::MessageType::Other)
        .buttons(gtk::ButtonsType::Ok)
        .text(help::title())
        .build();
    let body = gtk::Label::new(Some(&t!("gui.help.body")));
    body.set_wrap(true);
    body.set_max_width_chars(80);
    body.set_xalign(0.0);
    body.set_selectable(true);
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroller.set_propagate_natural_height(true);
    scroller.set_max_content_height(420);
    scroller.set_child(Some(&body));
    let links = hbox(6);
    for (label, url) in [
        (t!("gui.help.github"), help::GITHUB_URL),
        (t!("gui.help.report_bug"), help::ISSUES_URL),
    ] {
        links.append(&gtk::LinkButton::with_label(url, &label));
    }
    if let Ok(area) = dlg.message_area().downcast::<gtk::Box>() {
        area.append(&scroller);
        area.append(&links);
        let updates = hbox(6);
        let check = gtk::Button::with_label(&t!("gui.update.check_button"));
        let auto = gtk::CheckButton::with_label(&t!("gui.update.auto_checkbox"));
        auto.set_active(state.borrow().c.automatic_updates());
        updates.append(&check);
        updates.append(&auto);
        area.append(&updates);
        let s = state.clone();
        auto.connect_toggled(move |b| {
            with_state(&s, |st| st.c.set_automatic_updates(b.is_active()));
        });
        let (s, d) = (state.clone(), dlg.clone());
        check.connect_clicked(move |_| {
            // The answer appears in the window behind: close this one.
            with_state(&s, |st| st.c.check_updates());
            d.response(gtk::ResponseType::Ok);
        });
    }
    // Otherwise GTK focuses the selectable text and selects all of it.
    if let Some(ok) = dlg.widget_for_response(gtk::ResponseType::Ok) {
        ok.grab_focus();
    }
    dlg.connect_response(|dlg, _| dlg.destroy());
    dlg.present();
}

fn on_poll(state: &Shared) {
    let updates = state.borrow_mut().c.poll();
    if updates.is_empty() {
        return;
    }
    let mut rows_changed = false;
    let mut dialogs = Vec::new();
    let mut close = false;
    {
        let mut st = state.borrow_mut();
        for u in updates {
            match u {
                Update::Thumb(path, img) => {
                    let tex = texture(&img);
                    if let Some((_, pic)) = st.w.as_ref().and_then(|w| w.rows.get(&path)) {
                        pic.set_paintable(Some(&tex));
                    }
                    st.thumbs.insert(path, tex);
                }
                Update::Removed(path) => {
                    st.thumbs.remove(&path);
                    rows_changed = true;
                }
                Update::ResultPreview(r) => {
                    st.result = Some(r.map(|i| texture(&i)).map_err(|_| ()))
                }
                Update::Log(line) => {
                    if let Some(w) = &st.w {
                        let buf = w.log_view.buffer();
                        buf.insert(&mut buf.end_iter(), &format!("{line}\n"));
                        let mark = buf.create_mark(None, &buf.end_iter(), false);
                        w.log_view.scroll_mark_onscreen(&mark);
                        buf.delete_mark(&mark);
                    }
                }
                Update::Finished { show_result } => {
                    if show_result {
                        if let Some(w) = &st.w {
                            w.notebook.set_current_page(Some(1));
                        }
                    }
                }
                Update::Dialog(d) => dialogs.push(d),
                Update::Close => close = true,
                Update::Progress | Update::Output => {}
            }
        }
    }
    if rows_changed {
        sync_rows(state);
    }
    sync_controls(state);
    sync_result(state);
    let window = state.borrow().window.clone();
    for d in dialogs {
        show_dialog(&window, &d);
    }
    if close {
        window.close();
    }
}

fn add_paths(state: &Shared, paths: &[PathBuf]) {
    state.borrow_mut().c.add_paths(paths);
    sync_rows(state);
    on_poll(state);
}

fn image_filters() -> [gtk::FileFilter; 2] {
    let images = gtk::FileFilter::new();
    images.set_name(Some(&t!("gui.dialog.filetype_images")));
    for ext in flatstitch_core::inputs::IMAGE_EXTS {
        images.add_suffix(ext);
    }
    let all = gtk::FileFilter::new();
    all.set_name(Some(&t!("gui.dialog.filetype_all")));
    all.add_pattern("*");
    [images, all]
}

/// Show a native file chooser (portal when available); `done` gets the
/// chosen files. The dialog is kept in the state until it answers.
fn choose(
    state: &Shared,
    title: &str,
    action: gtk::FileChooserAction,
    setup: impl FnOnce(&gtk::FileChooserNative),
    done: impl Fn(&Shared, Vec<PathBuf>) + 'static,
) {
    let window = state.borrow().window.clone();
    let dlg = gtk::FileChooserNative::new(Some(title), Some(&window), action, None, None);
    dlg.set_modal(true);
    setup(&dlg);
    let s = state.clone();
    dlg.connect_response(move |dlg, resp| {
        let paths: Vec<PathBuf> = if resp == gtk::ResponseType::Accept {
            let files = dlg.files();
            (0..files.n_items())
                .filter_map(|i| files.item(i).and_downcast::<gio::File>())
                .filter_map(|f| f.path())
                .collect()
        } else {
            Vec::new()
        };
        s.borrow_mut().native = None;
        if !paths.is_empty() {
            done(&s, paths);
        }
    });
    dlg.show();
    state.borrow_mut().native = Some(dlg);
}

fn pick_files(state: &Shared) {
    choose(
        state,
        &t!("gui.dialog.add_files_title"),
        gtk::FileChooserAction::Open,
        |d| {
            d.set_select_multiple(true);
            for f in image_filters() {
                d.add_filter(&f);
            }
        },
        |s, paths| add_paths(s, &paths),
    );
}

fn pick_folder(state: &Shared) {
    choose(
        state,
        &t!("gui.dialog.add_folder_title"),
        gtk::FileChooserAction::SelectFolder,
        |_| {},
        |s, paths| add_paths(s, &paths),
    );
}

fn pick_output(state: &Shared) {
    let start = state.borrow().c.output_suggestion();
    choose(
        state,
        &t!("gui.dialog.save_as_title"),
        gtk::FileChooserAction::Save,
        |d| {
            let tiff = gtk::FileFilter::new();
            tiff.set_name(Some("TIFF"));
            tiff.add_suffix("tiff");
            tiff.add_suffix("tif");
            d.add_filter(&tiff);
            if let Some(dir) = start.parent().filter(|d| d.is_dir()) {
                let _ = d.set_current_folder(Some(&gio::File::for_path(dir)));
            }
            d.set_current_name(&file_name(&start));
        },
        |s, paths| {
            s.borrow_mut().c.set_output(&paths[0].display().to_string());
            sync_controls(s);
        },
    );
}

fn activate(app: &gtk::Application, cfg: Config, initial: Vec<PathBuf>) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .default_width(900)
        .default_height(820)
        .build();
    let (tx, rx) = async_channel::bounded::<()>(1);
    let controller = Controller::new(cfg, move || {
        let _ = tx.try_send(());
    });
    let state: Shared = Rc::new(RefCell::new(State {
        c: controller,
        window: window.clone(),
        w: None,
        thumbs: HashMap::new(),
        result: None,
        native: None,
    }));
    build(&state);
    {
        let s = state.clone();
        glib::spawn_future_local(async move {
            while rx.recv().await.is_ok() {
                on_poll(&s);
            }
        });
    }
    {
        let s = state.clone();
        window.connect_close_request(move |_| {
            s.borrow_mut().c.shutdown();
            glib::Propagation::Proceed
        });
    }
    add_paths(&state, &initial);
    state.borrow_mut().c.check_updates_on_start();
    window.present();
}

pub fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--probe") {
        // Libraries loaded (we got here) and a display can be opened.
        return if gtk::init().is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::from(1)
        };
    }
    let cfg = Config::load_default();
    flatstitch_app::init_language(&cfg);
    let initial = flatstitch_app::paths_from_args(args);

    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let once = RefCell::new(Some((cfg, initial)));
    app.connect_activate(move |app| {
        if let Some((cfg, initial)) = once.borrow_mut().take() {
            activate(app, cfg, initial);
        }
    });
    // Our own arguments are handled above; GTK must not see them.
    let code = app.run_with_args(&[std::env::args().next().unwrap_or_default()]);
    if code == glib::ExitCode::SUCCESS {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::from(1)
    }
}
