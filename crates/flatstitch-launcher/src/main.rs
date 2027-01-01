//! `flatstitch-gui`: picks the interface that fits the desktop and
//! replaces itself with it (see the library docs for the rules).
//!
//! `flatstitch-gui --detect` prints what would be used and exits;
//! `FLATSTITCH_DEBUG=1` reports the choice on stderr.

// W-2: no console window behind the GUI on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use flatstitch_launcher::{choose, desktop_tokens, requested_from, Toolkit};

/// Where the per-toolkit binaries live: next to this executable, or in
/// /usr/lib/flatstitch for the Debian package layout.
fn toolkit_binary(tk: Toolkit) -> Option<PathBuf> {
    let exe_name = format!("{}{}", tk.binary(), std::env::consts::EXE_SUFFIX);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        dirs.push(dir);
    }
    if cfg!(unix) {
        dirs.push(PathBuf::from("/usr/lib/flatstitch"));
    }
    dirs.into_iter()
        .map(|d| d.join(&exe_name))
        .find(|p| p.is_file())
}

/// A toolkit is usable when its binary exists and `--probe` succeeds
/// quickly (its shared libraries load and a display connection opens).
fn probe(tk: Toolkit) -> bool {
    if cfg!(windows) && tk != Toolkit::Ui {
        return false;
    }
    let Some(bin) = toolkit_binary(tk) else {
        return false;
    };
    let Ok(mut child) = Command::new(bin)
        .arg("--probe")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                return false;
            }
        }
    }
}

fn config_gui() -> Option<String> {
    let path = config_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    v.get("gui")?.as_str().map(str::to_owned)
}

fn config_path() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA")
            .map(|d| PathBuf::from(d).join("flatstitch").join("config.json"));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("flatstitch").join("config.json"))
}

const USAGE: &str = "\
Usage: flatstitch-gui [--gui gtk|qt|ui] [--detect] [FILE|FOLDER...]

Starts the flatstitch window in the interface that suits the desktop:
GTK on GNOME, Cinnamon, XFCE, MATE and Budgie, Qt on KDE Plasma and LXQt,
the built-in one elsewhere. Files and folders given are added to the list.

  --gui gtk|qt|ui  use this interface (also FLATSTITCH_GUI, or \"gui\" in
                   the config file); falls back when it cannot start
  --detect         print the interface that would be used, and why
  -h, --help       print this help
  -V, --version    print the version

The command-line stitcher is `flatstitch` (see flatstitch --help).
";

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    // First of all: on Linux this runs as root and must do nothing else.
    if argv
        .first()
        .is_some_and(|a| a == flatstitch_update::HELPER_ARG)
    {
        return match flatstitch_update::run_helper(&argv[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("flatstitch-gui: {}", e.text());
                ExitCode::FAILURE
            }
        };
    }
    if argv.iter().any(|a| a == "-h" || a == "--help") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if argv.iter().any(|a| a == "-V" || a == "--version") {
        println!("flatstitch-gui {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    let (requested, rest) =
        requested_from(&argv, std::env::var("FLATSTITCH_GUI").ok(), config_gui());
    let tokens = desktop_tokens(|v| std::env::var(v).ok());
    let (toolkit, why) = choose(requested, &tokens, probe);

    if rest.iter().any(|a| a == "--detect") {
        println!("{toolkit}  ({why})");
        return ExitCode::SUCCESS;
    }
    if std::env::var_os("FLATSTITCH_DEBUG").is_some() {
        eprintln!("flatstitch: using {toolkit} GUI - {why}");
    }
    let Some(bin) = toolkit_binary(toolkit) else {
        eprintln!(
            "flatstitch: {} not found next to flatstitch-gui",
            toolkit.binary()
        );
        return ExitCode::from(127);
    };
    // The same interface again when an update restarts the program.
    std::env::set_var("FLATSTITCH_GUI", toolkit.to_string());
    exec(&bin, &rest)
}

#[cfg(unix)]
fn exec(bin: &Path, args: &[String]) -> ExitCode {
    use std::os::unix::process::CommandExt;
    let err = Command::new(bin).args(args).exec();
    eprintln!("flatstitch: cannot start {}: {err}", bin.display());
    ExitCode::from(126)
}

#[cfg(not(unix))]
fn exec(bin: &Path, args: &[String]) -> ExitCode {
    match Command::new(bin).args(args).status() {
        Ok(s) => ExitCode::from(s.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(err) => {
            eprintln!("flatstitch: cannot start {}: {err}", bin.display());
            ExitCode::from(126)
        }
    }
}
