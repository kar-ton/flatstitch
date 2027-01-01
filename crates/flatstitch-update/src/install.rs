//! Installing what [`crate::download`] fetched. The work is done by
//! `flatstitch-gui --install-update` ([`run_helper`]): on Linux as root
//! through pkexec, on Windows as a copy outside the program's folder,
//! because the installer replaces the files in it.

use std::path::Path;
use std::process::Command;

use crate::{is_newer, read, signature_of, verify, Error, Kind, CURRENT, OFFICIAL};

/// First argument of `flatstitch-gui` that means [`run_helper`].
pub const HELPER_ARG: &str = "--install-update";

/// What the window does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    /// Installed; the new version runs after a restart.
    Installed,
    /// The installer waits for this program to exit.
    Exit,
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Install(e.to_string())
}

/// Check again and refuse anything but a newer version.
fn verify_again(
    key: &str,
    installed: &str,
    version: &str,
    name: &str,
    data: &[u8],
    dir: &Path,
) -> Result<(), Error> {
    if !is_newer(version, installed) {
        return Err(failed(format!("{version} is not newer than {installed}")));
    }
    verify(key, name, data, &signature_of(dir, name)?)
}

#[cfg(not(windows))]
mod system {
    use super::*;
    use std::path::PathBuf;
    use std::process::Stdio;

    const PKEXEC: &str = "/usr/bin/pkexec";
    const HELPER: &str = "/usr/bin/flatstitch-gui";

    /// `dpkg-query` lines "package version status" to what is installed.
    pub(super) fn parse_dpkg(text: &str) -> Kind {
        let mut packages = Vec::new();
        let mut system = String::new();
        for line in text.lines() {
            let mut f = line.split(' ');
            if let (Some(p), Some(v), Some("installed")) = (f.next(), f.next(), f.next()) {
                packages.push(p.to_owned());
                system = v.rsplit_once('~').map_or("", |s| s.1).to_owned();
            }
        }
        let known = |b: u8| b.is_ascii_alphanumeric() || b == b'.';
        // "alpha.1-1": a package built by hand, without a system.
        if packages.iter().any(|p| p == "flatstitch")
            && !system.is_empty()
            && system.bytes().all(known)
        {
            Kind::Deb { packages, system }
        } else {
            Kind::Manual
        }
    }

    pub fn detect() -> Kind {
        let ours = std::env::current_exe().is_ok_and(|p| p.starts_with("/usr"));
        if !ours || !cfg!(target_arch = "x86_64") || !Path::new(PKEXEC).exists() {
            return Kind::Manual;
        }
        // Exits with 1 when one of them is unknown, but lists the others.
        Command::new("/usr/bin/dpkg-query")
            .args(["-W", "-f", "${Package} ${Version} ${db:Status-Status}\n"])
            .args(["flatstitch", "flatstitch-gtk", "flatstitch-qt"])
            .stderr(Stdio::null())
            .output()
            .map_or(Kind::Manual, |o| {
                parse_dpkg(&String::from_utf8_lossy(&o.stdout))
            })
    }

    pub fn install(version: &str, dir: &Path) -> Result<Done, Error> {
        let out = Command::new(PKEXEC)
            .args([HELPER, HELPER_ARG, version])
            .arg(dir)
            .stdin(Stdio::null())
            .output();
        let _ = std::fs::remove_dir_all(dir);
        let out = out.map_err(failed)?;
        match out.status.code() {
            Some(0) => Ok(Done::Installed),
            // pkexec: the password dialog was closed.
            Some(126) => Err(Error::Cancelled),
            _ => Err(failed(String::from_utf8_lossy(&out.stderr).trim())),
        }
    }

    /// Copy the packages from `from` to `to`, which only we can write to,
    /// and check the copies.
    fn stage(
        key: &str,
        installed: &str,
        kind: &Kind,
        version: &str,
        from: &Path,
        to: &Path,
    ) -> Result<Vec<PathBuf>, Error> {
        let mut staged = Vec::new();
        for name in kind.files(version) {
            let data = std::fs::File::open(from.join(&name))
                .and_then(read)
                .map_err(failed)?;
            verify_again(key, installed, version, &name, &data, from)?;
            let path = to.join(&name);
            std::fs::write(&path, data).map_err(failed)?;
            staged.push(path);
        }
        if staged.is_empty() {
            return Err(failed("flatstitch is not installed from its packages"));
        }
        Ok(staged)
    }

    /// As root: take the packages out of the user's reach, then check.
    pub fn helper(version: &str, from: &Path) -> Result<(), Error> {
        let kind = detect();
        let dir = crate::new_folder().map_err(failed)?;
        let all = || {
            let packages = stage(OFFICIAL.key, CURRENT, &kind, version, from, &dir)?;
            let mut apt = Command::new("/usr/bin/apt-get");
            apt.args(["install", "-y", "-q", "-o", "DPkg::Lock::Timeout=120"])
                .env("DEBIAN_FRONTEND", "noninteractive")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .args(packages);
            let status = apt.status().map_err(failed)?;
            status
                .success()
                .then_some(())
                .ok_or_else(|| failed(format!("apt-get: {status}")))
        };
        let result = all();
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// П-11 at the step that runs as root: whatever lies in the
        /// user's folder, only the author's package gets through.
        #[test]
        fn only_the_signed_package_is_staged() {
            const KEY: &str = include_str!("../tests/data/test.pub");
            const PACKAGE: &[u8] = include_bytes!("../tests/data/package");
            const GOOD: &str = include_str!("../tests/data/good.minisig");
            const NAME: &str = "flatstitch-9.9.9-x64.msi";
            let try_it = |installed: &str, version: &str, data: &[u8], sig: &str| {
                let (from, to) = (crate::new_folder().unwrap(), crate::new_folder().unwrap());
                let name = Kind::Msi.files(version).remove(0);
                std::fs::write(from.join(&name), data).unwrap();
                std::fs::write(from.join(format!("{name}.minisig")), sig).unwrap();
                let r = stage(KEY, installed, &Kind::Msi, version, &from, &to);
                let left = std::fs::read_dir(&to).unwrap().count();
                let copy = std::fs::read(to.join(NAME)).ok();
                std::fs::remove_dir_all(from).unwrap();
                std::fs::remove_dir_all(to).unwrap();
                (r.is_ok(), left, copy)
            };
            let good = try_it("2.1.0", "9.9.9", PACKAGE, GOOD);
            assert_eq!(good, (true, 1, Some(PACKAGE.to_vec())));
            let refused = (false, 0, None);
            let foreign = include_str!("../tests/data/foreign-key.minisig");
            let version = include_str!("../tests/data/other-version.minisig");
            let system = include_str!("../tests/data/other-system.minisig");
            for (what, got) in [
                ("changed", try_it("2.1.0", "9.9.9", b"changed", GOOD)),
                ("foreign key", try_it("2.1.0", "9.9.9", PACKAGE, foreign)),
                ("other version", try_it("2.1.0", "9.9.9", PACKAGE, version)),
                ("other system", try_it("2.1.0", "9.9.9", PACKAGE, system)),
                ("renamed", try_it("2.1.0", "9.9.10", PACKAGE, GOOD)),
                ("same version", try_it("9.9.9", "9.9.9", PACKAGE, GOOD)),
                ("older", try_it("10.0.0", "9.9.9", PACKAGE, GOOD)),
            ] {
                assert_eq!(got, refused, "{what}");
            }
        }

        #[test]
        fn installed_packages_and_their_system() {
            let deb = |packages: &[&str], system: &str| Kind::Deb {
                packages: packages.iter().map(|p| p.to_string()).collect(),
                system: system.into(),
            };
            let two = "flatstitch 2.1.0-1~ubuntu24.04 installed\n\
                       flatstitch-gtk 2.1.0-1~ubuntu24.04 installed\n\
                       flatstitch-qt 2.0.0-1~deb12 config-files\n";
            let want = deb(&["flatstitch", "flatstitch-gtk"], "ubuntu24.04");
            assert_eq!(parse_dpkg(two), want);
            let pre = "flatstitch 2.1.0~beta.1-1~deb12 installed\n";
            assert_eq!(parse_dpkg(pre), deb(&["flatstitch"], "deb12"));
            for by_hand in [
                "",
                "flatstitch 2.1.0-1 installed\n",
                "flatstitch 2.1.0~beta.1-1 installed\n",
                "flatstitch 2.1.0-1~../x installed\n",
                "flatstitch-gtk 2.1.0-1~deb12 installed\n",
            ] {
                assert_eq!(parse_dpkg(by_hand), Kind::Manual, "{by_hand}");
            }
        }
    }
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;

    /// Only the .msi installs this file (flatstitch.wxs), not the .zip.
    const MARKER: &str = "installed-by-msi.txt";
    const GUI: &str = "flatstitch-gui.exe";

    fn program_folder() -> Option<std::path::PathBuf> {
        Some(std::env::current_exe().ok()?.parent()?.to_path_buf())
    }

    pub fn detect() -> Kind {
        match program_folder() {
            Some(d) if d.join(MARKER).is_file() => Kind::Msi,
            _ => Kind::Manual,
        }
    }

    pub fn install(version: &str, dir: &Path) -> Result<Done, Error> {
        let folder = program_folder().ok_or_else(|| failed("no program folder"))?;
        // shortcut: this copy stays in the temporary folder, a running
        // program cannot delete itself; clean it up if it ever matters.
        let helper = dir.join("flatstitch-update.exe");
        std::fs::copy(folder.join(GUI), &helper).map_err(failed)?;
        let child = Command::new(helper)
            .args([HELPER_ARG, version])
            .arg(dir)
            .arg(folder)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        // The pipe closes when this program exits: that is the signal.
        std::mem::forget(child);
        Ok(Done::Exit)
    }

    /// Wait for the window to close, install, open the window again.
    pub fn helper(version: &str, dir: &Path, folder: &Path) -> Result<(), Error> {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        // flatstitch-gui.exe ends a moment after the window it started.
        std::thread::sleep(std::time::Duration::from_secs(1));
        let name = Kind::Msi.files(version).remove(0);
        let msi = dir.join(&name);
        let result = run_msi(version, dir, folder, &name, &msi);
        let _ = std::fs::remove_file(msi);
        let mut gui = Command::new(folder.join(GUI));
        // Inherited from the window if that one was opened after a failure.
        gui.env_remove(crate::ERROR_VAR);
        if let Err(e) = &result {
            gui.env(crate::ERROR_VAR, e.text());
        }
        gui.current_dir(folder).spawn().map_err(failed)?;
        result
    }

    fn run_msi(
        version: &str,
        dir: &Path,
        folder: &Path,
        name: &str,
        path: &Path,
    ) -> Result<(), Error> {
        const FILE_SHARE_READ: u32 = 1;
        // Nobody can change or replace the file until `msi` is dropped.
        let msi = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .map_err(failed)?;
        let data = read(&msi).map_err(failed)?;
        verify_again(OFFICIAL.key, CURRENT, version, name, &data, dir)?;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let status = Command::new(Path::new(&root).join(r"System32\msiexec.exe"))
            // msiexec has its own quoting: INSTALLFOLDER="C:\...".
            .raw_arg(format!(
                "/i \"{}\" /passive /norestart INSTALLFOLDER=\"{}\"",
                path.display(),
                folder.display()
            ))
            .status()
            .map_err(failed)?;
        drop(msi);
        match status.code() {
            // 3010: files in use are replaced at the next restart.
            Some(0 | 3010) => Ok(()),
            Some(1602) => Err(Error::Cancelled),
            code => Err(failed(format!("msiexec: {}", code.unwrap_or(-1)))),
        }
    }
}

/// Start the installed program again.
pub fn restart() -> std::io::Result<()> {
    // Not `current_exe`: the package has replaced that file.
    Command::new("/usr/bin/flatstitch-gui").spawn().map(drop)
}

pub use system::{detect, install};

/// `flatstitch-gui --install-update ...`; `args` are those after it.
pub fn run_helper(args: &[String]) -> Result<(), Error> {
    match args {
        #[cfg(not(windows))]
        [version, dir] => system::helper(version, Path::new(dir)),
        #[cfg(windows)]
        [version, dir, folder] => system::helper(version, Path::new(dir), Path::new(folder)),
        _ => Err(failed("wrong arguments")),
    }
}
