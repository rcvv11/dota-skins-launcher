//! Fetch and compare release metadata before offering a download.
use super::Release;
use serde::Deserialize;
use std::time::Duration;

const REPO: &str = "rcvv11/dota-skins-launcher";
const API_URL: &str = "https://api.github.com/repos/rcvv11/dota-skins-launcher/releases/latest";
const RELEASES_URL: &str = "https://github.com/rcvv11/dota-skins-launcher/releases/latest";

#[derive(Deserialize)]
struct ApiAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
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
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

pub(super) fn fetch_newer(current: &str) -> Option<Release> {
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

pub(super) fn valid_release_download_url(url: &str) -> bool {
    let dl_prefix = format!("https://github.com/{REPO}/releases/download/");
    url.starts_with(&dl_prefix)
        && !url.contains("..")
        && !url.bytes().any(|b| b <= 0x20 || b == 0x7f)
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
    let zip_asset = rel.assets.iter().find(|a| {
        a.name.to_ascii_lowercase().ends_with(".zip")
            && valid_release_download_url(&a.browser_download_url)
    });
    let (zip_url, sha256_url) = if let Some(zip) = zip_asset {
        let wanted_sha = format!("{}.sha256", zip.name);
        let sha = rel
            .assets
            .iter()
            .find(|a| {
                (a.name.eq_ignore_ascii_case(&wanted_sha)
                    || a.name.eq_ignore_ascii_case("SHA256SUMS.txt")
                    || a.name.to_ascii_lowercase().ends_with(".sha256"))
                    && valid_release_download_url(&a.browser_download_url)
            })
            .map(|a| a.browser_download_url.clone());
        (Some(zip.browser_download_url.clone()), sha)
    } else {
        (None, None)
    };
    Some(Release {
        tag: tag.to_string(),
        url,
        zip_url,
        sha256_url,
    })
}

#[derive(Debug, PartialEq, Eq)]
enum PreIdent {
    Num(u64),
    Text(String),
}

impl Ord for PreIdent {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (self, other) {
            (PreIdent::Num(a), PreIdent::Num(b)) => a.cmp(b),
            // SemVer 2.0.0: numeric identifiers always have lower precedence than non-numeric.
            (PreIdent::Num(_), PreIdent::Text(_)) => Ordering::Less,
            (PreIdent::Text(_), PreIdent::Num(_)) => Ordering::Greater,
            (PreIdent::Text(a), PreIdent::Text(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdent {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedVersion {
    core: Vec<u32>,
    prerelease: Option<Vec<PreIdent>>,
}

impl Ord for ParsedVersion {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match self.core.cmp(&other.core) {
            Ordering::Equal => match (&self.prerelease, &other.prerelease) {
                (None, None) => Ordering::Equal,
                // Stable release has higher precedence than pre-release of the same core version.
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            },
            ord => ord,
        }
    }
}

impl PartialOrd for ParsedVersion {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Parses a semver-like version string (`"v1.2.3"`, `"1.2.0-rc1"`, `"0.10"`) into
/// numeric parts (trailing zeroes stripped) plus optional pre-release identifiers.
fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let s = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = s.split('+').next()?;
    let (core_str, pre_str) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    if core_str.is_empty() {
        return None;
    }
    let mut core: Vec<u32> = core_str
        .split('.')
        .map(|p| p.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    while core.len() > 1 && core.last() == Some(&0) {
        core.pop();
    }
    let prerelease = match pre_str {
        Some(p) => {
            if p.is_empty() {
                return None;
            }
            let mut idents = Vec::new();
            for part in p.split('.') {
                if part.is_empty() {
                    return None;
                }
                if part.bytes().all(|b| b.is_ascii_digit()) {
                    idents.push(PreIdent::Num(part.parse::<u64>().ok()?));
                } else {
                    idents.push(PreIdent::Text(part.to_ascii_lowercase()));
                }
            }
            Some(idents)
        }
        None => None,
    };
    Some(ParsedVersion { core, prerelease })
}

/// True when `latest` represents a strictly newer version than `current`.
pub(super) fn is_newer(current: &str, latest: &str) -> bool {
    match (parse_version(current), parse_version(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}
