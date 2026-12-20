//! `flatstitch-qt`: the Qt 6 Widgets interface, chosen by the launcher on
//! KDE Plasma and LXQt (TZ §4). The widgets are C++ (cpp/window.cpp);
//! every decision is made by `flatstitch_app::Controller` (src/qt.rs).

#[cfg(target_os = "linux")]
mod qt;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    qt::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("flatstitch-qt is only built for Linux");
    std::process::ExitCode::from(1)
}
