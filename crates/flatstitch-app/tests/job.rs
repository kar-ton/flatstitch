//! The background job end to end on a fixture: progress, log, outcome,
//! and cancellation. Skipped when the fixtures are not generated.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use flatstitch_app::{Job, JobEvent, LogLevel, Outcome, Settings};

fn fixture(name: &str) -> Option<Vec<PathBuf>> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    v.retain(|p| p.extension().is_some_and(|e| e == "png"));
    v.sort();
    (!v.is_empty()).then_some(v)
}

fn run(job: &Job) -> (Vec<JobEvent>, Outcome) {
    let start = Instant::now();
    let mut seen = Vec::new();
    loop {
        for e in job.poll() {
            if let JobEvent::Finished(o) = e {
                return (seen, o);
            }
            seen.push(e);
        }
        assert!(
            start.elapsed() < Duration::from_secs(120),
            "job did not finish"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn stitches_with_progress_and_log() {
    let Some(inputs) = fixture("disconnected") else {
        eprintln!("skipped: no fixtures");
        return;
    };
    flatstitch_i18n::set_language(Some("en"));
    let out = std::env::temp_dir()
        .join(format!("fs-job-{}", std::process::id()))
        .join("out.tiff");
    let job = Job::start(inputs, out.clone(), &Settings::default(), || {});
    let (events, outcome) = run(&job);
    let written = outcome.result.expect("stitch failed");
    assert_eq!(written.len(), 2, "two disconnected groups -> two parts");
    assert!(written.iter().all(|p| p.exists()));
    assert!(
        !outcome.warnings.is_empty(),
        "disconnected groups must be reported"
    );
    let fractions: Vec<f32> = events
        .iter()
        .filter_map(|e| match e {
            JobEvent::Progress { fraction, .. } => Some(*fraction),
            _ => None,
        })
        .collect();
    assert!(
        fractions.windows(2).all(|w| w[1] + 1e-6 >= w[0]),
        "progress must not go back: {fractions:?}"
    );
    assert!(*fractions.last().unwrap() > 0.99);
    assert!(events.iter().any(
        |e| matches!(e, JobEvent::Log { level: LogLevel::Info, text } if text.contains("inliers"))
    ));
    std::fs::remove_dir_all(out.parent().unwrap()).ok();
}

#[test]
fn cancel_stops_without_output() {
    let Some(inputs) = fixture("grid4_rgb8") else {
        eprintln!("skipped: no fixtures");
        return;
    };
    let out = std::env::temp_dir()
        .join(format!("fs-job-c-{}", std::process::id()))
        .join("out.tiff");
    let job = Job::start(inputs, out.clone(), &Settings::default(), || {});
    job.cancel();
    let (_, outcome) = run(&job);
    assert!(outcome.cancelled);
    assert!(outcome.result.is_err());
    assert!(!out.exists());
    job.stop();
}

/// Closing the window in the middle of a run: when `shutdown` returns,
/// nothing is running and nothing unfinished is left on disk.
#[test]
fn closing_the_window_stops_everything() {
    use flatstitch_app::{Config, Controller};
    let Some(inputs) = fixture("grid4_rgb8") else {
        eprintln!("skipped: no fixtures");
        return;
    };
    for delay in [0, 30, 60, 90, 120, 180] {
        let dir = std::env::temp_dir().join(format!("fs-close-{}-{delay}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for p in &inputs {
            std::fs::copy(p, dir.join(p.file_name().unwrap())).unwrap();
        }
        let mut c = Controller::new(Config::default(), || {});
        c.add_paths(std::slice::from_ref(&dir));
        assert!(c.start());
        std::thread::sleep(Duration::from_millis(delay));
        c.shutdown();
        let extra: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| !n.ends_with(".png") && n != "stitched.tiff")
            .collect();
        assert!(extra.is_empty(), "after {delay} ms: {extra:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[test]
fn controller_never_overwrites_the_automatic_output() {
    use flatstitch_app::{Config, Controller, Update};
    let Some(inputs) = fixture("grid4_rgb8") else {
        eprintln!("skipped: no fixtures");
        return;
    };
    let dir = std::env::temp_dir().join(format!("fs-ctl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let copies: Vec<PathBuf> = inputs
        .iter()
        .map(|p| {
            let d = dir.join(p.file_name().unwrap());
            std::fs::copy(p, &d).unwrap();
            d
        })
        .collect();
    let mut c = Controller::new(Config::default(), || {});
    assert_eq!(c.add_paths(&copies).len(), 4);
    assert!(c.output().ends_with("stitched.tiff"));
    for round in 0..2 {
        assert!(c.start());
        let t0 = Instant::now();
        'wait: loop {
            for u in c.poll() {
                if let Update::Finished { show_result } = u {
                    assert!(show_result);
                    break 'wait;
                }
            }
            assert!(t0.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(10));
        }
        let expect = if round == 0 {
            "stitched.tiff"
        } else {
            "stitched_2.tiff"
        };
        assert!(c.written[0].ends_with(expect), "{:?}", c.written);
    }
    assert!(c.output().ends_with("stitched_3.tiff"));
    std::fs::remove_dir_all(&dir).ok();
}
