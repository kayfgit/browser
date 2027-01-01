//! The WebKit build the engine runs on: which one, and where it comes from.
//!
//! WebKit's own project only publishes its Windows builds for a few days. Microsoft's
//! Playwright (a tool for testing websites) publishes one with each of its releases and
//! keeps it, which is what this takes. Nothing else of Playwright's is used.
//!
//! `update-webkit.ps1` writes the constants below; the update-webkit workflow runs it and
//! opens a pull request when Playwright moves to a newer build.

/// The version, as Safari counts them, then Playwright's number for the build. The helper is
/// tested against exactly this one.
pub(crate) const VERSION: &str = "27.2.2413";
/// The download's checksum. Playwright publishes none, so this is the one it had when the
/// build was tested here.
pub(crate) const SHA256: &str = "f795a2955469a3f21cca805b4e9b891a88621a35a4f7a291527036dc39affa4f";

/// The part of the version that sites see.
pub(super) const WEBKIT: &str = split().0;

const FILE: &str = "webkit-win64.zip";
const BUILDS: &str = "https://cdn.playwright.dev/builds/webkit";

/// The download's address. `feed` (a folder holding the file directly) replaces
/// Playwright's server, for tests.
pub(crate) fn url(feed: Option<&str>) -> String {
    match feed {
        Some(feed) => format!("{}/{FILE}", feed.trim_end_matches('/')),
        None => format!("{BUILDS}/{}/{FILE}", split().1),
    }
}

/// The version's two parts: WebKit's own and the build's number.
const fn split() -> (&'static str, &'static str) {
    let bytes = VERSION.as_bytes();
    let mut at = bytes.len() - 1;
    while bytes[at] != b'.' {
        at -= 1;
    }
    let (webkit, build) = VERSION.split_at(at);
    (webkit, build.split_at(1).1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_has_webkits_and_the_builds() {
        // What `update-webkit.ps1` writes here must be usable.
        let (webkit, build) = split();
        assert_eq!(format!("{webkit}.{build}"), VERSION);
        assert!(webkit.contains('.') && VERSION.split('.').all(|n| n.parse::<u32>().is_ok()));
        assert!(SHA256.len() == 64 && SHA256.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(SHA256, SHA256.to_lowercase());
    }

    #[test]
    fn the_build_comes_from_playwright() {
        let (_, build) = split();
        assert_eq!(
            url(None),
            format!("https://cdn.playwright.dev/builds/webkit/{build}/webkit-win64.zip")
        );
        assert_eq!(
            url(Some("http://127.0.0.1:8000/")),
            "http://127.0.0.1:8000/webkit-win64.zip"
        );
    }
}
