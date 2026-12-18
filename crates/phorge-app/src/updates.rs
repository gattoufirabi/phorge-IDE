//! Update check: asks GitHub for Phorge's latest release (with curl, like
//! the plugin index) and picks the download for this platform.

use std::process::Command;

use serde_json::Value;

/// Where releases are published.
pub const REPO: &str = "gattoufirabi/phorge-IDE";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// `0.2.0`, without the `v`.
    pub version: String,
    /// The release page.
    pub page: String,
    /// The file to download for this platform, if the release has one.
    pub download: Option<String>,
}

/// The release in a GitHub `releases/latest` answer.
pub fn parse_latest(json: &str, os: &str) -> Result<Release, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("unexpected answer: {e}"))?;
    let tag = v["tag_name"].as_str().ok_or("no tag_name in the answer")?;
    let page = v["html_url"].as_str().unwrap_or_default().to_owned();
    let assets: Vec<(&str, &str)> = v["assets"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| Some((x["name"].as_str()?, x["browser_download_url"].as_str()?)))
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
            .map(|(_, url)| (*url).to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = r#"{
        "tag_name": "v0.2.0",
        "html_url": "https://github.com/gattoufirabi/phorge-IDE/releases/tag/v0.2.0",
        "assets": [
            {"name": "phorge-0.2.0-windows-x64.zip", "browser_download_url": "https://x/zip"},
            {"name": "phorge-0.2.0-windows-x64-setup.exe", "browser_download_url": "https://x/setup"},
            {"name": "phorge-0.2.0-windows-x64-setup.exe.sha256", "browser_download_url": "https://x/sha"},
            {"name": "phorge_0.2.0_amd64.deb", "browser_download_url": "https://x/deb"},
            {"name": "Phorge-0.2.0-x86_64.AppImage", "browser_download_url": "https://x/appimage"}
        ]
    }"#;

    #[test]
    fn picks_the_platform_download() {
        let w = parse_latest(ANSWER, "windows").unwrap();
        assert_eq!(w.version, "0.2.0");
        assert_eq!(w.download.as_deref(), Some("https://x/setup"));
        assert!(w.page.ends_with("/v0.2.0"));
        let l = parse_latest(ANSWER, "linux").unwrap();
        assert_eq!(l.download.as_deref(), Some("https://x/appimage"));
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
