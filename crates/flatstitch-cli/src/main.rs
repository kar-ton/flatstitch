//! `flatstitch` command line (port of `flatstitch/cli.py`, TZ C-1 ... C-5).

use std::fmt::Display;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::{Duration, Instant};

use clap::builder::PossibleValuesParser;
use clap::{Arg, ArgAction, ArgMatches, Command};
use flatstitch_core::inputs::gather_input_paths;
use flatstitch_core::pipeline::{default_output_path, limits};
use flatstitch_core::timings::{self, Step};
use flatstitch_core::{stitch, Downscale, Observer, StitchOptions};
use flatstitch_i18n::{t, SUPPORTED_LANGUAGES};
use tracing::{error, info, Level};

/// Marker line for scripts and older frontends: one per written file.
const WRITTEN_MARKER: &str = "__FLATSTITCH_WRITTEN__:";

fn build_command() -> Command {
    // Defaults shown in the help are the pipeline's own.
    let d = StitchOptions::default();
    let mut langs: Vec<&'static str> = SUPPORTED_LANGUAGES.iter().map(|l| l.0).collect();
    langs.sort_unstable();
    let opt = |name: &'static str, help: String| Arg::new(name).long(name).help(help);
    Command::new("flatstitch")
        .version(env!("CARGO_PKG_VERSION"))
        .about(t!("cli.description"))
        .arg(
            Arg::new("inputs")
                .num_args(1..)
                .required(true)
                .help(t!("cli.help.inputs")),
        )
        .arg(opt("output", t!("cli.help.output")).short('o'))
        .arg(
            opt("detector", t!("cli.help.detector"))
                .value_parser(["sift", "orb"])
                .default_value("sift"),
        )
        .arg(
            opt("match-ratio", t!("cli.help.match_ratio"))
                .value_parser(ranged(limits::MATCH_RATIO))
                .allow_negative_numbers(true)
                .default_value(d.match_ratio.to_string()),
        )
        .arg(
            opt("reproj-thresh", t!("cli.help.reproj_thresh"))
                .value_parser(ranged(limits::REPROJ_THRESH))
                .allow_negative_numbers(true)
                .default_value(d.reproj_thresh.to_string()),
        )
        .arg(
            opt("min-inliers", t!("cli.help.min_inliers"))
                .value_parser(ranged(limits::MIN_INLIERS))
                .allow_negative_numbers(true)
                .default_value(d.min_inliers.to_string()),
        )
        .arg(
            opt("max-features", t!("cli.help.max_features"))
                .value_parser(ranged(limits::MAX_FEATURES))
                .allow_negative_numbers(true)
                .default_value(d.max_features.to_string()),
        )
        .arg(
            opt("downscale", t!("cli.help.downscale"))
                .value_parser(downscale)
                .allow_negative_numbers(true)
                .default_value(d.downscale.to_string()),
        )
        .arg(opt("no-bundle-adjust", t!("cli.help.no_bundle_adjust")).action(ArgAction::SetTrue))
        .arg(
            opt("sharpen-power", t!("cli.help.sharpen_power"))
                .value_parser(ranged(limits::SHARPEN_POWER))
                .allow_negative_numbers(true)
                .default_value(d.sharpen_power.to_string()),
        )
        .arg(
            opt("interpolation", t!("cli.help.interpolation"))
                .value_parser(["cubic", "linear", "lanczos4", "nearest"])
                .default_value("cubic"),
        )
        .arg(
            opt("compression", t!("cli.help.compression"))
                .value_parser(["lzw", "zlib", "none"])
                .default_value(d.compression.name()),
        )
        .arg(
            opt("background", t!("cli.help.background"))
                .value_parser(["transparent", "white", "black"])
                .default_value("transparent"),
        )
        .arg(opt("no-auto-orient", t!("cli.help.no_auto_orient")).action(ArgAction::SetTrue))
        .arg(
            opt("ref-index", t!("cli.help.ref_index"))
                .value_parser(clap::value_parser!(usize))
                .default_value("0"),
        )
        .arg(
            opt("jobs", t!("cli.help.jobs"))
                .value_parser(ranged(limits::JOBS))
                .allow_negative_numbers(true),
        )
        .arg(
            opt("max-memory", t!("cli.help.max_memory"))
                .value_parser(megabytes)
                .allow_negative_numbers(true),
        )
        .arg(opt("timings", t!("cli.help.timings")).action(ArgAction::SetTrue))
        .arg(opt("overwrite", t!("cli.help.overwrite")).action(ArgAction::SetTrue))
        .arg(opt("lang", t!("cli.help.lang")).value_parser(PossibleValuesParser::new(langs)))
        .arg(
            Arg::new("verbose")
                .short('v')
                .long("verbose")
                .action(ArgAction::SetTrue)
                .help(t!("cli.help.verbose")),
        )
}

/// A number within `range` (Я-3); NaN and infinities never are.
fn ranged<T>(range: RangeInclusive<T>) -> impl Fn(&str) -> Result<T, String> + Clone + Send + Sync
where
    T: FromStr + PartialOrd + Display + Clone + Send + Sync + 'static,
{
    move |s: &str| {
        s.trim()
            .parse::<T>()
            .ok()
            .filter(|v| range.contains(v))
            .ok_or_else(|| {
                t!(
                    "cli.error.out_of_range",
                    min = range.start(),
                    max = range.end()
                )
            })
    }
}

/// `auto` or a factor within [`limits::DOWNSCALE`] (Ш-1, Я-3).
fn downscale(s: &str) -> Result<Downscale, String> {
    if s.trim().eq_ignore_ascii_case("auto") {
        return Ok(Downscale::Auto);
    }
    ranged(limits::DOWNSCALE)(s).map(Downscale::Factor)
}

/// Megabytes within [`limits::MAX_MEMORY_MB`]: a number, optionally
/// followed by M (megabytes), G or T (Ш-7, Я-3).
fn megabytes(s: &str) -> Result<u64, String> {
    let s = s.trim();
    let (num, mul) = match s.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => match c.to_ascii_uppercase() {
            'M' => (&s[..i], 1),
            'G' => (&s[..i], 1 << 10),
            'T' => (&s[..i], 1 << 20),
            _ => ("", 0),
        },
        _ => (s, 1),
    };
    let r = limits::MAX_MEMORY_MB;
    num.trim()
        .parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(mul))
        .filter(|v| r.contains(v))
        .ok_or_else(|| {
            t!(
                "cli.error.out_of_range",
                min = format!("{}M", r.start()),
                max = format!("{}M", r.end())
            )
        })
}

/// `--lang` must be known before the (localised) help is built, so scan
/// for it first, tolerating anything else on the command line.
fn prescan_lang(args: &[String]) -> Option<&str> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--lang" {
            return it.next().map(String::as_str);
        }
        if let Some(v) = a.strip_prefix("--lang=") {
            return Some(v);
        }
    }
    None
}

fn options(m: &ArgMatches) -> StitchOptions {
    let s = |k: &str| {
        m.get_one::<String>(k)
            .map(String::as_str)
            .unwrap_or_default()
    };
    let d = StitchOptions::default();
    // Values come from closed value lists, so parsing cannot fail.
    StitchOptions {
        detector: s("detector").parse().unwrap_or_default(),
        match_ratio: *m.get_one("match-ratio").unwrap_or(&d.match_ratio),
        reproj_thresh: *m.get_one("reproj-thresh").unwrap_or(&d.reproj_thresh),
        min_inliers: *m.get_one("min-inliers").unwrap_or(&d.min_inliers),
        max_features: *m.get_one("max-features").unwrap_or(&d.max_features),
        downscale: *m.get_one("downscale").unwrap_or(&d.downscale),
        bundle_adjustment: !m.get_flag("no-bundle-adjust"),
        sharpen_power: *m.get_one("sharpen-power").unwrap_or(&d.sharpen_power),
        compression: s("compression").parse().unwrap_or_default(),
        ref_index: *m.get_one("ref-index").unwrap_or(&0),
        background: s("background").parse().unwrap_or_default(),
        interpolation: s("interpolation").parse().unwrap_or_default(),
        auto_orient: !m.get_flag("no-auto-orient"),
        jobs: m.get_one::<usize>("jobs").copied().unwrap_or(0),
        max_memory_mb: m.get_one::<u64>("max-memory").copied(),
        pair_selection: d.pair_selection,
        overwrite: m.get_flag("overwrite"),
    }
}

/// Prints the marker line for every written file as soon as it exists.
struct Cli;
impl Observer for Cli {
    fn written(&self, path: &Path) {
        println!("{WRITTEN_MARKER}{}", path.display());
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    flatstitch_i18n::set_language(prescan_lang(&args[1..]));

    let m = match build_command().try_get_matches_from(&args) {
        Ok(m) => m,
        Err(e) => {
            let _ = e.print();
            // clap uses 2 for usage errors and 0 for --help/--version.
            return ExitCode::from(e.exit_code() as u8);
        }
    };

    tracing_subscriber::fmt()
        .with_max_level(if m.get_flag("verbose") {
            Level::DEBUG
        } else {
            Level::INFO
        })
        .without_time()
        .with_target(false)
        .with_level(false)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();

    let raw: Vec<String> = m
        .get_many::<String>("inputs")
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let paths = gather_input_paths(&raw);
    if paths.len() < 2 {
        error!("{}", t!("cli.error.too_few_images"));
        return ExitCode::from(1);
    }
    info!("{}", t!("cli.found_images", n = paths.len()));
    for p in &paths {
        info!("  - {}", p.display());
    }

    let output: PathBuf = match m.get_one::<String>("output") {
        Some(o) if !o.is_empty() => PathBuf::from(o),
        _ => {
            let o = default_output_path(&paths);
            info!("{}", t!("cli.output_default", path = o.display()));
            o
        }
    };

    let show_timings = m.get_flag("timings");
    if show_timings {
        timings::enable();
    }
    let start = Instant::now();
    let result = stitch(&paths, &output, &options(&m), &Cli);
    if show_timings {
        print_timings(start.elapsed());
    }
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            error!("{}", t!("cli.error.prefix", error = e));
            ExitCode::from(1)
        }
    }
}

fn step_label(s: Step) -> String {
    match s {
        Step::Decode => t!("cli.timings.step.decode"),
        Step::Features => t!("cli.timings.step.features"),
        Step::PairSelection => t!("cli.timings.step.pair_selection"),
        Step::Matching => t!("cli.timings.step.matching"),
        Step::MatchPair => t!("cli.timings.step.match_pair"),
        Step::Ransac => t!("cli.timings.step.ransac"),
        Step::Verify => t!("cli.timings.step.verify"),
        Step::Layout => t!("cli.timings.step.layout"),
        Step::Composite => t!("cli.timings.step.composite"),
        Step::Render => t!("cli.timings.step.render"),
        Step::Save => t!("cli.timings.step.save"),
    }
}

/// `--timings`: a table of time and calls per step on stderr, after
/// the run. Parallel steps are marked, their time being summed over
/// threads.
fn print_timings(total: Duration) {
    let mut rows: Vec<(String, String, String)> = timings::snapshot()
        .into_iter()
        .map(|(s, calls, d)| {
            let mark = if s.summed_over_threads() { " *" } else { "" };
            (
                format!("{}{mark}", step_label(s)),
                calls.to_string(),
                format!("{:.3}", d.as_secs_f64()),
            )
        })
        .collect();
    rows.push((
        t!("cli.timings.total"),
        String::new(),
        format!("{:.3}", total.as_secs_f64()),
    ));
    let header = (
        t!("cli.timings.col_step"),
        t!("cli.timings.col_calls"),
        t!("cli.timings.col_seconds"),
    );
    let width = |f: fn(&(String, String, String)) -> &String| {
        rows.iter()
            .chain(std::iter::once(&header))
            .map(|r| f(r).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (w0, w1, w2) = (width(|r| &r.0), width(|r| &r.1), width(|r| &r.2));
    eprintln!("{}", t!("cli.timings.title"));
    for (a, b, c) in std::iter::once(&header).chain(&rows) {
        eprintln!("  {a:<w0$}  {b:>w1$}  {c:>w2$}");
    }
    eprintln!("  * {}", t!("cli.timings.note_summed"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lang_prescan() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(prescan_lang(&v(&["a", "--lang", "uk"])), Some("uk"));
        assert_eq!(prescan_lang(&v(&["--lang=de", "a"])), Some("de"));
        assert_eq!(prescan_lang(&v(&["a", "b"])), None);
    }

    #[test]
    fn defaults_match_v1() {
        let m = build_command()
            .try_get_matches_from(["flatstitch", "a", "b"])
            .unwrap();
        let o = options(&m);
        let d = StitchOptions::default();
        assert_eq!(o.detector, d.detector);
        assert_eq!(o.match_ratio, d.match_ratio);
        assert_eq!(o.min_inliers, d.min_inliers);
        assert_eq!(o.sharpen_power, d.sharpen_power);
        assert_eq!(o.background, d.background);
        assert_eq!(o.compression, d.compression);
        assert!(o.bundle_adjustment && o.auto_orient);
        build_command().debug_assert();
    }
}
