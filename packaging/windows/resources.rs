// Shared by the build.rs of flatstitch-cli, -launcher and -ui (included
// with `include!`): embeds packaging/windows/flatstitch.rc on Windows,
// does nothing elsewhere.

#[allow(dead_code)]
fn windows_resources(file_name: &str, description: &str) {
    println!("cargo:rerun-if-changed=../../packaging/windows");
    println!("cargo:rerun-if-env-changed=FLATSTITCH_NO_WINRES");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // Only for type-checking the Windows code from Linux without a
    // resource compiler; release builds must embed the resources.
    if std::env::var_os("FLATSTITCH_NO_WINRES").is_some() {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let num: Vec<String> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(3)
        .map(str::to_owned)
        .chain(std::iter::repeat("0".to_owned()))
        .take(4)
        .collect();
    let defines = [
        format!("FS_DESCRIPTION=\"{description}\""),
        format!("FS_FILENAME=\"{file_name}\""),
        format!("FS_VERSION=\"{version}\""),
        format!("FS_VERSION_NUM={}", num.join(",")),
    ];
    embed_resource::compile("../../packaging/windows/flatstitch.rc", &defines)
        .manifest_required()
        .expect("cannot embed Windows resources");
}
