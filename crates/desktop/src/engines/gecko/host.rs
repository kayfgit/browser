//! The Gecko helper (`browser --gecko-host`): starts Firefox's engine running our own app
//! ([`super::app`]), which serves every Gecko page of a browser.
//!
//! The app speaks the engine helper protocol (`docs/engine-protocol.md`) itself, over a
//! connection to this process on the PC's own network address, since Firefox on Windows has
//! no standard input. This process passes the lines on both ways, owns the profile, and
//! makes sure Firefox ends when the browser does. The app proves who it is with a secret
//! only it was told.
use std::{
    fs::File,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};

use anyhow::Context;

use super::{app, job::Job};
use crate::engines::remote::protocol::{self, Command, Envelope, Event, VERSION};

/// How long Firefox may take to start.
const START_LIMIT: Duration = Duration::from_secs(40);
/// How long it may take to close; the browser ends the helper after three seconds.
const CLOSE_LIMIT: Duration = Duration::from_millis(2500);
/// How long the helper may outlive the browser, whatever it's doing.
const QUIT_LIMIT: Duration = Duration::from_secs(5);
/// How long to wait for the previous helper to let go of the profile.
const PROFILE_LIMIT: Duration = Duration::from_secs(8);
/// How long a program that connects has to say the secret.
const SECRET_LIMIT: Duration = Duration::from_secs(2);

/// The port and the secret, for the app (`app/content/link.sys.mjs`).
const LINK: &str = "BROWSER_GECKO_LINK";
/// The window Firefox starts with.
const BOOT: &str = "chrome://host/content/boot.xhtml";

/// Run as the Gecko helper if this process was started as one. Returns true when it was
/// (and has finished).
pub(crate) fn run_if_helper() -> bool {
    if std::env::args().nth(1).as_deref() != Some(super::HOST_FLAG) {
        return false;
    }
    say(protocol::encode(&Envelope::helper(Event::Hello {
        protocol: VERSION,
        engine: "gecko".into(),
    }))
    .as_bytes());
    let (lines, commands) = channel();
    read_commands(lines);
    let job = match Job::enter() {
        Ok(job) => job,
        Err(error) => {
            refuse(&commands, &format!("Gecko couldn't start: {error:#}"));
            return true;
        }
    };
    match start() {
        Ok(firefox) => {
            serve(firefox, &commands);
            job.end_others();
        }
        Err(error) => {
            job.end_others();
            refuse(&commands, &format!("Gecko couldn't start: {error:#}"));
        }
    }
    true
}

/// Pass the browser's lines on. The end of them means quit, like the command.
fn read_commands(lines: Sender<String>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if is_quit(&line) || lines.send(line).is_err() {
                break;
            }
        }
        // Told to quit, or the browser is gone: so is this, whatever Firefox is doing.
        drop(lines);
        std::thread::sleep(QUIT_LIMIT);
        std::process::exit(0);
    });
}

fn is_quit(line: &str) -> bool {
    // Only a short line can be one; the others may hold whole scripts.
    line.len() < 100
        && matches!(
            protocol::decode::<Envelope<Command>>(line),
            Some(Envelope {
                body: Command::Quit,
                ..
            })
        )
}

/// Write a line (with its end) to the browser.
fn say(line: &[u8]) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(line);
    let _ = out.flush();
}

/// Firefox didn't start: tell every page, until the browser closes them.
fn refuse(commands: &Receiver<String>, reason: &str) {
    while let Ok(line) = commands.recv() {
        if let Some(Envelope {
            view,
            body: Command::Open { .. },
        }) = protocol::decode(&line)
        {
            let reason = reason.into();
            let event = Event::Crashed { reason };
            say(protocol::encode(&Envelope { view, body: event }).as_bytes());
        }
    }
}

/// A running Firefox and the line to it.
struct Firefox {
    process: Child,
    from: BufReader<TcpStream>,
    to: TcpStream,
    /// Held so that no other Firefox uses the profile.
    _profile: File,
}

fn start() -> anyhow::Result<Firefox> {
    let exe = super::firefox().context(super::NOT_INSTALLED)?;
    let profile = profile_dir()?;
    let lock = hold_profile(&profile)?;
    let ini = app::prepare(&exe)?;
    let listener = TcpListener::bind("127.0.0.1:0").context("a port for Firefox")?;
    let port = listener.local_addr()?.port();
    let secret = secret()?;
    let mut process = std::process::Command::new(&exe)
        // Firefox wants `-app` first.
        .arg("-app")
        .arg(ini)
        .args(["--no-remote", "--wait-for-browser", "--allow-downgrade"])
        .args(["--chrome", BOOT, "--profile"])
        .arg(&profile)
        .env(LINK, format!("{port}:{secret}"))
        .env("MOZ_CRASHREPORTER_DISABLE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("starting Firefox ({})", exe.display()))?;
    let (from, to) = connection(&listener, &secret, &mut || {
        let ended = process.try_wait().ok().flatten();
        ended.map(|status| format!("Firefox stopped while starting ({status})"))
    })?;
    Ok(Firefox {
        process,
        from,
        to,
        _profile: lock,
    })
}

/// Wait for the one connection that knows `secret`, as long as `gave_up` has no reason.
fn connection(
    listener: &TcpListener,
    secret: &str,
    gave_up: &mut dyn FnMut() -> Option<String>,
) -> anyhow::Result<(BufReader<TcpStream>, TcpStream)> {
    listener.set_nonblocking(true)?;
    let until = Instant::now() + START_LIMIT;
    loop {
        if let Ok((stream, _)) = listener.accept() {
            if let Ok(pair) = check(stream, secret) {
                return Ok(pair);
            }
        }
        if let Some(reason) = gave_up() {
            anyhow::bail!(reason);
        }
        anyhow::ensure!(Instant::now() < until, "Firefox took too long to start");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn check(stream: TcpStream, secret: &str) -> anyhow::Result<(BufReader<TcpStream>, TcpStream)> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(SECRET_LIMIT))?;
    let to = stream.try_clone()?;
    let mut from = BufReader::new(stream);
    let mut said = Vec::new();
    std::io::Read::take(&mut from, secret.len() as u64 + 1).read_until(b'\n', &mut said)?;
    anyhow::ensure!(said == format!("{secret}\n").as_bytes(), "a stranger");
    from.get_ref().set_read_timeout(None)?;
    Ok((from, to))
}

/// Something no other program can guess.
fn secret() -> anyhow::Result<String> {
    use windows::Win32::System::Com::CoCreateGuid;
    // Random, from the system's cryptographic generator: twice 122 bits.
    let (a, b) = unsafe { (CoCreateGuid()?, CoCreateGuid()?) };
    Ok(format!("{:032x}{:032x}", a.to_u128(), b.to_u128()))
}

/// Pass lines on both ways until the browser quits or Firefox ends, then close Firefox.
fn serve(firefox: Firefox, commands: &Receiver<String>) {
    let Firefox {
        mut process,
        from,
        mut to,
        _profile,
    } = firefox;
    let (ended, firefox_ended) = channel::<()>();
    std::thread::spawn(move || {
        relay(from, protocol::MAX_LINE, &mut |line| say(line));
        drop(ended);
    });
    loop {
        match commands.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                if to.write_all(format!("{line}\n").as_bytes()).is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                if firefox_ended.try_recv() != Err(std::sync::mpsc::TryRecvError::Empty) {
                    break;
                }
            }
        }
    }
    let quit = protocol::encode(&Envelope::helper(Command::Quit));
    let _ = to.write_all(quit.as_bytes());
    let until = Instant::now() + CLOSE_LIMIT;
    while matches!(process.try_wait(), Ok(None)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Hand each line of `from` to `each`, leaving out those longer than `limit`.
fn relay(mut from: impl BufRead, limit: usize, each: &mut dyn FnMut(&[u8])) {
    let (mut line, mut too_long) = (Vec::new(), false);
    loop {
        let part = match from.fill_buf() {
            Ok([]) | Err(_) => return,
            Ok(part) => part,
        };
        let end = part.iter().position(|b| *b == b'\n');
        let used = end.map_or(part.len(), |at| at + 1);
        too_long |= line.len() + used > limit;
        if !too_long {
            line.extend_from_slice(&part[..used]);
        }
        from.consume(used);
        if end.is_some() {
            if !too_long {
                each(&line);
            }
            line.clear();
            too_long = false;
        }
    }
}

/// Where Gecko's profile lives: cookies and sites' data, apart from the user's own
/// Firefox. `BROWSER_GECKO_DATA_DIR` overrides it, for tests.
fn profile_dir() -> anyhow::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("BROWSER_GECKO_DATA_DIR") {
        return Ok(dir.into());
    }
    let data = crate::session::local_data_dir().context("no data folder")?;
    Ok(data.join("gecko"))
}

/// Take hold of the profile: Firefox refuses to share one.
fn hold_profile(dir: &Path) -> anyhow::Result<File> {
    std::fs::create_dir_all(dir).context("creating the Gecko profile")?;
    let until = Instant::now() + PROFILE_LIMIT;
    loop {
        // The previous helper holds it until its Firefox has closed.
        let held = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(dir.join("browser.lock"));
        match held {
            Ok(file) => return Ok(file),
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => anyhow::bail!("another browser window is using the Gecko profile"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_pass_through_whole_and_too_long_ones_are_left_out() {
        let text = b"one\n\ntoo long by far\ntwo\nunfinished";
        let mut got = Vec::new();
        // Small reads, so lines arrive in pieces.
        let from = BufReader::with_capacity(3, &text[..]);
        relay(from, 8, &mut |line| got.push(line.to_vec()));
        assert_eq!(got, [&b"one\n"[..], b"\n", b"two\n"]);
    }

    #[test]
    fn only_the_program_that_knows_the_secret_is_listened_to() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let secret = secret().unwrap();
        assert!(secret.len() == 64 && secret != super::secret().unwrap());
        let say = |line: String| {
            let mut stream = TcpStream::connect(at).unwrap();
            stream.write_all(line.as_bytes()).unwrap();
            stream
        };
        let _stranger = say("wrong\n{\"ev\":\"notice\",\"text\":\"evil\"}\n".into());
        let _longer = say(format!("{secret}x\n"));
        let _app = say(format!("{secret}\nhello\n"));
        let (mut from, _) = connection(&listener, &secret, &mut || None).unwrap();
        let mut line = String::new();
        from.read_line(&mut line).unwrap();
        assert_eq!(line, "hello\n");
    }

    #[test]
    fn waiting_ends_when_firefox_does() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let error = connection(&listener, "secret", &mut || Some("it stopped".into()));
        assert_eq!(error.unwrap_err().to_string(), "it stopped");
    }

    #[test]
    fn a_profile_has_one_user_at_a_time() {
        let dir = std::env::temp_dir().join(format!("browser-gecko-lock-{}", std::process::id()));
        let held = hold_profile(&dir).unwrap();
        let waiting = {
            let dir = dir.clone();
            std::thread::spawn(move || hold_profile(&dir).is_ok())
        };
        std::thread::sleep(Duration::from_millis(150));
        assert!(!waiting.is_finished());
        drop(held);
        assert!(waiting.join().unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quit_is_told_from_other_commands() {
        assert!(is_quit(r#"{"cmd":"quit"}"#));
        assert!(!is_quit(r#"{"view":1,"cmd":"close"}"#));
        assert!(!is_quit("quit"));
    }
}
