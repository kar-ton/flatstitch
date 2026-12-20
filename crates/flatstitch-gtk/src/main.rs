//! `flatstitch-gtk`: the GTK 4 interface, chosen by the launcher on
//! GNOME-family desktops (TZ §4). Linux only; all behaviour lives in
//! `flatstitch_app::Controller`, this file only builds widgets.

#[cfg(target_os = "linux")]
mod gtk_ui;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    gtk_ui::main()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("flatstitch-gtk is only built for Linux");
    std::process::ExitCode::from(1)
}
