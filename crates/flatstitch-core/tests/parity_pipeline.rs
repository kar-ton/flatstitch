//! What stays of the parity with the Python reference after TZ 2.1:
//! T-4 (TIFF layout: channels, depth, ExtraSamples, Photometric,
//! Compression) and T-5 (auto-orient, `_partN` names). T-1 ... T-3
//! (same edges, poses and pixels as v1.1.0) were cancelled by TZ 2.1:
//! they required repeating its false links and weights. Accuracy is
//! checked against the known truth in `truth.rs`. Fixtures come from
//! tests/tools/gen_fixtures.py, references from tests/tools/make_golden.py;
//! the test is skipped without them.

use std::fs::File;
use std::path::{Path, PathBuf};

use flatstitch_core::pipeline::{layout_groups, part_path, register, render_group, with_jobs};
use flatstitch_core::tiff_out::Compression;
use flatstitch_core::{NoObserver, StitchOptions};
use serde::Deserialize;
use tiff::decoder::Decoder;
use tiff::tags::Tag;

#[derive(Deserialize)]
struct Golden {
    inputs: Vec<String>,
    groups: Vec<GoldenGroup>,
    outputs: Vec<GoldenOutput>,
}

#[derive(Deserialize)]
struct GoldenGroup {
    auto_orient_deg: u32,
}

#[derive(Deserialize)]
struct GoldenOutput {
    file: String,
    shape: Vec<usize>,
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// TIFF layout tags of a file (T-4).
#[derive(Debug, PartialEq)]
struct Layout {
    channels: usize,
    bits: Vec<u16>,
    extra: Vec<u16>,
    photometric: u16,
    compression: u16,
}

fn read_layout(p: &Path) -> Layout {
    let mut d = Decoder::new(File::open(p).unwrap()).unwrap();
    Layout {
        channels: d.get_tag_u32(Tag::SamplesPerPixel).unwrap_or(1) as usize,
        bits: d.get_tag_u16_vec(Tag::BitsPerSample).unwrap(),
        extra: d.get_tag_u16_vec(Tag::ExtraSamples).unwrap_or_default(),
        photometric: d.get_tag_u32(Tag::PhotometricInterpretation).unwrap() as u16,
        compression: d.get_tag_u32(Tag::Compression).unwrap() as u16,
    }
}

fn check_set(name: &str, out_dir: &Path) {
    let g: Golden = serde_json::from_str(
        &std::fs::read_to_string(root().join("tests/golden").join(name).join("golden.json"))
            .unwrap(),
    )
    .unwrap();
    let fixtures = root().join("tests/fixtures").join(name);
    let inputs: Vec<PathBuf> = g.inputs.iter().map(|f| fixtures.join(f)).collect();
    // The references were written with LZW, the default of 1.1.0.
    let p = StitchOptions {
        compression: Compression::Lzw,
        ..StitchOptions::default()
    };

    let (reg, groups) = with_jobs(0, || {
        let reg = register(&inputs, &p, &NoObserver).unwrap();
        let groups = layout_groups(&reg, &p);
        (reg, groups)
    });
    // Grouping itself is checked against the truth (truth.rs); here the
    // groups only have to line up with the reference outputs.
    assert_eq!(groups.len(), g.groups.len(), "{name}: number of groups");

    let ng = groups.len();
    for (gi, (ours, gg)) in groups.iter().zip(&g.groups).enumerate() {
        assert_eq!(
            ours.auto_orient_deg, gg.auto_orient_deg,
            "{name}: auto-orient (T-5)"
        );
        let out = out_dir.join(name).join("stitched.tiff");
        let dest = if ng == 1 {
            out.clone()
        } else {
            part_path(&out, gi + 1)
        };
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        with_jobs(0, || {
            render_group(&inputs, &reg, ours, (gi, ng), &dest, &p, &NoObserver)
        })
        .unwrap();
        let gout = &g.outputs[gi];
        assert_eq!(
            dest.file_name().unwrap().to_string_lossy(),
            gout.file,
            "{name}: part name (T-5)"
        );
        let a = read_layout(&dest);
        let b = read_layout(&root().join("tests/golden").join(name).join(&gout.file));
        assert_eq!(
            a.channels,
            gout.shape.get(2).copied().unwrap_or(1),
            "{name}: channels (T-4)"
        );
        assert_eq!(a, b, "{name}: TIFF layout (T-4)");
        eprintln!("{name}[{gi}]: {} OK", gout.file);
    }
}

#[test]
fn pipeline_keeps_tiff_layout_and_names() {
    let golden = root().join("tests/golden");
    let fixtures = root().join("tests/fixtures");
    if !golden.is_dir() || !fixtures.is_dir() {
        eprintln!("skipped: run tests/tools/gen_fixtures.py and make_golden.py first");
        return;
    }
    let mut sets: Vec<String> = std::fs::read_dir(&golden)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().join("golden.json").is_file() && fixtures.join(e.file_name()).is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    sets.sort();
    assert!(!sets.is_empty());
    let out_dir = std::env::temp_dir().join(format!("flatstitch-parity-{}", std::process::id()));
    for name in &sets {
        check_set(name, &out_dir);
    }
    std::fs::remove_dir_all(&out_dir).ok();
}
