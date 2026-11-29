//! What the browser and an engine helper say to each other: one JSON object per line,
//! commands on the helper's stdin, events on its stdout. Plain data, so both ends and
//! their tests share it. `docs/engine-protocol.md` is the full description, for
//! anyone writing a helper in another language.
//!
//! Every message may carry a `view`: the number the browser gave a page when it opened
//! it, so one helper can serve many pages. Messages about the whole helper (`hello`,
//! `quit`) carry none.
use serde::{Deserialize, Serialize};

/// The protocol version this browser speaks. A helper says its own in `hello`.
pub(crate) const VERSION: u32 = 1;

/// A message plus the page it's about.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Envelope<T> {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) view: Option<u64>,
    #[serde(flatten)]
    pub(crate) body: T,
}

impl<T> Envelope<T> {
    pub(crate) fn to(view: u64, body: T) -> Self {
        Self {
            view: Some(view),
            body,
        }
    }

    pub(crate) fn helper(body: T) -> Self {
        Self { view: None, body }
    }
}

/// Browser → helper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub(crate) enum Command {
    /// Create the page `view`: run `init` in every top-level document it loads (the
    /// shell bridge and friends), and load `url`. The helper answers with `ready`.
    Open {
        url: String,
        init: String,
    },
    Navigate {
        url: String,
    },
    Reload,
    Go {
        forward: bool,
    },
    /// Page zoom in percent (100 = normal).
    Zoom {
        percent: i32,
    },
    /// Give the page the keyboard.
    Focus,
    Eval {
        script: String,
    },
    /// A real (trusted) click at a point in CSS pixels, for hints.
    Click {
        x: f64,
        y: f64,
    },
    /// The pane was shown or hidden. A helper may pause a hidden page's rendering and
    /// tell its scripts (`visibilitychange`); the browser shows and hides the window
    /// itself either way.
    Show {
        visible: bool,
    },
    /// Run `script` and answer with `answer` carrying the same `id`: its result as a
    /// string, or an error. For tests and diagnostics; helpers may answer every query
    /// with an error.
    Query {
        id: u64,
        script: String,
    },
    /// Ad blocking was switched on or off (`:ads`), for the whole helper.
    Adblock {
        on: bool,
    },
    /// The page is gone: free it. A helper serving no pages may quit.
    Close,
    /// Quit the whole helper.
    Quit,
}

/// Helper → browser.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "ev", rename_all = "kebab-case")]
pub(crate) enum Event {
    /// First thing a helper says: the protocol version it speaks and its engine.
    Hello {
        protocol: u32,
        engine: String,
    },
    /// The page exists and here is how its picture reaches the browser.
    Ready {
        surface: Surface,
    },
    LoadStart,
    LoadEnd,
    Url {
        url: String,
    },
    /// Whether back / forward have somewhere to go.
    History {
        back: bool,
        forward: bool,
    },
    /// A page script called `window.__post` (see `decode_page_message`).
    Message {
        body: String,
    },
    /// The page asked for a new window (a `target=_blank` link, `window.open`): open it
    /// as a tab instead.
    NewWindow {
        url: String,
    },
    /// Something the user should know (a blocked download, a failed command).
    Notice {
        text: String,
    },
    /// The answer to `query` `id`: `value` when the script ran, `error` when not.
    Answer {
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The page entered or left fullscreen (a video's fullscreen button).
    Fullscreen {
        on: bool,
    },
    /// The page died (its renderer crashed) though the helper lives on. The browser
    /// shows the crash page and closes it; `:reload` opens a new one.
    Crashed {
        reason: String,
    },
    /// The helper-wide list of processes it started for pages (renderers), so the
    /// browser's resource monitor can name them.
    Processes {
        pids: Vec<u32>,
    },
}

/// How a page's picture gets into the browser's pane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(crate) enum Surface {
    /// A native top-level window the browser makes a child of its own and places in the
    /// pane: an HWND on Windows (an X11 window id would be the same on Linux/X11).
    /// Wayland has no way to put one program's window inside another's; a helper there
    /// will need a different kind (sharing rendered frames), which is why this is a kind
    /// and not a bare handle.
    Window { handle: i64 },
}

/// The most a single line may be; anything longer is dropped, not buffered.
pub(crate) const MAX_LINE: usize = 4 * 1024 * 1024;

pub(crate) fn encode<T: Serialize>(msg: &T) -> String {
    let mut line = serde_json::to_string(msg).unwrap_or_default();
    line.push('\n');
    line
}

pub(crate) fn decode<'a, T: Deserialize<'a>>(line: &'a str) -> Option<T> {
    if line.len() > MAX_LINE {
        return None;
    }
    serde_json::from_str(line.trim_end()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_as_single_lines() {
        let cmd = Envelope::to(
            7,
            Command::Eval {
                script: "a\nb \"q\"".into(),
            },
        );
        let line = encode(&cmd);
        assert_eq!(line.matches('\n').count(), 1, "one line per message");
        assert_eq!(decode::<Envelope<Command>>(&line), Some(cmd));
        let ev = Envelope::to(
            7,
            Event::History {
                back: true,
                forward: false,
            },
        );
        assert_eq!(decode::<Envelope<Event>>(&encode(&ev)), Some(ev));
    }

    #[test]
    fn the_wire_format_is_flat_json() {
        // What a helper written in another language sees and sends.
        assert_eq!(
            encode(&Envelope::to(3, Command::Reload)),
            "{\"view\":3,\"cmd\":\"reload\"}\n"
        );
        assert_eq!(
            encode(&Envelope::helper(Command::Quit)),
            "{\"cmd\":\"quit\"}\n"
        );
        assert_eq!(
            decode::<Envelope<Event>>(
                r#"{"view":3,"ev":"ready","surface":{"kind":"window","handle":42}}"#
            ),
            Some(Envelope::to(
                3,
                Event::Ready {
                    surface: Surface::Window { handle: 42 }
                }
            ))
        );
        assert_eq!(
            decode::<Envelope<Event>>(r#"{"ev":"hello","protocol":1,"engine":"x"}"#),
            Some(Envelope::helper(Event::Hello {
                protocol: 1,
                engine: "x".into()
            }))
        );
    }

    #[test]
    fn answers_carry_a_value_or_an_error() {
        assert_eq!(
            encode(&Envelope::to(
                2,
                Event::Answer {
                    id: 9,
                    value: Some("true".into()),
                    error: None
                }
            )),
            "{\"view\":2,\"ev\":\"answer\",\"id\":9,\"value\":\"true\"}
"
        );
        assert_eq!(
            decode::<Envelope<Event>>(r#"{"view":2,"ev":"answer","id":9,"error":"no"}"#),
            Some(Envelope::to(
                2,
                Event::Answer {
                    id: 9,
                    value: None,
                    error: Some("no".into())
                }
            ))
        );
    }

    #[test]
    fn junk_and_unknown_kinds_are_ignored() {
        assert_eq!(decode::<Envelope<Event>>("not json"), None);
        assert_eq!(decode::<Envelope<Event>>(r#"{"ev":"format-c"}"#), None);
        assert_eq!(
            decode::<Envelope<Event>>(r#"{"view":1,"ev":"ready","surface":{"kind":"hologram"}}"#),
            None
        );
    }
}
