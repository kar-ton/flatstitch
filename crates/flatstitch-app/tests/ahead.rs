//! Ш-8 as the window sees it: files are added and removed, settings
//! changed and "Stitch" pressed while the search ahead is running. The
//! file must be the one a plain stitch writes. The step counters are
//! process-wide, so these tests take turns. Skipped without fixtures.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use flatstitch_app::{Config, Controller, DialogKind, Settings, Update};
use flatstitch_core::features::Detector;
use flatstitch_core::timings::{self, Step};
use flatstitch_core::{stitch, NoObserver};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    // `save_settings` must not touch the user's own file.
    let own = std::env::temp_dir().join(format!("fs-ahead-config-{}", std::process::id()));
    std::env::set_var("XDG_CONFIG_HOME", &own);
    std::env::set_var("APPDATA", &own);
    timings::enable();
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

fn calls(step: Step) -> u64 {
    timings::snapshot()[step as usize].1
}

/// Copies of a fixture in a folder of their own.
fn scans(name: &str) -> Option<(PathBuf, Vec<PathBuf>)> {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/grid4_rgb8");
    let mut files: Vec<PathBuf> = std::fs::read_dir(from)
        .ok()?
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "png"))
        .collect();
    files.sort();
    if files.is_empty() {
        eprintln!("skipped: no fixtures");
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-ahead-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    // As the list keeps them: on Windows without the `\\?\` prefix.
    let dir = dunce::canonicalize(dir).unwrap();
    let copies = files.iter().map(|f| {
        let p = dir.join(f.file_name().unwrap());
        std::fs::copy(f, &p).unwrap();
        p
    });
    let copies = copies.collect();
    Some((dir, copies))
}

fn plain(dir: &Path, inputs: &[PathBuf], s: &Settings) -> Vec<u8> {
    let out = dir.join("plain.tiff");
    stitch(inputs, &out, &s.to_options(), &NoObserver).unwrap();
    let file = std::fs::read(&out).unwrap();
    std::fs::remove_file(out).unwrap();
    file
}

/// Polls until `done` says so; everything seen.
fn until(c: &mut Controller, mut done: impl FnMut(&Update) -> bool) -> Vec<Update> {
    let start = Instant::now();
    let mut seen = Vec::new();
    loop {
        let mut end = false;
        for u in c.poll() {
            end |= done(&u);
            seen.push(u);
        }
        if end {
            return seen;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "{seen:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn thumbs(seen: &[Update]) -> usize {
    seen.iter()
        .filter(|u| matches!(u, Update::Thumb(..)))
        .count()
}

/// Waits until nothing has been decoded or searched for a while.
fn settle() {
    let now = || (calls(Step::Decode), calls(Step::Features));
    let (mut last, mut since) = (now(), Instant::now());
    while since.elapsed() < Duration::from_millis(700) {
        std::thread::sleep(Duration::from_millis(10));
        if now() != last {
            (last, since) = (now(), Instant::now());
        }
    }
}

/// Presses "Stitch"; the file, and what was seen until the preview.
fn press(c: &mut Controller, dir: &Path) -> (Vec<u8>, Vec<Update>) {
    let out = dir.join("window.tiff");
    c.set_output(&out.display().to_string());
    assert!(c.start());
    let seen = until(c, |u| matches!(u, Update::ResultPreview(_)));
    assert_eq!(c.written, std::slice::from_ref(&out), "{}", c.log);
    let file = std::fs::read(&out).unwrap();
    std::fs::remove_file(out).unwrap();
    (file, seen)
}

#[test]
fn features_are_found_before_the_button() {
    let _alone = alone();
    let Some((dir, inputs)) = scans("before") else {
        return;
    };
    let mut c = Controller::new(Config::default(), || {});
    let want = plain(&dir, &inputs, &c.settings);
    let start = (calls(Step::Decode), calls(Step::Features));
    c.add_paths(&inputs);
    settle();
    assert_eq!(thumbs(&c.poll()), inputs.len());
    let found = (calls(Step::Decode), calls(Step::Features));
    assert_eq!((found.0 - start.0, found.1 - start.1), (4, 8));
    let (file, seen) = press(&mut c, &dir);
    assert!(file == want, "another file");
    // Neither the scans nor the result are read again.
    assert_eq!((calls(Step::Decode), calls(Step::Features)), found);
    // The preview follows the switch to the result's tab.
    let at = |f: fn(&Update) -> bool| seen.iter().position(f).unwrap();
    assert!(
        at(|u| matches!(u, Update::Finished { show_result: true }))
            < at(|u| matches!(u, Update::ResultPreview(Ok(_))))
    );
    c.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn button_pressed_at_any_moment() {
    let _alone = alone();
    let Some((dir, inputs)) = scans("moment") else {
        return;
    };
    let want = plain(&dir, &inputs, &Settings::default());
    for ms in (0..150).step_by(10) {
        let mut c = Controller::new(Config::default(), || {});
        let searched = calls(Step::Features);
        c.add_paths(&inputs);
        std::thread::sleep(Duration::from_millis(ms));
        let (file, seen) = press(&mut c, &dir);
        assert!(file == want, "after {ms} ms: another file");
        assert_eq!(calls(Step::Features) - searched, 8, "after {ms} ms");
        assert_eq!(thumbs(&seen), inputs.len(), "after {ms} ms");
        c.shutdown();
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn files_added_and_removed_at_once() {
    let _alone = alone();
    let Some((dir, inputs)) = scans("removed") else {
        return;
    };
    let want = plain(&dir, &inputs[1..], &Settings::default());
    for ms in [0, 5, 20, 50, 90] {
        let mut c = Controller::new(Config::default(), || {});
        c.add_paths(&inputs);
        std::thread::sleep(Duration::from_millis(ms));
        c.clear();
        assert_eq!(thumbs(&c.poll()), 0, "a thumbnail of a removed file");
        c.add_paths(&inputs);
        c.remove(&inputs[0]);
        let mut left = inputs.len() - 1;
        until(&mut c, |u| {
            if let Update::Thumb(p, _) = u {
                assert_ne!(p, &inputs[0]);
                left = left.saturating_sub(1);
            }
            left == 0
        });
        let (file, _) = press(&mut c, &dir);
        assert!(file == want, "after {ms} ms: another file");
        c.shutdown();
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn settings_changed_after_the_search() {
    let _alone = alone();
    let Some((dir, inputs)) = scans("settings") else {
        return;
    };
    let mut c = Controller::new(Config::default(), || {});
    c.add_paths(&inputs);
    settle();
    // These do not change the features: nothing is searched again.
    let before = calls(Step::Features);
    c.settings.sharpen_power = 3.0;
    c.settings.auto_orient = false;
    c.settings.jobs = 2;
    c.save_settings();
    settle();
    assert_eq!(calls(Step::Features), before);
    // Many steps of one field: one search, for the last value.
    c.settings.downscale_auto = false;
    for step in 0..10 {
        c.settings.downscale = 1.5 + 0.5 * f64::from(step % 4);
        c.save_settings();
        std::thread::sleep(Duration::from_millis(5));
    }
    settle();
    assert_eq!(calls(Step::Features) - before, 8);
    let want = plain(&dir, &inputs, &c.settings);
    let before = calls(Step::Features);
    assert!(press(&mut c, &dir).0 == want);
    assert_eq!(calls(Step::Features), before);
    // Pressed right after a change.
    c.settings.detector = Detector::Orb;
    let want = plain(&dir, &inputs, &c.settings);
    assert!(press(&mut c, &dir).0 == want);
    c.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn unreadable_file_leaves_the_list() {
    let _alone = alone();
    let Some((dir, mut inputs)) = scans("unreadable") else {
        return;
    };
    let want = plain(&dir, &inputs, &Settings::default());
    let bad = dir.join("bad.png");
    std::fs::write(&bad, b"not a picture").unwrap();
    inputs.insert(2, bad.clone());
    let mut c = Controller::new(Config::default(), || {});
    c.add_paths(&inputs);
    let mut left = inputs.len();
    let mut seen = until(&mut c, |u| {
        left -= usize::from(matches!(u, Update::Thumb(..) | Update::Removed(_)));
        left == 0
    });
    settle();
    seen.extend(c.poll());
    let removed: Vec<_> = seen
        .iter()
        .filter(|u| matches!(u, Update::Removed(p) if *p == bad))
        .collect();
    assert_eq!(removed.len(), 1);
    let dialogs = seen
        .iter()
        .filter(|u| matches!(u, Update::Dialog(d) if d.kind == DialogKind::Error));
    assert_eq!(dialogs.count(), 1);
    assert_eq!(c.files.len(), inputs.len() - 1);
    assert!(press(&mut c, &dir).0 == want);
    c.shutdown();
    std::fs::remove_dir_all(&dir).ok();
}

/// Я-5 also while the job waits for the search ahead to stop; the list
/// can be stitched afterwards.
#[test]
fn cancelled_or_closed_during_the_search() {
    let _alone = alone();
    let Some((dir, inputs)) = scans("cancel") else {
        return;
    };
    let want = plain(&dir, &inputs, &Settings::default());
    for ms in [0, 10, 30, 60] {
        let mut c = Controller::new(Config::default(), || {});
        c.add_paths(&inputs);
        std::thread::sleep(Duration::from_millis(ms));
        c.set_output(&dir.join("no.tiff").display().to_string());
        assert!(c.start());
        c.cancel();
        let pressed = Instant::now();
        until(&mut c, |u| matches!(u, Update::Finished { .. }));
        assert!(pressed.elapsed() < Duration::from_millis(500));
        assert!(!dir.join("no.tiff").exists());
        assert!(press(&mut c, &dir).0 == want);
        c.shutdown();

        let mut c = Controller::new(Config::default(), || {});
        c.add_paths(&inputs);
        std::thread::sleep(Duration::from_millis(ms));
        c.shutdown();
        let after = (calls(Step::Decode), calls(Step::Features));
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!((calls(Step::Decode), calls(Step::Features)), after);
    }
    std::fs::remove_dir_all(&dir).ok();
}
