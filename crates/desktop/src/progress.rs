//! Progress of the browser's own downloads (an update, an engine package), shown in
//! the status bar while they run: `↓ Servo 23.4 / 92.5 MB (25%)`. Page downloads have
//! their own (`downloads`).
//!
//! The download runs on a thread of its own and reads the response in pieces
//! ([`fetch`]), reporting through [`UserEvent::Transfer`] a few times a second; the UI
//! thread keeps the latest numbers ([`Transfers`]) until the job that started it says
//! how it ended ([`Transfers::done`]): `✓ Servo installed` or `✗ …` stays in the same
//! place for [`RESULT_SHOWN`], long enough to see after a long download.
//!
//! [`download`] splits a file into 2 MB pieces fetched over `network.connections`
//! connections at once when the server can send parts (`network.parallel_downloads`).
//! GitHub's release files are held to ~150–250 KB/s per connection on some routes, so
//! six connections are ~5× faster (Servo: 68 s instead of 363 s). The pieces only
//! get connections of their own over HTTP/1.1, hence `update::client`'s `http1_only`.
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

    /// Drop job `key`'s outcome: the user has acted on it, and the bar has newer things
    /// to say. A running job stays.
    pub(crate) fn dismiss(&mut self, key: &str) {
        self.0
            .retain(|k, e| *k != key || matches!(e, Entry::Running(_)));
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

/// The size of each piece a split download asks for.
const PIECE: u64 = 2 * 1024 * 1024;
/// How many times a piece is tried before the download fails.
const TRIES: usize = 3;
/// Larger files aren't split (the whole file is held in memory).
const SPLIT_LIMIT: u64 = 1024 * 1024 * 1024;

/// How many connections the browser's own downloads use: `network.connections`, or one
/// with `network.parallel_downloads` off.
pub(crate) fn connections(config: &crate::config::Config) -> usize {
    if config.setting("network.parallel_downloads") {
        config.number("network.connections") as usize
    } else {
        1
    }
}

/// The running downloads `:cancel` can stop: each job's key and its stop flag.
static JOBS: Mutex<Vec<(&'static str, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

/// A running download, listed for [`cancel_all`] for as long as it's alive.
pub(crate) struct Job {
    pub(crate) stop: Arc<AtomicBool>,
}

impl Job {
    pub(crate) fn start(key: &'static str) -> Job {
        let stop = Arc::new(AtomicBool::new(false));
        lock_jobs().push((key, stop.clone()));
        Job { stop }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        lock_jobs().retain(|(_, s)| !Arc::ptr_eq(s, &self.stop));
    }
}

fn lock_jobs() -> std::sync::MutexGuard<'static, Vec<(&'static str, Arc<AtomicBool>)>> {
    JOBS.lock().unwrap_or_else(|e| e.into_inner())
}

/// `:cancel`: stop every running download. Returns the jobs told to stop (each ends
/// with [`FetchError::Cancelled`] at its next chunk).
pub(crate) fn cancel_all() -> Vec<&'static str> {
    let jobs = lock_jobs();
    let mut keys = Vec::new();
    for (key, stop) in jobs.iter() {
        stop.store(true, Ordering::Relaxed);
        if !keys.contains(key) {
            keys.push(*key);
        }
    }
    keys
}

/// Download `url` into memory, reporting progress as job `key` (shown as `label`).
/// Blocking: run it off the UI thread.
pub(crate) fn fetch(
    client: &reqwest::blocking::Client,
    url: &str,
    key: &'static str,
    label: &str,
    connections: usize,
    proxy: &EventLoopProxy<UserEvent>,
) -> Result<Vec<u8>, FetchError> {
    download(client, url, key, connections, &mut |got, total| {
        let _ = proxy.send_event(UserEvent::Transfer {
            key,
            transfer: Transfer {
                label: label.to_string(),
                got,
                total,
            },
        });
    })
}

/// Download `url` into memory, calling `progress(got, total)` on this thread a few
/// times a second. With more than one connection, a file the server can send in
/// parts is fetched in pieces at the same time: GitHub's release files come several
/// times faster that way on connections where each single one is held to a crawl.
/// Blocking: run it off the UI thread. `:cancel` stops it, as job `key`.
pub(crate) fn download(
    client: &reqwest::blocking::Client,
    url: &str,
    key: &'static str,
    connections: usize,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, FetchError> {
    let job = Job::start(key);
    download_in(client, url, connections, PIECE, &job.stop, progress)
}

fn download_in(
    client: &reqwest::blocking::Client,
    url: &str,
    connections: usize,
    piece: u64,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, FetchError> {
    if connections <= 1 {
        return whole(open(client, url, None)?, stop, progress);
    }
    // Ask for the first piece: the answer says whether the server sends parts, and
    // how big the file is.
    let first = open(client, url, Some((0, piece - 1)))?;
    if first.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return whole(first, stop, progress);
    }
    let size = first
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(content_range)
        .filter(|&(start, size)| start == 0 && size <= SPLIT_LIMIT);
    match size {
        Some((_, size)) => split(client, url, first, size, connections, piece, stop, progress),
        // A part with no usable size: start again in one piece.
        None => whole(open(client, url, None)?, stop, progress),
    }
}

/// A GET for `url` (bytes `range`, both ends included, if given) that answered.
fn open(
    client: &reqwest::blocking::Client,
    url: &str,
    range: Option<(u64, u64)>,
) -> Result<reqwest::blocking::Response, FetchError> {
    let mut request = client.get(url);
    if let Some((from, to)) = range {
        request = request.header(reqwest::header::RANGE, format!("bytes={from}-{to}"));
    }
    let response = request.send().map_err(failed)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(FetchError::NotFound);
    }
    response.error_for_status().map_err(failed)
}

fn failed(e: impl std::fmt::Display) -> FetchError {
    FetchError::Other(format!("download failed: {e}"))
}

/// Read a whole answer, reporting as it comes.
fn whole(
    mut response: reqwest::blocking::Response,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, FetchError> {
    let total = response.content_length();
    let mut data = Vec::with_capacity(total.unwrap_or(0).min(512 * 1024 * 1024) as usize);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut last = Instant::now();
    progress(0, total);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err(FetchError::Cancelled);
        }
        let n = response.read(&mut chunk).map_err(failed)?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        if last.elapsed() >= REPORT_EVERY {
            last = Instant::now();
            progress(data.len() as u64, total);
        }
    }
    progress(data.len() as u64, total);
    Ok(data)
}

/// One piece of a split download: where it starts in the file, where its bytes go,
/// and the answer already open for it (the first piece's).
type Piece<'a> = (u64, &'a mut [u8], Option<reqwest::blocking::Response>);

/// Fetch a `size`-byte file in `piece`-sized parts over `connections` connections,
/// the first part's answer (`first`) already open.
#[allow(clippy::too_many_arguments)]
fn split(
    client: &reqwest::blocking::Client,
    url: &str,
    first: reqwest::blocking::Response,
    size: u64,
    connections: usize,
    piece: u64,
    stop: &AtomicBool,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, FetchError> {
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;

    let mut data = vec![0u8; size as usize];
    let mut first = Some(first);
    let queue: VecDeque<Piece> = data
        .chunks_mut(piece as usize)
        .enumerate()
        .map(|(i, part)| (i as u64 * piece, part, first.take()))
        .collect();
    let workers = connections.min(queue.len());
    let queue = Mutex::new(queue);
    let got = AtomicU64::new(0);
    let error: Mutex<Option<FetchError>> = Mutex::new(None);
    // Nothing is ever sent: the channel closes when the last worker is done.
    let (done_tx, done) = mpsc::channel::<std::convert::Infallible>();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let done_tx = done_tx.clone();
            let (queue, got, error) = (&queue, &got, &error);
            scope.spawn(move || {
                let _done_tx = done_tx;
                loop {
                    if error.lock().unwrap().is_some() || stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let Some((start, part, open)) = queue.lock().unwrap().pop_front() else {
                        return;
                    };
                    if let Err(e) = fetch_piece(client, url, start, part, open, got, stop) {
                        error.lock().unwrap().get_or_insert(e);
                        return;
                    }
                }
            });
        }
        drop(done_tx);
        progress(0, Some(size));
        while let Err(mpsc::RecvTimeoutError::Timeout) = done.recv_timeout(REPORT_EVERY) {
            progress(got.load(Ordering::Relaxed), Some(size));
        }
    });
    // Asked to stop: that's the outcome, even if the last pieces made it.
    if stop.load(Ordering::Relaxed) {
        return Err(FetchError::Cancelled);
    }
    if let Some(e) = error.into_inner().unwrap() {
        return Err(e);
    }
    progress(size, Some(size));
    Ok(data)
}

/// Fill `part` with the file's bytes from `start`, trying again if the answer is
/// wrong or ends early. `got` counts the bytes read, minus any from a failed try.
fn fetch_piece(
    client: &reqwest::blocking::Client,
    url: &str,
    start: u64,
    part: &mut [u8],
    mut open: Option<reqwest::blocking::Response>,
    got: &std::sync::atomic::AtomicU64,
    stop: &AtomicBool,
) -> Result<(), FetchError> {
    let end = start + part.len() as u64 - 1;
    let mut last = None;
    for _ in 0..TRIES {
        let mut filled = 0;
        let mut attempt = || {
            let mut response = match open.take() {
                Some(r) => r,
                None => open_part(client, url, (start, end))?,
            };
            while filled < part.len() {
                if stop.load(Ordering::Relaxed) {
                    return Err(FetchError::Cancelled);
                }
                let n = response.read(&mut part[filled..]).map_err(failed)?;
                if n == 0 {
                    return Err(failed("the connection ended early"));
                }
                filled += n;
                got.fetch_add(n as u64, Ordering::Relaxed);
            }
            Ok(())
        };
        match attempt() {
            Ok(()) => return Ok(()),
            // Stopping isn't worth another try.
            Err(FetchError::Cancelled) => return Err(FetchError::Cancelled),
            Err(e) => {
                got.fetch_sub(filled as u64, Ordering::Relaxed);
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| failed("no tries left")))
}

/// Open bytes `range` of `url`, checking the server sent that part.
fn open_part(
    client: &reqwest::blocking::Client,
    url: &str,
    range: (u64, u64),
) -> Result<reqwest::blocking::Response, FetchError> {
    let response = open(client, url, Some(range))?;
    let start = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(content_range)
        .map(|(start, _)| start);
    if response.status() != reqwest::StatusCode::PARTIAL_CONTENT || start != Some(range.0) {
        return Err(failed("the server sent the wrong part of the file"));
    }
    Ok(response)
}

/// `bytes 0-4194303/59481319` → (start 0, size 59481319). `None` when the size is
/// unknown (`*`) or the header is malformed.
fn content_range(value: &str) -> Option<(u64, u64)> {
    let (span, size) = value.trim().strip_prefix("bytes ")?.split_once('/')?;
    let (start, _) = span.split_once('-')?;
    Some((start.parse().ok()?, size.parse().ok()?))
}

/// Why [`fetch`] failed.
#[derive(Debug)]
pub(crate) enum FetchError {
    /// The server has no such file (a release without that package).
    NotFound,
    /// `:cancel` stopped it.
    Cancelled,
    Other(String),
}

/// How a download stopped by `:cancel` reads, so its job can tell a cancel from a
/// failure once the error is a string.
pub(crate) const CANCELLED: &str = "cancelled";

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::NotFound => f.write_str("download failed: not found"),
            FetchError::Cancelled => f.write_str(CANCELLED),
            FetchError::Other(e) => f.write_str(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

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

    #[test]
    fn only_an_outcome_can_be_dismissed() {
        let mut list = Transfers::default();
        list.update("servo", t(50, Some(100)));
        list.done("webkit", "WebKit installed", true, Instant::now());
        list.dismiss("servo");
        assert_eq!(list.status().len(), 2, "a running download stays");
        list.dismiss("webkit");
        assert_eq!(list.status().len(), 1);
        assert_eq!(list.status()[0].1, State::Running);
    }

    /// A tiny local file server for the split-download tests: serves `body` at any
    /// path (404 for `/missing`), honours `Range` when `ranges`, and with `break_at`
    /// cuts the first answer for the piece starting there short.
    struct Server {
        url: String,
        /// Each request's `Range` header, in order.
        ranges: std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>,
    }

    fn serve(body: Vec<u8>, ranges: bool, break_at: Option<usize>) -> Server {
        use std::io::{BufRead, BufReader, Write};
        use std::sync::{Arc, Mutex};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file.zip", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (body, log, broken) = (Arc::new(body), seen.clone(), Arc::new(Mutex::new(false)));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (body, log, broken) = (body.clone(), log.clone(), broken.clone());
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut first = String::new();
                    reader.read_line(&mut first).unwrap();
                    let mut range = None;
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if line.trim().is_empty() {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("range") {
                                range = Some(v.trim().to_string());
                            }
                        }
                    }
                    log.lock().unwrap().push(range.clone());
                    let mut out = stream;
                    if first.contains("/missing") {
                        let _ = out.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        return;
                    }
                    let asked = range.filter(|_| ranges).and_then(|r| {
                        let (a, b) = r.strip_prefix("bytes=")?.split_once('-')?;
                        let a: usize = a.parse().ok()?;
                        let b = b.parse::<usize>().unwrap_or(body.len() - 1);
                        Some((a, b.min(body.len() - 1)))
                    });
                    let (status, part, extra) = match asked {
                        Some((a, b)) => (
                            "206 Partial Content",
                            &body[a..=b],
                            format!("Content-Range: bytes {a}-{b}/{}\r\n", body.len()),
                        ),
                        None => ("200 OK", &body[..], String::new()),
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                        part.len()
                    );
                    let _ = out.write_all(head.as_bytes());
                    let cut = asked.is_some_and(|(a, _)| Some(a) == break_at)
                        && !std::mem::replace(&mut *broken.lock().unwrap(), true);
                    let send = if cut { &part[..part.len() / 2] } else { part };
                    let _ = out.write_all(send);
                });
            }
        });
        Server { url, ranges: seen }
    }

    fn file(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn client() -> reqwest::blocking::Client {
        reqwest::blocking::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
    }

    const TEST_PIECE: u64 = 64 * 1024;

    #[test]
    fn a_split_download_puts_the_pieces_back_together() {
        let body = file(10 * 64 * 1024 + 1234);
        let server = serve(body.clone(), true, None);
        let mut reports = Vec::new();
        let got = download_in(
            &client(),
            &server.url,
            4,
            TEST_PIECE,
            &AtomicBool::new(false),
            &mut |g, t| reports.push((g, t)),
        )
        .unwrap();
        assert!(got == body, "the pieces join into the same file");
        let ranges = server.ranges.lock().unwrap().clone();
        assert_eq!(ranges.len(), 11, "one request per piece: {ranges:?}");
        assert!(ranges.iter().all(Option::is_some));
        let total = Some(body.len() as u64);
        assert_eq!(reports.last(), Some(&(body.len() as u64, total)));
        assert!(
            reports.windows(2).all(|w| w[0].0 <= w[1].0),
            "progress only grows"
        );
    }

    #[test]
    fn a_server_without_ranges_sends_it_whole() {
        let body = file(5 * 64 * 1024);
        let server = serve(body.clone(), false, None);
        let got = download_in(
            &client(),
            &server.url,
            4,
            TEST_PIECE,
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
        .unwrap();
        assert!(got == body);
        assert_eq!(server.ranges.lock().unwrap().len(), 1, "no second request");
    }

    #[test]
    fn one_connection_asks_for_the_whole_file() {
        let body = file(3 * 64 * 1024);
        let server = serve(body.clone(), true, None);
        let got = download_in(
            &client(),
            &server.url,
            1,
            TEST_PIECE,
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
        .unwrap();
        assert!(got == body);
        assert_eq!(*server.ranges.lock().unwrap(), vec![None]);
    }

    #[test]
    fn a_file_smaller_than_a_piece_takes_one_request() {
        let body = file(1000);
        let server = serve(body.clone(), true, None);
        let got = download_in(
            &client(),
            &server.url,
            4,
            TEST_PIECE,
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
        .unwrap();
        assert!(got == body);
        assert_eq!(server.ranges.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_piece_cut_short_is_fetched_again() {
        let body = file(6 * 64 * 1024);
        let server = serve(body.clone(), true, Some(3 * 64 * 1024));
        let got = download_in(
            &client(),
            &server.url,
            3,
            TEST_PIECE,
            &AtomicBool::new(false),
            &mut |_, _| {},
        )
        .unwrap();
        assert!(got == body);
        assert_eq!(
            server.ranges.lock().unwrap().len(),
            7,
            "six pieces, one twice"
        );
    }

    #[test]
    fn a_missing_file_says_so() {
        let server = serve(file(10), true, None);
        let url = server.url.replace("file.zip", "missing");
        assert!(matches!(
            download_in(
                &client(),
                &url,
                4,
                TEST_PIECE,
                &AtomicBool::new(false),
                &mut |_, _| {}
            ),
            Err(FetchError::NotFound)
        ));
    }

    /// `:cancel` during a download: the flag is raised from the first progress report
    /// (which comes before any data), and the download stops instead of finishing.
    fn cancelled_from_the_start(connections: usize, ranges: bool) {
        let body = file(10 * 64 * 1024);
        let server = serve(body, ranges, None);
        let stop = AtomicBool::new(false);
        let result = download_in(
            &client(),
            &server.url,
            connections,
            TEST_PIECE,
            &stop,
            &mut |_, _| stop.store(true, Ordering::Relaxed),
        );
        assert!(
            matches!(result, Err(FetchError::Cancelled)),
            "{connections} connection(s), ranges {ranges}: {:?}",
            result.map(|d| d.len())
        );
    }

    #[test]
    fn a_cancelled_download_stops() {
        cancelled_from_the_start(1, true);
        cancelled_from_the_start(4, true);
        cancelled_from_the_start(4, false);
    }

    #[test]
    fn cancel_all_raises_every_running_jobs_flag() {
        let (a, b) = (Job::start("test-a"), Job::start("test-b"));
        assert!(!a.stop.load(Ordering::Relaxed));
        let cancelled = cancel_all();
        assert!(cancelled.contains(&"test-a") && cancelled.contains(&"test-b"));
        assert!(a.stop.load(Ordering::Relaxed) && b.stop.load(Ordering::Relaxed));
        drop((a, b));
        // A finished job is no longer listed.
        assert!(!cancel_all().iter().any(|k| k.starts_with("test-")));
    }

    #[test]
    fn content_range_gives_the_start_and_the_size() {
        assert_eq!(
            content_range("bytes 0-4194303/59481319"),
            Some((0, 59_481_319))
        );
        assert_eq!(content_range("bytes 100-199/*"), None);
        assert_eq!(content_range("nonsense"), None);
    }

    /// Against this version's real Servo package on GitHub, in pieces and whole:
    /// `cargo test -p browser --bin browser -- --ignored --nocapture split_download_from_github`.
    #[test]
    #[ignore = "downloads the Servo package from GitHub twice"]
    fn split_download_from_github() {
        let url = format!(
            "https://github.com/kayfgit/browser/releases/download/v{}/browser-servo-x86_64-pc-windows-msvc.zip",
            env!("CARGO_PKG_VERSION")
        );
        let c = crate::update::client(900).unwrap();
        let sha = download(&c, &format!("{url}.sha256"), "test", 1, &mut |_, _| {}).unwrap();
        let expected = crate::update::parse_checksum(&String::from_utf8_lossy(&sha)).unwrap();
        for connections in [6, 1] {
            let started = Instant::now();
            let zip = download(&c, &url, "test", connections, &mut |_, _| {}).unwrap();
            assert_eq!(crate::update::sha256_hex(&zip), expected);
            eprintln!(
                "{connections} connection(s): {:.1} MB in {:.1}s",
                mb(zip.len() as u64),
                started.elapsed().as_secs_f64()
            );
        }
    }
}
