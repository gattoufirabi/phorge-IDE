//! Updates: asks GitHub for Phorge's latest release (with curl, like the
//! plugin index), downloads the file for this platform, checks its SHA-256
//! and starts the installation once Phorge closes.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Where releases are published.
pub const REPO: &str = "gattoufirabi/phorge-IDE";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// `0.2.0`, without the `v`.
    pub version: String,
    /// The release page.
    pub page: String,
    /// The file to download for this platform, if the release has one.
    pub download: Option<Download>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Download {
    pub url: String,
    pub size: u64,
    /// Lowercase hex, as published by GitHub; without it Phorge does not
    /// install the file itself.
    pub sha256: Option<String>,
}

/// Answers one request with `body`; returns the address.
#[cfg(test)]
pub fn serve(body: &'static str) -> String {
    use std::io::Write;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/p-setup.exe", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let _ = s.read(&mut [0u8; 4096]);
        let _ = write!(
            s,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    });
    url
}

/// How this copy of Phorge can update itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// Installed on Windows by the setup: run the new one.
    Setup,
    /// Running from this AppImage: replace it.
    AppImage(PathBuf),
}

/// `None` for the portable zip, a Linux package or a build of one's own.
pub fn method() -> Option<Method> {
    if cfg!(windows) {
        let exe = std::env::current_exe().ok()?;
        return exe
            .with_file_name("unins000.exe")
            .is_file()
            .then_some(Method::Setup);
    }
    let image = PathBuf::from(std::env::var_os("APPIMAGE")?);
    image.is_file().then_some(Method::AppImage(image))
}

impl Release {
    /// The file `method` installs, when it can be verified.
    pub fn installable(&self, method: &Method) -> Option<&Download> {
        let d = self.download.as_ref()?;
        let suffix = match method {
            Method::Setup => "-setup.exe",
            Method::AppImage(_) => ".AppImage",
        };
        let ours = format!("https://github.com/{REPO}/releases/download/");
        (d.url.starts_with(&ours) && d.url.ends_with(suffix) && d.sha256.is_some()).then_some(d)
    }
}

/// The release in a GitHub `releases/latest` answer.
pub fn parse_latest(json: &str, os: &str) -> Result<Release, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("unexpected answer: {e}"))?;
    let tag = v["tag_name"].as_str().ok_or("no tag_name in the answer")?;
    let page = v["html_url"].as_str().unwrap_or_default().to_owned();
    let assets: Vec<(&str, Download)> = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let sha256 = x["digest"]
                        .as_str()
                        .and_then(|d| d.strip_prefix("sha256:"))
                        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                        .map(str::to_ascii_lowercase);
                    Some((
                        x["name"].as_str()?,
                        Download {
                            url: x["browser_download_url"].as_str()?.to_owned(),
                            size: x["size"].as_u64().unwrap_or(0),
                            sha256,
                        },
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    // Preferred file per platform, in order.
    let wanted: &[&str] = match os {
        "windows" => &["-setup.exe", "-windows-x64.zip"],
        "linux" => &[".AppImage", "_amd64.deb", "-linux-x86_64.tar.gz"],
        _ => &[],
    };
    let download = wanted.iter().find_map(|suffix| {
        assets
            .iter()
            .find(|(name, _)| name.ends_with(suffix))
            .map(|(_, d)| d.clone())
    });
    Ok(Release {
        version: tag.trim_start_matches('v').to_owned(),
        page,
        download,
    })
}

/// Whether `latest` is newer than `current` (`0.10.0` > `0.9.1`).
pub fn is_newer(latest: &str, current: &str) -> bool {
    crate::toolchains::cmp_versions(latest, current) == std::cmp::Ordering::Greater
}

/// Asks GitHub for the latest release. Blocking (run it on a thread).
pub fn latest() -> Result<Release, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--max-time",
        "20",
        "-H",
        "Accept: application/vnd.github+json",
        "-A",
        "phorge-update-check",
        &url,
    ]);
    crate::tasks::no_window(&mut cmd);
    let out = cmd.output().map_err(|e| format!("cannot run curl: {e}"))?;
    if !out.status.success() {
        return Err("could not reach GitHub".into());
    }
    parse_latest(&String::from_utf8_lossy(&out.stdout), std::env::consts::OS)
}

fn sha256(file: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(file)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match f.read(&mut buf)? {
            0 => break,
            n => h.update(&buf[..n]),
        }
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn verify(file: &Path, expected: &str) -> Result<(), String> {
    let got = sha256(file).map_err(|e| format!("cannot read the download: {e}"))?;
    if got == expected {
        Ok(())
    } else {
        Err("the downloaded file does not match its published checksum".into())
    }
}

/// Downloads `d` to `to` and verifies it. Blocking (run it on a thread);
/// stops when `cancel` is set. No file is left behind on failure.
pub fn fetch(d: &Download, to: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let expected = d.sha256.as_deref().ok_or("no checksum was published")?;
    let done = fetch_file(&d.url, to, cancel).and_then(|()| verify(to, expected));
    if done.is_err() {
        let _ = std::fs::remove_file(to);
    }
    done
}

fn fetch_file(url: &str, to: &Path, cancel: &AtomicBool) -> Result<(), String> {
    if let Some(dir) = to.parent() {
        // Earlier downloads; one that is being installed is locked and stays.
        if let Ok(old) = std::fs::read_dir(dir) {
            for f in old.flatten() {
                let _ = std::fs::remove_file(f.path());
            }
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create a folder: {e}"))?;
    }
    // The tests use a local server.
    let proto = if cfg!(test) { "=http,https" } else { "=https" };
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--proto", proto, "--proto-redir", proto])
        .args(["--connect-timeout", "20", "--max-time", "1800"])
        .args(["-A", "phorge-update", "-o"])
        .arg(to)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    crate::tasks::no_window(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format!("cannot run curl: {e}"))?;
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(_)) => return Err("the download failed".into()),
            Ok(None) if cancel.load(Ordering::Relaxed) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("cancelled".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("the download failed: {e}")),
        }
    }
}

/// Installs the downloaded `file` and opens the new version. To be called
/// when Phorge is closing: the setup replaces the running program.
pub fn install(method: &Method, file: &Path, expected: &str) -> Result<(), String> {
    // Again: time has passed since the download.
    verify(file, expected)?;
    match method {
        Method::Setup => run_setup(file).map_err(|e| format!("cannot start the setup: {e}")),
        Method::AppImage(image) => {
            replace(image, file).map_err(|e| format!("cannot replace the AppImage: {e}"))?;
            Command::new(image)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("cannot open the new version: {e}"))
        }
    }
}

/// Shows only the progress, keeps the choices of the first installation and
/// reopens Phorge (`/relaunch` is ours: see `scripts/build-windows.ps1`).
#[cfg(windows)]
const SETUP_ARGS: &str = "/SILENT /SP- /NORESTART /relaunch=1";

#[cfg(windows)]
fn run_setup(file: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    // `start` lets Windows ask for administrator rights when needed.
    let mut cmd = Command::new("cmd");
    cmd.raw_arg(format!(
        "/D /C start \"\" \"{}\" {SETUP_ARGS}",
        file.display()
    ));
    if let Some(dir) = file.parent() {
        cmd.current_dir(dir);
    }
    crate::tasks::no_window(&mut cmd);
    cmd.spawn().map(|_| ())
}

#[cfg(not(windows))]
fn run_setup(_: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Puts `new` in the place of `old` in one step, runnable.
fn replace(old: &Path, new: &Path) -> std::io::Result<()> {
    let mut name = std::ffi::OsString::from(".");
    name.push(old.file_name().unwrap_or_default());
    name.push(".new");
    let beside = old.with_file_name(name);
    let done = std::fs::copy(new, &beside).and_then(|_| {
        #[cfg(unix)]
        std::fs::set_permissions(&beside, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        std::fs::rename(&beside, old)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&beside);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    const HELLO: &str = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("phorge upd {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_verified_files_are_kept() {
        let d = dir("fetch");
        let to = d.join("sub").join("new.exe");
        let never = AtomicBool::new(false);
        let get = |sha: Option<&str>| Download {
            url: serve("hello"),
            size: 5,
            sha256: sha.map(str::to_owned),
        };
        fetch(&get(Some(HELLO)), &to, &never).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"hello");
        let e = fetch(&get(Some(&"0".repeat(64))), &to, &never).unwrap_err();
        assert!(e.contains("checksum"), "{e}");
        assert!(!to.exists(), "a file that does not match is removed");
        assert!(fetch(&get(None), &to, &never).is_err());
        let stopped = AtomicBool::new(true);
        assert_eq!(
            fetch(&get(Some(HELLO)), &to, &stopped).unwrap_err(),
            "cancelled"
        );
        // Changed after the download: refused before anything is installed.
        std::fs::write(&to, "other").unwrap();
        assert!(install(&Method::Setup, &to, HELLO).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn replaces_an_appimage() {
        let d = dir("image");
        let (old, new) = (d.join("Phorge.AppImage"), d.join("new"));
        std::fs::write(&old, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        replace(&old, &new).unwrap();
        assert_eq!(std::fs::read(&old).unwrap(), b"new");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&old).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(d);
    }

    /// A small program in the place of the setup notes its arguments.
    #[cfg(windows)]
    #[test]
    fn starts_the_setup() {
        let d = dir("setup & co");
        let (src, exe, out) = (d.join("s.rs"), d.join("s-setup.exe"), d.join("args.txt"));
        std::fs::write(
            &src,
            "#![windows_subsystem = \"windows\"]\nfn main() { \
             let a: Vec<String> = std::env::args().skip(1).collect(); \
             std::fs::write(\"args.tmp\", a.join(\" \")).unwrap(); \
             std::fs::rename(\"args.tmp\", \"args.txt\").unwrap(); }",
        )
        .unwrap();
        let built = Command::new("rustc")
            .args(["--edition", "2021", "-o"])
            .arg(&exe)
            .arg(&src)
            .status()
            .unwrap();
        assert!(built.success());
        install(&Method::Setup, &exe, &sha256(&exe).unwrap()).unwrap();
        for _ in 0..100 {
            if out.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(std::fs::read_to_string(&out).unwrap(), SETUP_ARGS);
        std::thread::sleep(Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn installs_only_verifiable_files_of_the_project() {
        let release = |url: &str, sha: bool| Release {
            version: "9.0.0".into(),
            page: String::new(),
            download: Some(Download {
                url: url.into(),
                size: 1,
                sha256: sha.then(|| HELLO.to_owned()),
            }),
        };
        let base = format!("https://github.com/{REPO}/releases/download/v9.0.0/");
        let setup = format!("{base}p-setup.exe");
        assert!(release(&setup, true).installable(&Method::Setup).is_some());
        assert!(release(&setup, false).installable(&Method::Setup).is_none());
        let zip = format!("{base}p-windows-x64.zip");
        assert!(release(&zip, true).installable(&Method::Setup).is_none());
        let other = "https://example.com/p-setup.exe";
        assert!(release(other, true).installable(&Method::Setup).is_none());
    }

    const ANSWER: &str = r#"{
        "tag_name": "v0.2.0",
        "html_url": "https://github.com/gattoufirabi/phorge-IDE/releases/tag/v0.2.0",
        "assets": [
            {"name": "phorge-0.2.0-windows-x64.zip", "browser_download_url": "https://x/zip"},
            {"name": "phorge-0.2.0-windows-x64-setup.exe", "browser_download_url": "https://x/setup",
             "size": 7, "digest": "sha256:2CF24DBA5FB0A30E26E83B2AC5B9E29E1B161E5C1FA7425E73043362938B9824"},
            {"name": "phorge-0.2.0-windows-x64-setup.exe.sha256", "browser_download_url": "https://x/sha"},
            {"name": "phorge_0.2.0_amd64.deb", "browser_download_url": "https://x/deb"},
            {"name": "Phorge-0.2.0-x86_64.AppImage", "browser_download_url": "https://x/appimage"}
        ]
    }"#;

    #[test]
    fn picks_the_platform_download() {
        let w = parse_latest(ANSWER, "windows").unwrap();
        assert_eq!(w.version, "0.2.0");
        let d = w.download.unwrap();
        assert_eq!((d.url.as_str(), d.size), ("https://x/setup", 7));
        assert_eq!(d.sha256.as_deref(), Some(HELLO));
        assert!(w.page.ends_with("/v0.2.0"));
        let l = parse_latest(ANSWER, "linux").unwrap();
        let d = l.download.unwrap();
        assert_eq!((d.url.as_str(), d.sha256), ("https://x/appimage", None));
        let m = parse_latest(ANSWER, "macos").unwrap();
        assert_eq!(m.download, None, "no macOS build: the release page instead");
        assert!(parse_latest("{\"message\":\"Not Found\"}", "windows").is_err());
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.3"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
    }
}
