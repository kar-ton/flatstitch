//! Updates of flatstitch (TZ 2.1, О-3…О-7): asks GitHub for the latest
//! release, downloads this system's packages, checks their signatures and
//! installs them.
//!
//! Every package has a minisign signature whose trusted comment is the
//! file name, so the version and the system are signed too. The step that
//! installs checks again by itself: until then the downloaded files lie
//! in a folder other programs of the same user can write to.

mod install;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub use install::{detect, install, restart, run_helper, Done, HELPER_ARG};

/// Version of this program.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// Where releases are and who signs them. The variables are read when
/// compiling, for the test builds of П-12; releases never set them.
pub const OFFICIAL: Source<'static> = Source {
    releases: match option_env!("FLATSTITCH_UPDATE_RELEASES") {
        Some(url) => url,
        None => "https://github.com/kar-ton/flatstitch/releases",
    },
    key: match option_env!("FLATSTITCH_UPDATE_KEY") {
        Some(key) => key,
        None => include_str!("../flatstitch.pub"),
    },
};

/// Set by the Windows helper for the window it opens after a failure:
/// the reason, empty if the user refused.
pub const ERROR_VAR: &str = "FLATSTITCH_UPDATE_ERROR";

/// Larger than any package by far; stops an endless answer.
const MAX_BYTES: u64 = 300 << 20;

#[derive(Clone, Copy)]
pub struct Source<'a> {
    pub releases: &'a str,
    /// Minisign public key: the contents of the .pub file, or its last line.
    pub key: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// No connection, or the server's answer makes no sense.
    Download(String),
    /// The package is not the one the author signed under this name.
    Signature(String),
    Install(String),
    /// The user refused administrator rights.
    Cancelled,
}

impl Error {
    /// Details for the user; empty for [`Error::Cancelled`].
    pub fn text(&self) -> &str {
        match self {
            Error::Download(s) | Error::Signature(s) | Error::Install(s) => s,
            Error::Cancelled => "",
        }
    }
}

/// How this copy was installed, hence what to download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// Debian packages, for the system in the package version ("ubuntu24.04").
    Deb {
        packages: Vec<String>,
        system: String,
    },
    Msi,
    /// Portable or built by hand: the user downloads it.
    Manual,
}

impl Kind {
    fn files(&self, version: &str) -> Vec<String> {
        match self {
            // Names as GitHub gives them: "~" becomes ".".
            Kind::Deb { packages, system } => packages
                .iter()
                .map(|p| format!("{p}_{version}-1.{system}_amd64.deb"))
                .collect(),
            Kind::Msi => vec![format!("flatstitch-{version}-x64.msi")],
            Kind::Manual => Vec::new(),
        }
    }
}

/// `1.2.3` only: anything else, also a pre-release, is not offered.
fn parse(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|p| {
        let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| p.parse().ok()).flatten()
    });
    let v = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(v)
}

/// Is `offered` a release newer than `installed`?
pub fn is_newer(offered: &str, installed: &str) -> bool {
    let (base, pre) = match installed.split_once('-') {
        Some((base, _)) => (base, true),
        None => (installed, false),
    };
    match (parse(offered), parse(base)) {
        (Some(o), Some(i)) => o > i || (pre && o == i),
        _ => false,
    }
}

/// curl is part of Windows 10 and later; the Debian package depends on it.
fn curl(source: &Source, args: &[&str]) -> Result<Vec<u8>, Error> {
    let fail = |e: String| Error::Download(e);
    let mut cmd = if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        Command::new(Path::new(&root).join(r"System32\curl.exe"))
    } else {
        Command::new("curl")
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    // Plain http only for a test build's own server.
    let proto = if source.releases.starts_with("https:") {
        "=https"
    } else {
        "=http,https"
    };
    let out = cmd
        // -q comes first: no settings from the user's .curlrc.
        .args(["-q", "-sS", "-f", "--proto", proto, "--proto-redir", proto])
        .args([
            "--connect-timeout",
            "15",
            "--speed-limit",
            "1000",
            "--speed-time",
            "30",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| fail(format!("curl: {e}")))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(fail(String::from_utf8_lossy(&out.stderr).trim().to_owned()))
    }
}

/// The latest release if it is newer than `installed`.
pub fn check(source: &Source, installed: &str) -> Result<Option<String>, Error> {
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let url = format!("{}/latest", source.releases);
    // GitHub redirects to .../releases/tag/v<version>; pre-releases are
    // never "latest".
    let out = curl(
        source,
        &[
            "--max-time",
            "30",
            "-o",
            null,
            "-w",
            "%{redirect_url}",
            &url,
        ],
    )?;
    let target = String::from_utf8_lossy(&out);
    let Some((_, version)) = target.trim().rsplit_once("/tag/v") else {
        return Err(Error::Download(format!("{url}: {target:?}")));
    };
    Ok(is_newer(version, installed).then(|| version.to_owned()))
}

/// Check that `data` was signed by `key` under the name `name`.
fn verify(key: &str, name: &str, data: &[u8], signature: &str) -> Result<(), Error> {
    use minisign_verify::{PublicKey, Signature};
    let bad = |e: String| Error::Signature(format!("{name}: {e}"));
    let key = key.trim().lines().last().unwrap_or_default();
    let key = PublicKey::from_base64(key).map_err(|e| bad(e.to_string()))?;
    let sig = Signature::decode(signature).map_err(|e| bad(e.to_string()))?;
    key.verify(data, &sig, false)
        .map_err(|e| bad(e.to_string()))?;
    // Covered by the signature, checked just above.
    if sig.trusted_comment() != name {
        return Err(bad(format!("signed as {}", sig.trusted_comment())));
    }
    Ok(())
}

fn read(mut file: impl Read) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    file.by_ref().take(MAX_BYTES).read_to_end(&mut data)?;
    Ok(data)
}

fn signature_of(dir: &Path, name: &str) -> Result<String, Error> {
    std::fs::read_to_string(dir.join(format!("{name}.minisig")))
        .map_err(|e| Error::Signature(format!("{name}: {e}")))
}

/// A new folder in the temporary one; fails rather than use an existing one.
fn new_folder() -> std::io::Result<PathBuf> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let name = format!(
        "flatstitch-update-{}-{}",
        std::process::id(),
        now.as_nanos()
    );
    let dir = std::env::temp_dir().join(name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    }
    #[cfg(not(unix))]
    std::fs::create_dir(&dir)?;
    Ok(dir)
}

/// Download and verify the packages of `version`; returns their folder.
pub fn download(source: &Source, kind: &Kind, version: &str) -> Result<PathBuf, Error> {
    let dir = new_folder().map_err(|e| Error::Download(e.to_string()))?;
    let fetch = |name: &str| {
        let url = format!("{}/download/v{version}/{name}", source.releases);
        let path = dir.join(name).display().to_string();
        let max = MAX_BYTES.to_string();
        curl(source, &["-L", "--max-filesize", &max, "-o", &path, &url])
    };
    let all = || {
        for name in kind.files(version) {
            fetch(&format!("{name}.minisig"))?;
            fetch(&name)?;
            let file = std::fs::File::open(dir.join(&name));
            let data = file
                .and_then(read)
                .map_err(|e| Error::Download(e.to_string()))?;
            verify(source.key, &name, &data, &signature_of(&dir, &name)?)?;
        }
        Ok(())
    };
    match all() {
        Ok(()) => Ok(dir),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    const KEY: &str = include_str!("../tests/data/test.pub");
    const PACKAGE: &[u8] = include_bytes!("../tests/data/package");
    const GOOD: &str = include_str!("../tests/data/good.minisig");
    const NAME: &str = "flatstitch-9.9.9-x64.msi";

    #[test]
    fn only_newer_releases_are_offered() {
        for (offered, installed, want) in [
            ("2.1.1", "2.1.0", true),
            ("2.10.0", "2.9.9", true),
            ("3.0.0", "2.9.9", true),
            ("2.1.0", "2.1.0", false),
            ("2.0.9", "2.1.0", false),
            ("2.1.0", "2.1.0-alpha.1", true),
            ("2.0.0", "2.1.0-alpha.1", false),
            ("2.2.0-beta.1", "2.1.0", false),
            ("2.2", "2.1.0", false),
            ("2.2.0.1", "2.1.0", false),
            ("2.+2.0", "2.1.0", false),
            ("", "2.1.0", false),
            ("2.2.0/../x", "2.1.0", false),
        ] {
            assert_eq!(is_newer(offered, installed), want, "{offered} {installed}");
        }
    }

    #[test]
    fn signature_covers_contents_name_and_key() {
        verify(KEY, NAME, PACKAGE, GOOD).unwrap();
        let mut changed = PACKAGE.to_vec();
        changed[3] ^= 1;
        let refused = |data: &[u8], sig: &str, what: &str| {
            let r = verify(KEY, NAME, data, sig);
            assert!(matches!(r, Err(Error::Signature(_))), "{what}: {r:?}");
        };
        refused(&changed, GOOD, "changed package");
        refused(&PACKAGE[..10], GOOD, "cut package");
        refused(PACKAGE, "", "no signature");
        let s = include_str!("../tests/data/foreign-key.minisig");
        refused(PACKAGE, s, "another key");
        let s = include_str!("../tests/data/other-version.minisig");
        refused(PACKAGE, s, "another version");
        let s = include_str!("../tests/data/other-system.minisig");
        refused(PACKAGE, s, "another system");
        let s = include_str!("../tests/data/forged-comment.minisig");
        refused(PACKAGE, s, "name changed after signing");
    }

    #[test]
    fn built_in_key_is_valid() {
        let r = verify(OFFICIAL.key, NAME, PACKAGE, GOOD);
        // Signed by the test key: refused for that, not for a bad key.
        let Err(Error::Signature(e)) = r else {
            panic!("{r:?}")
        };
        assert!(e.contains("different"), "{e}");
    }

    /// A server answering each path with a fixed raw response.
    fn serve(routes: Vec<(String, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let path = request.split(' ').nth(1).unwrap_or_default();
                let answer = routes.iter().find(|r| r.0 == path).map(|r| r.1.clone());
                let none = b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec();
                let _ = reader.into_inner().write_all(&answer.unwrap_or(none));
            }
        });
        url
    }

    fn ok(body: &[u8], length: usize) -> Vec<u8> {
        let mut v =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
                .into_bytes();
        v.extend_from_slice(body);
        v
    }

    fn source(url: &str) -> Source<'_> {
        Source {
            releases: url,
            key: KEY,
        }
    }

    #[test]
    fn latest_release_comes_from_the_redirect() {
        let to = |tag: &str| {
            let r =
                format!("HTTP/1.1 302 Found\r\nLocation: /tag/{tag}\r\nContent-Length: 0\r\n\r\n");
            serve(vec![("/latest".into(), r.into_bytes())])
        };
        let url = to("v9.9.9");
        assert_eq!(check(&source(&url), "2.1.0"), Ok(Some("9.9.9".into())));
        assert_eq!(check(&source(&url), "9.9.9"), Ok(None));
        let url = to("v9.9.9-beta.1");
        assert_eq!(check(&source(&url), "2.1.0"), Ok(None));
        let url = serve(Vec::new());
        assert!(matches!(
            check(&source(&url), "2.1.0"),
            Err(Error::Download(_))
        ));
        // Nothing listens there: no internet.
        let r = check(&source("http://127.0.0.1:1"), "2.1.0");
        assert!(matches!(r, Err(Error::Download(_))), "{r:?}");
    }

    #[test]
    fn download_keeps_only_a_whole_signed_package() {
        let at = |p: &str| format!("/download/v9.9.9/{NAME}{p}");
        let sig = (at(".minisig"), ok(GOOD.as_bytes(), GOOD.len()));
        let url = serve(vec![sig.clone(), (at(""), ok(PACKAGE, PACKAGE.len()))]);
        let dir = download(&source(&url), &Kind::Msi, "9.9.9").unwrap();
        assert_eq!(std::fs::read(dir.join(NAME)).unwrap(), PACKAGE);
        std::fs::remove_dir_all(dir).unwrap();

        // The connection breaks half way.
        let url = serve(vec![
            sig.clone(),
            (at(""), ok(&PACKAGE[..9], PACKAGE.len())),
        ]);
        let r = download(&source(&url), &Kind::Msi, "9.9.9");
        assert!(matches!(r, Err(Error::Download(_))), "{r:?}");

        let url = serve(vec![sig, (at(""), ok(b"something else", 14))]);
        let r = download(&source(&url), &Kind::Msi, "9.9.9");
        assert!(matches!(r, Err(Error::Signature(_))), "{r:?}");
    }

    #[test]
    fn package_names_match_the_release() {
        let deb = Kind::Deb {
            packages: vec!["flatstitch".into(), "flatstitch-gtk".into()],
            system: "ubuntu24.04".into(),
        };
        assert_eq!(
            deb.files("2.1.1"),
            [
                "flatstitch_2.1.1-1.ubuntu24.04_amd64.deb",
                "flatstitch-gtk_2.1.1-1.ubuntu24.04_amd64.deb"
            ]
        );
        assert_eq!(Kind::Msi.files("2.1.1"), ["flatstitch-2.1.1-x64.msi"]);
    }
}
