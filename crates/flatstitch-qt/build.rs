//! Compiles the Qt Widgets half (cpp/) and the cxx bridge. Linux only:
//! elsewhere the binary is a stub and no Qt is looked for.

fn main() {
    println!("cargo:rerun-if-changed=src/qt.rs");
    println!("cargo:rerun-if-changed=cpp/window.cpp");
    println!("cargo:rerun-if-changed=cpp/window.h");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    let (includes, defines) = qt_flags();
    let mut b = cxx_build::bridge("src/qt.rs");
    b.file("cpp/window.cpp")
        .std("c++17")
        .flag_if_supported("-Wno-deprecated-declarations");
    for p in &includes {
        b.include(p);
    }
    for (k, v) in &defines {
        b.define(k, v.as_deref());
    }
    b.compile("flatstitch-qt-widgets");
}

type Defines = Vec<(String, Option<String>)>;

/// Include paths and defines for Qt 6 Widgets; also emits the link flags.
/// Qt 6.2 in Ubuntu 22.04 ships no pkg-config files, so without them the
/// paths are asked from qmake6 (falling back to the Debian multiarch
/// layout). `FLATSTITCH_QT_NO_PKG_CONFIG=1` forces that path (for testing).
fn qt_flags() -> (Vec<std::path::PathBuf>, Defines) {
    println!("cargo:rerun-if-env-changed=FLATSTITCH_QT_NO_PKG_CONFIG");
    if std::env::var_os("FLATSTITCH_QT_NO_PKG_CONFIG").is_none() {
        match pkg_config::Config::new()
            .atleast_version("6.2")
            .probe("Qt6Widgets")
        {
            Ok(qt) => return (qt.include_paths, qt.defines.into_iter().collect()),
            Err(e) => println!("cargo:warning=pkg-config has no Qt6Widgets ({e}); asking qmake6"),
        }
    }
    let query = |var: &str| -> Option<String> {
        ["qmake6", "/usr/lib/qt6/bin/qmake"].iter().find_map(|q| {
            let out = std::process::Command::new(q)
                .args(["-query", var])
                .output()
                .ok()?;
            let v = String::from_utf8(out.stdout).ok()?.trim().to_string();
            (out.status.success() && !v.is_empty()).then_some(v)
        })
    };
    let multiarch = || {
        let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let triple = match arch.as_str() {
            "x86_64" => "x86_64-linux-gnu",
            "aarch64" => "aarch64-linux-gnu",
            other => panic!("unknown Debian multiarch for {other}; install Qt6 pkg-config files"),
        };
        triple.to_string()
    };
    let headers =
        query("QT_INSTALL_HEADERS").unwrap_or_else(|| format!("/usr/include/{}/qt6", multiarch()));
    let libs = query("QT_INSTALL_LIBS").unwrap_or_else(|| format!("/usr/lib/{}", multiarch()));
    let root = std::path::PathBuf::from(&headers);
    assert!(
        root.join("QtWidgets").is_dir(),
        "Qt 6 Widgets development files (qt6-base-dev) are required: no {}/QtWidgets",
        headers
    );
    println!("cargo:rustc-link-search=native={libs}");
    for l in ["Qt6Widgets", "Qt6Gui", "Qt6Core"] {
        println!("cargo:rustc-link-lib={l}");
    }
    let includes = ["", "QtCore", "QtGui", "QtWidgets"]
        .iter()
        .map(|m| root.join(m))
        .collect();
    let defines = ["QT_CORE_LIB", "QT_GUI_LIB", "QT_WIDGETS_LIB"]
        .iter()
        .map(|d| (d.to_string(), None))
        .collect();
    (includes, defines)
}
