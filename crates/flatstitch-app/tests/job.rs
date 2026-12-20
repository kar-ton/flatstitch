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
}
