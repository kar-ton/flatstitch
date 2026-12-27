//! Ш-8: time from "Stitch" to the result's preview, as the window sees
//! it, without a window. `window_time <folder> [seconds before pressing]`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use flatstitch_app::{Config, Controller, Update};

/// Peak and present memory of this process, MB (Linux).
fn memory() -> (u64, u64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let of = |key: &str| {
        let line = status.lines().find_map(|l| l.strip_prefix(key));
        line.and_then(|l| l.split_whitespace().next()?.parse::<u64>().ok())
            .unwrap_or(0)
            / 1024
    };
    (of("VmHWM:"), of("VmRSS:"))
}

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(folder) = args.next().map(PathBuf::from) else {
        eprintln!("usage: window_time <folder> [seconds before pressing]");
        std::process::exit(2);
    };
    let wait: f64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let out = std::env::temp_dir().join(format!("window-time-{}", std::process::id()));
    std::fs::create_dir_all(&out).expect("temporary folder");

    let mut c = Controller::new(Config::default(), || {});
    let added = Instant::now();
    let n = c.add_paths(&[folder]).len();
    c.set_output(&out.join("result.tiff").display().to_string());
    let (mut thumbs, mut thumbs_at) = (0, None);
    let mut poll = |c: &mut Controller| {
        let updates = c.poll();
        thumbs += updates
            .iter()
            .filter(|u| matches!(u, Update::Thumb(..)))
            .count();
        if thumbs == n && thumbs_at.is_none() {
            thumbs_at = Some(added.elapsed());
        }
        std::thread::sleep(Duration::from_millis(2));
        updates
    };
    while added.elapsed().as_secs_f64() < wait {
        poll(&mut c);
    }
    let idle = memory().1;
    let pressed = Instant::now();
    assert!(c.start(), "could not start");
    let (mut finished, mut shown) = (None, None);
    while shown.is_none() {
        for u in poll(&mut c) {
            match u {
                Update::Finished { show_result } => {
                    assert!(show_result, "{}", c.log);
                    finished = Some(pressed.elapsed());
                }
                Update::ResultPreview(r) => {
                    r.expect("preview");
                    shown = Some(pressed.elapsed());
                }
                _ => {}
            }
        }
    }
    let secs = |t: Option<Duration>| t.map_or(f64::NAN, |t| t.as_secs_f64());
    println!(
        "{n} scans; thumbnails {:.2} s; pressed after {wait} s: finished {:.2} s, preview {:.2} s; \
         memory: {idle} MB before, {} MB peak",
        secs(thumbs_at),
        secs(finished),
        secs(shown),
        memory().0,
    );
    c.shutdown();
    std::fs::remove_dir_all(&out).ok();
}
