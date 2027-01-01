# The engine helper protocol

**TL;DR**
- Some of the browser's engines run as separate programs, called *helpers*. Servo, Gecko (Firefox), WebKit (Safari) and Trident (Internet Explorer) run this way.
- The browser and a helper talk in plain text: one small JSON message per line, over the helper's standard input and output.
- Any language can implement a helper. This page is everything one needs to know.
- On Windows (and X11), a page reaches the browser as a window the browser places in its pane. Wayland doesn't allow that between programs, so the format leaves room for other ways.

The browser's side lives in `crates/desktop/src/engines/remote/` (`protocol.rs` holds
the message types, `client.rs` the rest). Four complete helpers: Trident's
(`engines/trident/host.rs`, one sandboxed process per page), Servo's
(`engines/servo/host.rs`, one process for all pages), Gecko's
(`engines/gecko/host.rs`, which runs our own app on Firefox's engine) and WebKit's
(`engines/webkit/host.rs`, which loads the engine as a library). `engines/servo_smoke.rs`,
`gecko_smoke.rs` and `webkit_smoke.rs` drive a helper over the protocol from a test.

## The basics

- The browser starts the helper and keeps a pipe to its **stdin** (commands) and its
  **stdout** (events). Anything else the helper prints, to stderr, is ignored.
- Each message is one line of UTF-8 JSON ending in `\n`, at most 4 MiB. Lines that
  aren't valid messages are ignored on both sides, so a newer helper's extra events
  don't break an older browser.
- A message about a page carries `"view": <number>`. The browser picks the number when
  it opens the page, and both sides use it for every message about that page. One
  helper can serve many pages. Messages about the helper as a whole carry no `view`.
- Commands have a `"cmd"` field and events an `"ev"` field, both in kebab-case.

```
browser → helper   {"view":1,"cmd":"open","url":"https://example.com/","init":"…"}
helper → browser   {"ev":"hello","protocol":1,"engine":"myengine"}
helper → browser   {"view":1,"ev":"ready","surface":{"kind":"window","handle":2621678}}
helper → browser   {"view":1,"ev":"load-start"}
helper → browser   {"view":1,"ev":"url","url":"https://example.com/"}
helper → browser   {"view":1,"ev":"load-end"}
browser → helper   {"view":1,"cmd":"eval","script":"…"}
browser → helper   {"view":1,"cmd":"close"}
```

## Lifetime

1. On start, the helper says `hello` with the protocol version it speaks (this page is
   version **1**) and its engine's name. If the versions differ, the browser shows an
   error.
2. For each page, the browser sends `open`. The helper creates the page and answers
   `ready` with its surface, then loads the address.
3. When a page goes away, the browser sends `close`. A helper with no pages left may
   quit; Trident always does.
4. `quit`, or the end of stdin, means the browser is done: exit, whatever
   is open. A menu or dialog that runs its own message loop must not hold this up. The
   browser ends a helper that hasn't exited three seconds after `quit`, but only while
   the browser itself is still running, so a helper needs a time limit of its own.
5. If the helper's stdout ends while it still has pages, the browser treats it as a
   crash. Each of its pages gets the crash page, and `:reload` opens it in a new helper.

The browser puts each helper, with every process it starts, under a memory ceiling: a job
object that refuses memory past `engines.memory_percent` of the computer's (50% unless
changed). A helper should let a page's process die of that and report `crashed` for its pages.

## Commands (browser → helper)

| `cmd` | Fields | Meaning |
|---|---|---|
| `open` | `url`, `init` | Create page `view`. Run the JavaScript `init` in every top-level document it loads, before the page's own scripts if possible. It's the shell's bridge (modes, hints, find, page messages). Then load `url`. Answer `ready`. |
| `navigate` | `url` | Load an address. |
| `reload` | | Reload. |
| `go` | `forward` (bool) | Back or forward in the page's history. |
| `zoom` | `percent` (int) | Page zoom; 100 is normal. |
| `focus` | | Give the page the keyboard. |
| `eval` | `script` | Run JavaScript in the top-level document. No result is sent back. |
| `click` | `x`, `y` (CSS px) | A real (trusted) click at that point, for link hints. |
| `show` | `visible` (bool) | The pane was shown or hidden. A helper may pause a hidden page's rendering and fire `visibilitychange`; the browser shows and hides the window itself either way. |
| `query` | `id` (int), `script` | Run JavaScript and send `answer` with the same `id`. For tests and diagnostics; answering every query with an error is allowed. |
| `adblock` | `on` (bool) | Ad blocking was switched on or off (`:ads`), for the whole helper (no `view`). Helpers without a blocker ignore it. |
| `close` | | The page is gone; free it. |
| `quit` | | Exit (no `view`). |

## Events (helper → browser)

| `ev` | Fields | Meaning |
|---|---|---|
| `hello` | `protocol` (int), `engine` | First message, no `view`. |
| `ready` | `surface` | The page exists. See [Surfaces](#surfaces). |
| `load-start` | | A document started loading (drives the tab's progress sweep). |
| `load-end` | | It finished, or failed. |
| `url` | `url` | The page's address changed (navigation, redirect, `pushState`). |
| `history` | `back`, `forward` (bool) | Whether back / forward can go anywhere. |
| `message` | `body` | The page's script called `window.__post(body)`. The browser decodes these (the shell bridge's messages, such as `hint-edit` or `shell-key:…`); pass them through untouched. |
| `new-window` | `url` | The page wants a new window (`target=_blank`, `window.open`). The browser opens it as a tab; don't open a window yourself. |
| `notice` | `text` | Something the user should see, shown in the status bar. It can go with a `view` or without. |
| `answer` | `id`, `value` or `error` | The result of `query` `id`, as a string. |
| `fullscreen` | `on` (bool) | The page entered or left fullscreen (a video's button). |
| `crashed` | `reason` | The page died (its renderer crashed) while the helper lives on. The browser shows the crash page and closes the page; `:reload` opens a new one. |
| `processes` | `pids` (list) | No `view`: the processes the helper started for pages, so `:resources` can name them. Send it again whenever the list changes. |

The page scripts need one thing from the helper: a `window.__post(string)` function in
every top-level document that ends up as a `message` event. How it gets there is the
helper's business. Trident wires it to `window.external`. Servo, which has no script
callback, has the browser's bridge poll a queue. Gecko has a
privileged script in every page, and WebKit a library of ours in its page processes.

## Surfaces

`ready` says how the page's picture reaches the pane:

```json
{"kind": "window", "handle": 2621678}
```

- **`window`**: a native top-level window (an HWND on Windows). Create it as a hidden
  popup. The browser makes it a child of its own window, then positions, sizes, shows
  and hides it. The helper should follow size changes (`WM_SIZE`) and never move or
  show it on its own. Keyboard focus moves in and out as the user clicks, and in
  Normal mode the page's script hands the shell's keys back (`shell-key:` messages),
  so the helper needs nothing extra for that. Leave `WS_EX_NOPARENTNOTIFY` off the
  page's window: the browser learns of real clicks from `WM_PARENTNOTIFY`, and without
  one it refuses the page's requests to copy, open a link or show the page source.
- **Wayland, later**: Wayland has no way to put one program's window inside another's.
  Helpers there will need another kind, most likely sharing rendered frames (dmabuf)
  that the browser composes into the pane. A browser that doesn't know a surface kind
  ignores that `ready`, so new kinds can be added without breaking old browsers.

## Writing a helper

- Read stdin on a thread of its own and hand commands to the thread that owns the
  engine. Engines usually insist on one UI thread.
- Flush stdout after every event.
- Send `url`, `history`, `load-start` and `load-end` as they change; the browser keeps
  no other view of the page.
- Never trust the page: run sandboxed where the OS allows (Trident uses an
  AppContainer), and don't act on `message` bodies yourself.
- For a quick test, have the browser start your helper instead of Trident's. Point
  `BROWSER_TRIDENT_LOG` at a file to see every line a helper sends.
