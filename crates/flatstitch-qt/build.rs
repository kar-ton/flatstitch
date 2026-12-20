//! Compiles the Qt Widgets half (cpp/) and the cxx bridge. Linux only:
//! elsewhere the binary is a stub and no Qt is looked for.

fn main() {
    println!("cargo:rerun-if-changed=src/qt.rs");
    println!("cargo:rerun-if-changed=cpp/window.cpp");
    println!("cargo:rerun-if-changed=cpp/window.h");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let qt = pkg_config::Config::new()
        .atleast_version("6.2")
        .probe("Qt6Widgets")
        .expect("Qt 6 Widgets development files (qt6-base-dev) are required");
    let mut b = cxx_build::bridge("src/qt.rs");
    b.file("cpp/window.cpp")
        .std("c++17")
        .flag_if_supported("-Wno-deprecated-declarations");
    for p in &qt.include_paths {
        b.include(p);
    }
    for (k, v) in &qt.defines {
        b.define(k, v.as_deref());
    }
    b.compile("flatstitch-qt-widgets");
}
