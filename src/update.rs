//! Checks GitHub Releases for a newer version of the launcher in the background.

use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use eframe::egui;
use serde::Deserialize;

const REPO: &str = "rcvv11/dota-skins-launcher";
const API_URL: &str = "https://api.github.com/repos/rcvv11/dota-skins-launcher/releases/latest";
const RELEASES_URL: &str = "https://github.com/rcvv11/dota-skins-launcher/releases/latest";

/// Current launcher version baked in at build time (CI sets it from the git tag `v*`).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub url: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// Starts a one-shot background check against GitHub Releases.
/// Silently yields `None` on network errors or when the current build is already up to date.
pub fn spawn_check(ctx: egui::Context) -> Receiver<Option<Release>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            let result = fetch_newer(CURRENT_VERSION);
            let _ = tx.send(result);
            ctx.request_repaint();
        })
        .ok();
    rx
}

fn fetch_newer(current: &str) -> Option<Release> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(4))
        .timeout(Duration::from_secs(6))
        .build();
    let resp = agent
        .get(API_URL)
        .set("User-Agent", &format!("dota-skins-launcher/{current}"))
        .set("Accept", "application/vnd.github+json")
        .call()
        .ok()?;
    let body = resp.into_string().ok()?;
    parse_release(&body, current)
}

fn parse_release(json: &str, current: &str) -> Option<Release> {
    let rel: ApiRelease = serde_json::from_str(json).ok()?;
    if rel.draft || rel.prerelease {
        return None;
    }
    let tag = rel.tag_name.trim();
    if !is_newer(current, tag) {
        return None;
    }
    let prefix = format!("https://github.com/{REPO}/");
    let url = if rel.html_url.starts_with(&prefix) {
        rel.html_url
    } else {
        RELEASES_URL.to_string()
    };
    Some(Release { tag: tag.to_string(), url })
}

/// Parses a semver-like version string (`"v1.2.3"`, `"1.2.0-rc1"`, `"0.10"`) into
/// numeric parts, stripping trailing zeroes so `1.2` compares equal to `1.2.0`.
fn parse_version(raw: &str) -> Option<Vec<u32>> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?;
    if core.is_empty() {
        return None;
    }
    let mut parts: Vec<u32> = core
        .split('.')
        .map(|p| p.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    while parts.len() > 1 && parts.last() == Some(&0) {
        parts.pop();
    }
    Some(parts)
}

/// True when `latest` represents a strictly newer numeric version than `current`.
pub fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_numerically() {
        assert!(is_newer("1.1.0", "v1.2.0"));
        assert!(is_newer("1.1.0", "v1.1.1"));
        assert!(is_newer("0.9.0", "v0.10.0"));
        assert!(is_newer("0.1.0", "v1.1.0"));
        assert!(!is_newer("1.1.0", "v1.1.0"));
        assert!(!is_newer("1.2.0", "v1.1.9"));
        assert!(!is_newer("1.1", "v1.1.0"));
        assert!(!is_newer("1.1.0", "not-a-version"));
    }

    #[test]
    fn parses_github_release_payload() {
        let body = r#"{
            "tag_name": "v1.2.0",
            "html_url": "https://github.com/rcvv11/dota-skins-launcher/releases/tag/v1.2.0",
            "draft": false,
            "prerelease": false
        }"#;
        let rel = parse_release(body, "1.1.0").expect("should detect update");
        assert_eq!(rel.tag, "v1.2.0");
        assert_eq!(rel.url, "https://github.com/rcvv11/dota-skins-launcher/releases/tag/v1.2.0");
        assert!(parse_release(body, "1.2.0").is_none());

        let foreign = r#"{
            "tag_name": "v1.2.0",
            "html_url": "https://evil.example/payload",
            "draft": false,
            "prerelease": false
        }"#;
        let safe = parse_release(foreign, "1.1.0").expect("should fall back to official releases url");
        assert_eq!(safe.url, RELEASES_URL);

        let pre = r#"{"tag_name": "v2.0.0", "prerelease": true}"#;
        assert!(parse_release(pre, "1.1.0").is_none());
    }
}
