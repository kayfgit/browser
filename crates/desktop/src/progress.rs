//! Progress of the browser's own downloads (an update, an engine package), shown in
//! the status bar while they run: `↓ Servo 23.4 / 92.5 MB (25%)`. Page downloads have
//! their own (`downloads`).
//!
//! The download runs on a thread of its own and reads the response in pieces
//! ([`fetch`]), reporting through [`UserEvent::Transfer`] a few times a second; the UI
//! thread keeps the latest numbers ([`Transfers`]) until the job that started it says
//! how it ended ([`Transfers::done`]): `✓ Servo installed` or `✗ …` stays in the same
//! place for [`RESULT_SHOWN`], long enough to see after a long download.
use std::collections::BTreeMap;
use std::io::Read;
use std::time::{Duration, Instant};

use tao::event_loop::EventLoopProxy;

use crate::UserEvent;

/// How often a running download reports.
const REPORT_EVERY: Duration = Duration::from_millis(250);
/// How long a finished download's outcome stays in the status bar.
pub(crate) const RESULT_SHOWN: Duration = Duration::from_secs(15);

/// One running download, as the status bar shows it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Transfer {
    pub(crate) label: String,
    pub(crate) got: u64,
    /// The size, when the server said.
    pub(crate) total: Option<u64>,
}

/// A download in the status bar: running, or just over.
enum Entry {
    Running(Transfer),
    Done {
        text: String,
        ok: bool,
        until: Instant,
    },
}

/// The browser's own downloads, by job (`"update"`, `"servo"`).
#[derive(Default)]
pub(crate) struct Transfers(BTreeMap<&'static str, Entry>);

impl Transfers {
    pub(crate) fn update(&mut self, key: &'static str, transfer: Transfer) {
        self.0.insert(key, Entry::Running(transfer));
    }

    /// Job `key` is over: show `text` (an outcome, `ok` or not) in its place for
    /// [`RESULT_SHOWN`].
    pub(crate) fn done(
        &mut self,
        key: &'static str,
        text: impl Into<String>,
        ok: bool,
        now: Instant,
    ) {
        self.0.insert(
            key,
            Entry::Done {
                text: text.into(),
                ok,
                until: now + RESULT_SHOWN,
            },
        );
    }

    /// Drop outcomes that have been shown long enough. True if any went.
    pub(crate) fn expire(&mut self, now: Instant) -> bool {
        let before = self.0.len();
        self.0
            .retain(|_, e| !matches!(e, Entry::Done { until, .. } if *until <= now));
        self.0.len() != before
    }

    /// When the next outcome leaves the bar, for the event loop's wakeup.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.0
            .values()
            .filter_map(|e| match e {
                Entry::Done { until, .. } => Some(*until),
                Entry::Running(_) => None,
            })
            .min()
    }

    /// The status-bar items, each with how it's going (running in the accent colour,
    /// done in green, failed in red).
    pub(crate) fn status(&self) -> Vec<(String, State)> {
        self.0
            .values()
            .map(|e| match e {
                Entry::Running(t) => (describe(t), State::Running),
                Entry::Done { text, ok: true, .. } => (format!("✓ {text}"), State::Done),
                Entry::Done {
                    text, ok: false, ..
                } => (format!("✗ {text}"), State::Failed),
            })
            .collect()
    }
}

/// How a status-bar download item is going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Running,
    Done,
    Failed,
}

fn mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// `↓ Servo 23.4 / 92.5 MB (25%)`, or `↓ Servo 23.4 MB` when the size is unknown.
pub(crate) fn describe(t: &Transfer) -> String {
    match t.total.filter(|&n| n > 0) {
        Some(total) => format!(
            "↓ {} {:.1} / {:.1} MB ({}%)",
            t.label,
            mb(t.got),
            mb(total),
            (t.got.min(total) * 100 / total)
        ),
        None => format!("↓ {} {:.1} MB", t.label, mb(t.got)),
    }
}

/// Download `url` into memory, reporting progress as job `key` (shown as `label`).
/// Blocking: run it off the UI thread.
pub(crate) fn fetch(
    client: &reqwest::blocking::Client,
    url: &str,
    key: &'static str,
    label: &str,
    proxy: &EventLoopProxy<UserEvent>,
) -> Result<Vec<u8>, FetchError> {
    let response = client
        .get(url)
        .send()
        .map_err(|e| FetchError::Other(format!("download failed: {e}")))?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(FetchError::NotFound);
    }
    let mut response = response
        .error_for_status()
        .map_err(|e| FetchError::Other(format!("download failed: {e}")))?;
    let total = response.content_length();
    let report = |got: u64| {
        let _ = proxy.send_event(UserEvent::Transfer {
            key,
            transfer: Transfer {
                label: label.to_string(),
                got,
                total,
            },
        });
    };
    let mut data = Vec::with_capacity(total.unwrap_or(0).min(512 * 1024 * 1024) as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut last = Instant::now();
    report(0);
    loop {
        let n = response
            .read(&mut chunk)
            .map_err(|e| FetchError::Other(format!("download failed: {e}")))?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        if last.elapsed() >= REPORT_EVERY {
            last = Instant::now();
            report(data.len() as u64);
        }
    }
    report(data.len() as u64);
    Ok(data)
}

/// Why [`fetch`] failed.
#[derive(Debug)]
pub(crate) enum FetchError {
    /// The server has no such file (a release without that package).
    NotFound,
    Other(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::NotFound => f.write_str("download failed: not found"),
            FetchError::Other(e) => f.write_str(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(got: u64, total: Option<u64>) -> Transfer {
        Transfer {
            label: "Servo".into(),
            got,
            total,
        }
    }

    #[test]
    fn progress_reads_as_megabytes_and_percent() {
        assert_eq!(
            describe(&t(24_536_678, Some(96_993_280))),
            "↓ Servo 23.4 / 92.5 MB (25%)"
        );
        assert_eq!(describe(&t(1_048_576, None)), "↓ Servo 1.0 MB");
        assert_eq!(
            describe(&t(10, Some(0))),
            "↓ Servo 0.0 MB",
            "a zero size is unknown"
        );
        assert_eq!(
            describe(&t(200, Some(100))),
            "↓ Servo 0.0 / 0.0 MB (100%)",
            "never past 100%"
        );
    }

    #[test]
    fn an_outcome_replaces_the_progress_then_leaves() {
        let mut list = Transfers::default();
        let now = Instant::now();
        assert!(list.status().is_empty());
        list.update("update", t(0, Some(100)));
        list.update("servo", t(50, Some(100)));
        assert_eq!(list.status().len(), 2);
        assert_eq!(list.deadline(), None, "running downloads don't expire");
        list.done("servo", "Servo installed", true, now);
        list.done("update", "update failed: offline", false, now);
        assert_eq!(
            list.status(),
            vec![
                ("✓ Servo installed".to_string(), State::Done),
                ("✗ update failed: offline".to_string(), State::Failed),
            ]
        );
        assert_eq!(list.deadline(), Some(now + RESULT_SHOWN));
        assert!(!list.expire(now + RESULT_SHOWN - Duration::from_secs(1)));
        assert!(list.expire(now + RESULT_SHOWN));
        assert!(list.status().is_empty());
    }
}
