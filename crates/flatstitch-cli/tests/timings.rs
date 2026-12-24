//! `--timings` (TZ 2.1, П-8): a table of time and calls per stage on
//! stderr; without the flag the output stays as it was. Skipped without
//! tests/fixtures.

use std::path::Path;
use std::process::Command;

fn run(name: &str, extra: &[&str]) -> Option<(String, String)> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/grid4_rgb8");
    if !fixtures.join("tile_00.png").is_file() {
        eprintln!("skipped: run tests/tools/gen_fixtures.py first");
        return None;
    }
    let out = std::env::temp_dir().join(format!(
        "flatstitch-timings-{}-{name}.tiff",
        std::process::id()
    ));
    let r = Command::new(env!("CARGO_BIN_EXE_flatstitch"))
        .args(["--lang", "en"])
        .arg(&fixtures)
        .arg("-o")
        .arg(&out)
        .args(extra)
        .output()
        .unwrap();
    std::fs::remove_file(&out).ok();
    assert!(r.status.success(), "{r:?}");
    Some((
        String::from_utf8_lossy(&r.stdout).into_owned(),
        String::from_utf8_lossy(&r.stderr).into_owned(),
    ))
}

/// Calls in the "Calls" column of the row starting with `label`.
fn calls(log: &str, label: &str) -> u64 {
    let line = log
        .lines()
        .find(|l| l.trim_start().starts_with(label))
        .unwrap_or_else(|| panic!("no row {label:?} in\n{log}"));
    let fields: Vec<&str> = line[line.find(label).unwrap() + label.len()..]
        .split_whitespace()
        .collect();
    fields[fields.len() - 2].parse().unwrap()
}

#[test]
fn timings_table_lists_every_stage() {
    let Some((stdout, log)) = run("on", &["--timings"]) else {
        return;
    };
    assert!(log.contains("Time by stage:"), "{log}");
    // Only what later stages keep: four tiles are decoded and searched
    // at least once each, pairs are matched in one stage, one group is
    // laid out and at least one file written. Exact counts change with
    // Ш-1, Ш-3 and Ш-4 by design.
    assert!(calls(&log, "Image decoding") >= 4);
    assert!(calls(&log, "Feature detection") >= 4);
    assert_eq!(calls(&log, "Pair matching (whole stage)"), 1);
    assert!(calls(&log, "descriptor matching *") >= 1);
    calls(&log, "RANSAC *");
    assert_eq!(calls(&log, "Layout"), 1);
    assert_eq!(
        calls(&log, "Blending, compression, writing (whole stage)"),
        1
    );
    assert!(calls(&log, "blending *") >= 1);
    assert!(calls(&log, "band compression *") >= 1);
    assert!(log.lines().any(|l| l.trim_start().starts_with("Total")));
    assert!(!stdout.contains("Time by stage"), "table goes to stderr");
}

#[test]
fn no_table_without_the_flag() {
    let Some((stdout, log)) = run("off", &[]) else {
        return;
    };
    assert!(!log.contains("Time by stage") && !stdout.contains("Time by stage"));
    assert!(!log.contains("Image decoding"), "{log}");
}
