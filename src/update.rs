//! Working out whether a newer release exists, from GitHub's description of
//! the latest release.

pub const LATEST_RELEASE_API: &str = "https://api.github.com/repos/erickfm/one-thing/releases/latest";
pub const LATEST_EXE: &str = "https://github.com/erickfm/one-thing/releases/latest/download/one-thing.exe";

/// The page that redirects to the latest release, and the checksum file
/// published next to the exe. Used when GitHub's API will not answer.
pub const LATEST_PAGE: &str = "https://github.com/erickfm/one-thing/releases/latest";
pub const LATEST_SHA: &str =
    "https://github.com/erickfm/one-thing/releases/latest/download/one-thing.exe.sha256";

/// `https://github.com/.../releases/tag/v0.3.2` -> `0.3.2`.
pub fn version_from_url(url: &str) -> Option<String> {
    let tag = url.trim().rsplit_once("/tag/")?.1;
    parse_version(tag)?;
    Some(tag.trim_start_matches('v').to_string())
}

/// The first 64-digit hex word in a text.
pub fn find_sha256(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_hexdigit()).find(|word| word.len() == 64).map(|w| w.to_lowercase())
}

/// The latest release: its version and the SHA-256 its notes give for the exe.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub sha256: Option<String>,
}

/// `v0.3.2` or `0.3.2` -> [0, 3, 2].
pub fn parse_version(text: &str) -> Option<Vec<u32>> {
    let text = text.trim().trim_start_matches('v');
    let parts: Option<Vec<u32>> = text.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|p| !p.is_empty() && p.len() <= 4)
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Read GitHub's JSON for a release.
pub fn parse_release(json: &str) -> Option<Release> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let tag = value.get("tag_name")?.as_str()?;
    parse_version(tag)?;
    let body = value.get("body").and_then(|b| b.as_str()).unwrap_or("");
    // The release notes carry "SHA-256: `<64 hex digits>`".
    let sha256 = find_sha256(body);
    Some(Release { version: tag.trim_start_matches('v').to_string(), sha256 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("v0.3.10", "0.3.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("v0.3.2", "0.3.2"));
        assert!(!is_newer("v0.3.1", "0.3.2"));
        assert!(!is_newer("nonsense", "0.3.2"));
        assert!(!is_newer("", "0.3.2"));
    }

    #[test]
    fn reads_the_version_from_the_release_page_address() {
        let url = "https://github.com/erickfm/one-thing/releases/tag/v0.3.2";
        assert_eq!(version_from_url(url), Some("0.3.2".into()));
        assert_eq!(version_from_url("https://github.com/erickfm/one-thing/releases"), None);
        assert_eq!(version_from_url("https://example.com/tag/latest"), None);
    }

    #[test]
    fn reads_a_release() {
        let sum = "a".repeat(64);
        let json = format!(r#"{{"tag_name":"v0.4.0","body":"Notes\n\nSHA-256: `{sum}`"}}"#);
        assert_eq!(parse_release(&json), Some(Release { version: "0.4.0".into(), sha256: Some(sum) }));
        assert_eq!(
            parse_release(r#"{"tag_name":"v0.4.0","body":null}"#),
            Some(Release { version: "0.4.0".into(), sha256: None })
        );
        assert_eq!(parse_release(r#"{"message":"rate limited"}"#), None);
        assert_eq!(parse_release("not json"), None);
    }
}
