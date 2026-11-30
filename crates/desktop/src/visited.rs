//! The shell's own visited-URL list: most recent first, de-duplicated and capped.
//! It drives `:open` autocomplete and the `:history` page, and is saved in the
//! session. Each URL carries its visit time (Unix-epoch seconds) so `:clear history
//! <period>` can drop just a time window; `0` means "time unknown" (entries from
//! sessions written before times were recorded), which only an all-time clear removes.

/// The most visited URLs a session can bring back, whatever it says: the top of the
/// `history.size` setting's range, so a garbled file can't balloon the list. The
/// setting itself caps the list as pages are visited.
const HISTORY_MAX: usize = 100_000;

struct Visit {
    url: String,
    at: u64,
}

#[derive(Default)]
pub(crate) struct Visited {
    entries: Vec<Visit>,
}

impl Visited {
    /// Rebuild from a session's parallel lists. Missing times (older sessions, or
    /// any length drift) are stamped `0`.
    pub(crate) fn from_saved(urls: Vec<String>, times: Vec<u64>) -> Self {
        let mut times = times.into_iter();
        let entries = urls
            .into_iter()
            .take(HISTORY_MAX)
            .map(|url| Visit {
                url,
                at: times.next().unwrap_or(0),
            })
            .collect();
        Self { entries }
    }

    /// The session's parallel lists: URLs and their visit times, same order.
    pub(crate) fn to_saved(&self) -> (Vec<String>, Vec<u64>) {
        self.entries.iter().map(|v| (v.url.clone(), v.at)).unzip()
    }

    /// Move `url` to the front, stamped `at`, dropping any older copy and anything
    /// past the cap. Internal `browser://` pages, `view-source:` tabs and empty URLs
    /// aren't recorded.
    pub(crate) fn record(&mut self, url: &str, at: u64, cap: usize) {
        if url.is_empty() || url.starts_with("browser://") || url.starts_with("view-source:") {
            return;
        }
        self.entries.retain(|v| v.url != url);
        self.entries.insert(
            0,
            Visit {
                url: url.to_string(),
                at,
            },
        );
        self.entries.truncate(cap.max(1));
    }

    /// Drop everything; returns how many entries were removed.
    pub(crate) fn clear(&mut self) -> usize {
        std::mem::take(&mut self.entries).len()
    }

    /// Drop the entries visited at or after `cutoff`; returns how many. Entries with
    /// an unknown time (`0`) survive.
    pub(crate) fn clear_since(&mut self, cutoff: u64) -> usize {
        let before = self.entries.len();
        self.entries.retain(|v| v.at < cutoff);
        before - self.entries.len()
    }

    /// Drop the entries whose host is `site` or under it (see [`in_site`]), and only
    /// those visited at or after `cutoff` when given; returns how many.
    pub(crate) fn clear_site(&mut self, site: &str, cutoff: Option<u64>) -> usize {
        let before = self.entries.len();
        self.entries
            .retain(|v| !(url_in_site(&v.url, site) && cutoff.is_none_or(|c| v.at >= c)));
        before - self.entries.len()
    }

    /// The distinct origins under `site` in the list (`https://old.reddit.com`, …),
    /// so a one-site clear can reach origins the engine can't enumerate.
    pub(crate) fn origins_in_site(&self, site: &str) -> Vec<String> {
        let mut origins: Vec<String> = self
            .entries
            .iter()
            .filter(|v| url_in_site(&v.url, site))
            .map(|v| crate::tabs::origin_of(&v.url))
            .collect();
        origins.sort();
        origins.dedup();
        origins
    }

    /// Remove the entries at positions `start..=end` (most recent first), clamped to
    /// the list; returns how many were removed.
    pub(crate) fn remove_range(&mut self, start: usize, end: usize) -> usize {
        let end = end.min(self.entries.len().saturating_sub(1));
        if self.entries.is_empty() || start > end {
            return 0;
        }
        self.entries.drain(start..=end).count()
    }

    pub(crate) fn urls(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|v| v.url.as_str())
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// The lowercase host of an http(s) `url`.
fn host_of(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https")
        .then(|| u.host_str().map(str::to_ascii_lowercase))
        .flatten()
}

/// Whether `host` is `site` or one of its subdomains (`old.reddit.com` is in
/// `reddit.com`; `notreddit.com` isn't).
pub(crate) fn in_site(host: &str, site: &str) -> bool {
    host == site
        || host
            .strip_suffix(site)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// Whether an http(s) `url`'s host is in `site`.
pub(crate) fn url_in_site(url: &str, site: &str) -> bool {
    host_of(url).is_some_and(|h| in_site(&h, site))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_covers_its_subdomains_only() {
        assert!(in_site("reddit.com", "reddit.com"));
        assert!(in_site("old.reddit.com", "reddit.com"));
        assert!(!in_site("notreddit.com", "reddit.com"));
        assert!(!in_site("reddit.com.evil.test", "reddit.com"));
        assert!(!in_site("com", "reddit.com"));
    }

    #[test]
    fn clear_site_drops_that_site_and_its_subdomains_only() {
        let mut v = Visited::from_saved(
            vec![
                "https://www.reddit.com/r/rust".into(),
                "https://old.reddit.com/".into(),
                "https://notreddit.com/".into(),
                "https://example.com/?u=reddit.com".into(),
                "https://reddit.com/".into(),
            ],
            vec![300, 50, 300, 300, 0],
        );
        assert_eq!(
            v.origins_in_site("reddit.com"),
            [
                "https://old.reddit.com",
                "https://reddit.com",
                "https://www.reddit.com"
            ]
        );
        // A window keeps that site's older and unknown-time visits.
        assert_eq!(v.clear_site("reddit.com", Some(100)), 1);
        assert_eq!(v.clear_site("reddit.com", None), 2);
        assert_eq!(
            urls(&v),
            [
                "https://notreddit.com/",
                "https://example.com/?u=reddit.com"
            ]
        );
    }

    /// The `history.size` default.
    const CAP: usize = 300;

    fn urls(v: &Visited) -> Vec<&str> {
        v.urls().collect()
    }

    #[test]
    fn record_moves_a_repeat_to_the_front_with_its_new_time() {
        let mut v = Visited::default();
        v.record("https://a.test/", 1, CAP);
        v.record("https://b.test/", 2, CAP);
        v.record("https://a.test/", 3, CAP);
        v.record("browser://history", 4, CAP);
        v.record("", 5, CAP);
        assert_eq!(urls(&v), ["https://a.test/", "https://b.test/"]);
        assert_eq!(v.to_saved().1, [3, 2]);
    }

    #[test]
    fn a_smaller_history_size_drops_the_oldest() {
        let mut v = Visited::default();
        for i in 0..10 {
            v.record(&format!("https://{i}.test/"), i, CAP);
        }
        v.record("https://new.test/", 11, 3);
        assert_eq!(
            urls(&v),
            ["https://new.test/", "https://9.test/", "https://8.test/"]
        );
    }

    #[test]
    fn record_keeps_at_most_the_cap() {
        let mut v = Visited::default();
        for i in 0..CAP + 5 {
            v.record(&format!("https://{i}.test/"), i as u64, CAP);
        }
        assert_eq!(v.len(), CAP);
        assert_eq!(
            v.urls().next(),
            Some(format!("https://{}.test/", CAP + 4).as_str())
        );
    }

    #[test]
    fn saved_lists_round_trip_and_missing_times_become_unknown() {
        let v = Visited::from_saved(
            vec!["https://a.test/".into(), "https://b.test/".into()],
            vec![7],
        );
        assert_eq!(
            v.to_saved(),
            (
                vec!["https://a.test/".into(), "https://b.test/".into()],
                vec![7, 0]
            )
        );
    }

    #[test]
    fn clear_since_keeps_older_and_unknown_visits() {
        let mut v = Visited::from_saved(
            vec![
                "https://new.test/".into(),
                "https://old.test/".into(),
                "https://unknown.test/".into(),
            ],
            vec![200, 50, 0],
        );
        assert_eq!(v.clear_since(100), 1);
        assert_eq!(urls(&v), ["https://old.test/", "https://unknown.test/"]);
        assert_eq!(v.clear(), 2);
        assert!(v.is_empty());
    }

    #[test]
    fn remove_range_clamps_to_the_list() {
        let mut v = Visited::from_saved(
            vec![
                "https://a.test/".into(),
                "https://b.test/".into(),
                "https://c.test/".into(),
            ],
            vec![3, 2, 1],
        );
        assert_eq!(v.remove_range(1, 10), 2);
        assert_eq!(urls(&v), ["https://a.test/"]);
        assert_eq!(v.remove_range(3, 4), 0);
        assert_eq!(Visited::default().remove_range(0, 0), 0);
    }
}
