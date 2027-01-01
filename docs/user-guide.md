# User guide

This covers every mode and feature in detail. For the quick version see the
[README](../README.md); inside the browser, `:commands` lists every key and command
and `:help <topic>` jumps to one (`:help theme`, `:help selection`, `:help bangs`).

- [The window](#the-window)
- [Modes](#modes)
- [Opening pages](#opening-pages)
- [Tab types](#tab-types)
- [Splits](#splits)
- [Sessions, profiles and saved pages](#sessions-profiles-and-saved-pages)
- [The terminal](#the-terminal)
- [Ad blocking and privacy](#ad-blocking-and-privacy)
- [Settings](#settings)
- [Command bar tricks](#command-bar-tricks)
- [Resource monitor](#resource-monitor)
- [Errors](#errors)
- [The `:ai` assistant](#the-ai-assistant)
- [Updates](#updates)
- [What's new](#whats-new)
- [Engines: WebView2, Servo, Gecko, WebKit and Trident](#engines-webview2-servo-gecko-webkit-and-trident)

## The window

The window is borderless: the tab bar is on top, the command/status bar at the
bottom, and everything is driven from the keyboard. Drag the tab bar to move the
window; `:resize` and `:move` enter modes where `h`/`j`/`k`/`l` size or move it
(hold Shift for fine steps, Ctrl for big ones; `Esc` to finish), and `:f` toggles
fullscreen. Given values, they go straight there: `:resize 1200x800` (or `1200 800`)
sets the size in pixels and `:resize 50%x80%` as a share of the screen (minus the
taskbar), one value sets just the width; `:move 100 50` (or `10% 5%`) puts the
top-left corner there, and `:move center`, `left`, `right`, `top` or `bottom` snaps it. Fullscreen keeps the bars; `;` (below) hides them. A page going fullscreen
by itself (YouTube's fullscreen button) does hide them while it lasts.

### More than one window

`:detach` (`Ctrl+W d`) moves the current tab into a browser window of its own. In a split it
takes just the focused pane, and the split closes up around the gap; `:detach!` takes the
whole split. Nothing reloads: a page
carries on where it was and a terminal keeps running. Each window is a full browser
window with its own tabs, splits and bars. You can also drag a tab out of the tab strip:
the moment it's out past the window's edge it gets a window of its own, which follows the
pointer while you hold the button (dragging a window's only tab carries the whole window).
Let go to leave it there, or let go over another browser window's tab strip to put the tab
there instead, in front of the tab you dropped it on; the bar says which while you drag.
That's also how a detached tab goes home: carry it back over its window's tab strip, and
the detached window closes once it's empty. To pull one pane out of a split with the mouse,
Ctrl+drag inside it (a Ctrl+click without moving is still a click).
`:newwindow` (`:nw`, `Ctrl+W n`) opens an empty one instead.

- Move between windows with Alt+Tab, `:focus 2`, or `Ctrl+W ]` / `Ctrl+W [` (next /
  previous). `:windows` lists them; with more than one, each title reads
  `browser [2]` and the bar shows `win 2`.
- `:attach` (`Ctrl+W a`) in a detached window sends its tabs back to where they came
  from, and the window closes. A pane goes back into its split, beside the same pane, on
  the same side and at the same size (if that pane was closed meanwhile, it comes back as
  a tab). `:attach 3` sends them into window 3 instead, after its
  tabs; that's also how a `:newwindow` window is merged.
- Closing a window other than the first (Alt+F4) closes its tabs, the same as closing
  them one by one (`Ctrl+Shift+T` reopens them). A detached window also closes by itself when its
  last tab does; a `:newwindow` one stays, like the first.
- `:w` saves every window, and the next launch (or switching back to that profile)
  reopens each where it was, with its tabs, and still knows where a detached one's tabs
  go back to. A pane detached from a split comes back from a restart as a tab.
- `u` undoes the last change wherever it happened, switching to that window first:
  undoing a detach attaches it back, undoing an attach detaches it again, and `Ctrl+R`
  redoes. A change made in a window that has closed since is skipped.
- `:set windows.detach off` switches extra windows off.

The tab bar (or the top of the sidebar) has buttons for back `←`, forward `→` and reload
`↻`, so the browser works with the mouse too. They're yours to change: `:button <label>
<command>` adds a button that runs any command (`:button ✉ open -t mail.google.com`),
or replaces the one with that label; `:unbutton <label>` removes one; `:buttons` lists
them, `:buttons off` hides them all and `:buttons reset` brings the defaults back. They
live in `config.toml` too (`:theme` opens it), and `:ai` can change them.

`:sidebar` moves the tabs into a vertical sidebar on the left (like Zen browser) and
back; the choice is saved. Click a tab there to switch to it, or drag the empty part
below the tabs to move the window. `;` hides the tabs and the command bar so the page
fills the window, and `;` again brings them back. While they're hidden, `:` and `/`
still show the bar for as long as you type, and passthrough shows it too, so you can
always tell that keys are going to the page.

With no tabs open no browser engine is running at all (about 30 MB). The WebView2
engine starts with the first web tab, and quitting (or a crash) leaves no stray
processes behind.

Zoom comes in two independent kinds:

- `+` / `-` / `)` zoom the **page content** of web tabs.
- `Ctrl +` / `Ctrl -` / `Ctrl 0` zoom the **browser UI** (tab bar, command bar) and
  terminals.

## Modes

The browser is modal, like vim or qutebrowser. The mode decides where your keys go.

- **Normal**: the browser has the keyboard. `j`/`k` scroll, `h`/`l` scroll sideways,
  `Ctrl+D`/`Ctrl+U` move half a page, `gg`/`G` jump to top/bottom, `H`/`L` go
  back/forward, `r` reloads. `n`/`p` switch tabs, `1`–`9` jump to a tab
  (`Shift+1`–`9` for tabs 11–19), `<`/`>` move the current tab, `x` closes it.
  `u` undoes the last change, whatever it was: a tab you opened closes again, a tab you
  closed comes back where it was, a split or move is taken back (see [Splits](#splits));
  `Ctrl+R` redoes it. `Ctrl+Shift+T` reopens the last closed tab. `yy` copies the page
  address. Following links and opening pages in the same tab aren't undo steps: `H` goes
  back.
  Clicking a button, link or menu on a page lets the page keep the keyboard so its
  menu stays usable: arrow keys, Enter, Space and Tab operate it. Any other key hands
  the keyboard back to the browser and still counts, so `:` opens the command bar
  right away; `Esc` just hands it back. If the button opens a text field (a search
  icon, say), you're put in Insert mode to type there.
- **Command**: `:` opens the command bar. `o`/`O` prefill `open` (this tab) or
  `open -t` (new tab).
- **Insert**: `i`, or clicking/hinting a text field, lets you type into a page field.
  `Esc` leaves, and so does clicking away or navigating. The page sees that `Esc` too,
  so a search popup or dropdown attached to the field closes with it. It's meant for
  filling in a search box or a form.
- **Passthrough**: `Ctrl+V` sends *every* key to the page and stays on through clicks,
  navigation and fullscreen. It's for web apps that need the whole keyboard (web
  terminals, games, video players). `Ctrl+S` or `Shift+Esc` leaves.
- **Hint**: `f` labels every clickable element; type a label to click it. `F` (or
  typing the label in UPPERCASE) opens links in a new tab, and `yf` copies the link
  address instead. A hint on a text field focuses it and enters Insert. `Esc` cancels.
- **Scroll**: `s` labels scrollable boxes inside the page (a chat log, a code panel).
  Pick one and `h`/`j`/`k`/`l`, `gg`/`G`, `Ctrl+D`/`Ctrl+U` or `PgUp`/`PgDn` scroll only
  that box, which gets a cyan outline. `Esc` releases it.
- **Zap**: `z` labels the visible parts of the page (a sidebar, a banner, a header) in
  red; type a label to hide that part. While you type, the parts the label could still
  pick get a dashed outline. It stays in zap mode for the next one; `u` brings back the
  last, `Esc` finishes. Back in Normal mode `Z` brings back the last hidden part and
  `:unzap` all of them. Hidden parts come back on reload.
- **Selection**: `v` or `V` puts a cursor in the middle of the view. Move it with vim
  motions (`h`/`j`/`k`/`l`, `w`/`b`/`e`, `0`/`$`, `gg`/`G`), press `v` for a character
  selection or `V` for whole lines, and `y` to copy. `Esc` leaves. It works on web tabs,
  read tabs, and inside a box selected with `s`.
- **Find**: `/` searches the page as you type and highlights every match; `Enter` keeps
  the highlights, `n`/`N` step through them, `Esc` clears. Works on web, read and pager
  tabs.

Hints, Insert, Passthrough and web Selection mode rely on a small script injected into
the page, so they need JavaScript (not available on `:nojs` tabs).

Right-clicking a web page opens a small menu: **Copy** (the selection), and over a link
**Open in new tab** and **Copy link address** (plus **Copy image address** over an
image). On natively drawn surfaces (a terminal, a read tab, a pager, the command bar)
right-click copies the current selection.

## Opening pages

- `:open <url>` (`:o`) opens in the current tab; `:open -t <url>` or `:tabopen` (`:t`)
  opens a new tab, and `-n` opens a private (InPrivate) tab: `:open -tn <url>`.
- Text that isn't a URL goes to your search engine: `:open rust ownership`. The default
  is Google; change it with `:search ddg` (or `google`, `wiki`, … or any URL template
  with `%s` for the query).
- `:edit` (`:e`) puts the current address in the command bar so you can tweak it. It
  reopens in the tab's own mode, so editing a `:research` tab stays in `:research`.
- `:y` (`:yank`) copies the current address.
- `:nojs` toggles JavaScript off for new tabs; `:nojs <url>` opens one page without it.
- `browser <url>` from a terminal or another app opens the page as a new tab: in the
  browser that's already running if there is one, otherwise after restoring your session.
- Glance (as in Zen browser) opens a link in a card floating over the page you're on,
  which stays in view, dimmed, behind it: a quick look without leaving the page. `q`
  labels the links like `f` does (in purple), and the right-click menu has "Open in
  glance"; `:glance <url>` opens any address. The glance is an ordinary page, so hints,
  find and the rest work in it, and its own links open inside it. `t` keeps it as a
  tab; `x`, Esc or a click on the dimmed page closes it. `:glance clicks on` makes every
  plain link click open a glance, like Zen (Ctrl+click still opens normally);
  `:glance clicks off` goes back to `q` and the menu only.
- Drag a link into the browser (from another app, or from a page) and it opens in a new
  tab on your default engine. A page that takes dropped links itself, like an upload
  area or a text field, still gets them.
- `:default` registers the browser with Windows and opens Settings → Default apps, where
  you can pick it as your web browser (Windows doesn't let programs set that themselves).
  Links from other apps then open as new tabs. `:default remove` unregisters it.

## Tab types

- **Web** (`:open`): a normal WebView2 page.
- **Research** (`:research`, `:rs`): a normal page with JavaScript and images, but
  `<video>`, `<audio>`, iframes and embeds are removed as the page loads and changes.
  Good for "what's the best…" searches where you want pictures but not a video player
  and a dozen ad frames. Captcha widgets are left alone. Tinted cyan.
- **Read** (`:read <url>`): extracts the article and draws it natively, with no engine
  and nothing but text. Headings, code, lists, quotes and links are styled; images and
  media are left out. `f` follows links (in place), `H`/`L` step through read history,
  `r` re-extracts, `v` selects text. `:read <words>` shows search results you can follow.
  Tinted green. Best for docs, wikis and news.
- **Terminal** (`:te`): see [The terminal](#the-terminal). Tinted orange.
- **Pagers** (`:error`, `:errors`, `:res`, `:version`, `:history`, `:saved`, …):
  read-only vim buffers. `h`/`j`/`k`/`l`, `w`/`b`/`e`, `0`/`^`/`$`, `f`/`t` (with `;`/`,`),
  `gg`/`G`, `v`/`V` to select and `y` to yank, including text objects like `yiw` or `yi(`.

## Splits

Splits work like tmux: a tab in the tab bar can hold several panes, and each pane can
be any tab type.

- `Ctrl+W` then `s` / `v` splits stacked / side by side (also `:split` / `:vsplit`).
  It works on the welcome screen too, which splits into empty panes; closing every pane
  but one empty one brings the welcome screen back.
- `Ctrl+W` then `h`/`j`/`k`/`l` moves focus; `H`/`J`/`K`/`L` resizes (keep tapping,
  `Esc` to finish).
- `Ctrl+W` then `c` closes the focused pane; `Ctrl+W` then `m` grabs it so `h`/`j`/`k`/`l`
  swap it with its neighbours (`Enter` keeps, `Esc` reverts). `Ctrl+W` then a tab number
  pulls that tab into the split, and `Ctrl+W` then `b` (or vim's `T`) does the reverse:
  the focused pane leaves the split and becomes a tab of its own. `Ctrl+W` then `r` flips
  a split between side by side and stacked.
- Clicking a pane focuses it. Splits are saved with the session.
- `u` undoes the last change and `Ctrl+R` redoes it (also `:undo` / `:redo`): opening or
  closing a tab or pane, a split, moving, swapping or breaking out a pane, flipping or
  resizing a split, moving a tab. Undoing a close reopens the page in the pane it was in (a
  terminal restarts in its directory); undoing an open closes the tab, and redo opens it
  again. A run of resizes counts as one change.

Pop-up windows open inside the browser, never as separate windows. A link that opens
a new window becomes a tab. A pop-up that has to stay connected to its page (Gmail's
or Google's sign-in window, or a blank window the page fills in) opens as a narrow
pane beside the page, about as wide as it asked to be, with the keys, hints and vim
motions all working in it. It closes itself when it's done (a finished sign-in), or
close it with `x`. With ad blocking on, a pop-up to another site gets through when it
asks for a window size (as sign-in windows do) and a real click or key press opened
it, unless it's going to a known ad or scam domain. Other scripted pop-ups to other
sites are blocked, since that's how pop-unders work. In a private tab, pop-ups that
must stay connected to their page still open as their own window.

## Sessions, profiles and saved pages

**Sessions** are saved explicitly, vim-style: `:w` saves the open tabs (including splits
and terminal working directories), window position and size, zoom, ad blocking and search
settings. `:quit` (or `:leave`, `:l`) quits, and like closing the window it does *not*
save, so the last written session stays as it was. `:wl` saves and then quits. Vim's `:q`, `:wq` and `:x` don't
quit the browser, so a habit from a terminal can't close it. The next launch without a URL argument
restores it. Only the pages on screen load straight away; every other restored tab loads the
first time you switch to it, so opening a big session stays quick and light. Each save keeps the version it replaces as `session.toml.bak` (in
`%APPDATA%\browser\data`), but only if that version had tabs open, so an accidental empty save
can be undone by copying the backup over `session.toml` while the browser is closed.

**Profiles** are named snapshots of a whole workspace:

- `:saveprofile work` (`:sp work`) saves everything that's open as `work`.
- `:profile work` (`:p work`) switches to it; `:profile` or `:profiles` opens a picker
  (`Enter` switches, `d` deletes) and `:delprofile <name>` removes one.
  `:profile default` returns to the live session.
- `:saveprofile` is the only thing that writes a profile; `:w` never touches one.
- `:scratch` parks everything open and gives you an empty browser to try something in;
  `:scratch` again brings the parked tabs back.

History, customization and `:ai` chats are shared by all profiles.

**Saved pages**: `:save` (also `:bookmark`, `:favorite`) keeps the current page for later
and `:save <name>` gives it a label. `:saved` lists them (`Enter` opens, `Shift+Enter`
opens in a new tab, `d` deletes). They're written immediately and aren't affected by
profiles or `:restore`.

## The terminal

`:te` opens a native terminal tab running your shell. It uses Alacritty's terminal
engine and needs no web engine. Change the shell with `:shell <program>` (for example
`:shell nu`, `:shell cmd`, `:shell wsl`). The default is PowerShell: `pwsh` if
PowerShell 7 is installed, otherwise Windows PowerShell. `:shell` on its own shows the
current one, and `:w` saves your choice with the session.

- `i` enters Passthrough so keys go to the shell (`Esc` included).
- `Ctrl+S` gives the keyboard back to the browser and enters copy mode: a vim cursor
  over the output and scrollback (`h`/`j`/`k`/`l`, `w`/`b`, `f` to find, `v` to select,
  `y` to yank). `i` or `Enter` returns to the live shell.
- `/` in copy mode searches the whole scrollback, ignoring case. Every match is
  highlighted, starting from the newest one above the cursor; `n` goes further back
  through older output, `N` comes forward, `Esc` clears it.
- Links open in a new tab: hold `Ctrl` to underline the one under the pointer and
  `Ctrl`+click it, or label every link on screen and type a label: `s` in copy mode
  (it's the terminal's `f`, which is vim's find-char there), `Ctrl+Shift+O` while
  typing. Web addresses in the output count, and so do
  links programs mark (`ls --hyperlink`, compilers, `delta`); `file:` links don't
  open.
- `Ctrl+V` pastes; you can also drag to select, and double/triple-click takes a word/line.
- Programs that use the mouse (htop, lazygit, vim with `mouse=a`, tmux) get clicks,
  drags and the wheel; hold `Shift` to select text instead. In full-screen programs
  without mouse support (less, man, git's pager) the wheel scrolls with arrow keys.
- Bold, italic, dim, underlined and struck-through text show as such. The cursor
  takes the shape a program asks for (vim's insert-mode bar), blinks, and turns
  hollow while the terminal doesn't have the keyboard. Programs can copy to the
  clipboard (nvim, tmux, also over SSH), and the pane flashes when one rings the bell.
  Each of these can be switched off (see the `term.*` [settings](#settings)).
- Programs that use the kitty keyboard protocol (nvim, helix, fish, kakoune…) get
  keys the legacy encoding can't tell apart: Ctrl+I from Tab, Esc from Alt, Ctrl+Shift
  chords, Shift+Enter, and key releases when they ask.
- Input methods type into the terminal: a Japanese, Chinese or Korean IME (its
  composition window opens at the cursor), the emoji panel (`Win+.`) and tools that
  send Unicode text (AutoHotkey, on-screen keyboards).
- Typing `exit` closes the tab.
- `:te <command>` (with a command) runs it once and shows the output in the command bar.

Terminals run under Microsoft's ConPTY, the console host Windows Terminal ships, which
comes bundled with the browser. It's faster than Windows' own on heavy output and passes
through what Windows' own drops: colour queries (programs picking a light or dark theme),
curly/dotted/dashed underlines and underline colours. `:set term.bundled_conpty off` uses
Windows' own for terminals opened after that.

When you save the session, each terminal's working directory is saved too, and the next
launch reopens the shell there. How the directory is detected depends on the shell:

- **cmd**: automatic.
- **nushell**: automatic. For exact results while a long-running program is open, add
  `$env.config.shell_integration.osc9_9 = true` to `config.nu`.
- **PowerShell**: automatic (shell integration, below, sets it up at launch).
- **WSL**: the Linux directory isn't visible from Windows. Add this to the distro's
  `~/.bashrc` (for zsh, put the `printf` in a `precmd()` function) and restore re-enters
  WSL in the saved directory:

  ```bash
  __browser_cwd() { printf '\e]9;9;\\\\wsl.localhost\\%s%s\e\\' "$WSL_DISTRO_NAME" "${PWD//\//\\}"; }
  PROMPT_COMMAND=__browser_cwd
  ```

### Shell integration

The terminal knows where each prompt, command and its output is, so:

- In copy mode, `[` and `]` jump to the previous and next prompt, and `Y` copies the
  output of the command the cursor is in.
- A command that failed gets a red mark beside its prompt.
- When a command that ran 5 seconds or more finishes in a terminal you're not looking
  at, its tab shows ✓ (it worked), ✗ (it failed) or • (no result reported, or the
  terminal rang the bell) until you look; if the browser isn't in front, the taskbar
  flashes too.

PowerShell and cmd are set up automatically when the terminal starts (PowerShell keeps
whatever prompt your profile sets, starship and oh-my-posh included); cmd can't report
exit codes, so its commands get no ✗. Nushell marks its prompts by itself. For bash or
zsh (WSL), add the marks to the prompt, for example in `~/.bashrc`:

  ```bash
  PS0='\[\e]133;C\a\]'
  PS1='\[\e]133;D;$?\a\e]133;A\a\]'"$PS1"'\[\e]133;B\a\]'
  ```

`:set term.shell_integration off` turns all of this off (for terminals opened after),
and `:set term.notify_done off` just the tab marks.

## Ad blocking and privacy

Ad blocking is on by default:

- **uBlock Origin Lite**, bundled and loaded into WebView2, does the blocking: ad and
  tracker requests, ad containers, and YouTube's video ads.
- A **redirect and pop-up guard** stops pop-unders and forced redirects to known ad/scam
  domains (matched against EasyList, EasyPrivacy, uBlock's lists and Peter Lowe's list).
  An extension can't do this part, so the browser does it itself.

`:ads` toggles blocking (or `:adblock on|off`) and reloads the pages on screen so the
change takes hold. If the extension can't be switched on or off, the reason shows up in
`:errors`. `:extensions` lists installed extensions.

Other protections and toggles:

- Every download asks first: the bar shows the file, its size and the site, and `y` or
  `Enter` saves it to your Downloads folder (`n` or `Esc` cancels). Programs and installers
  get a red warning. Progress shows in the status bar; `:downloads` lists this session's
  downloads (`Enter` opens one, `e` shows it in its folder, `d` cancels or forgets it), and
  `:downloads dir <path>` changes where they go.
- `:cancel` (or `:stop`) stops everything in progress at once: an update or engine
  download (`:update install`, `:engine install`), every page download, and `:ai` answers
  still coming in. The bar says what it stopped.
- When a site asks for a permission (camera, microphone, location, notifications,
  downloading several files at once, …) the bar asks you instead of Edge's pop-up:
  `y` or `Enter` allows it, `n` or `Esc` blocks it. The site remembers your answer.
- Edge's "translate this page?" bar is disabled, and links routed through Google's
  `translate.goog` proxy go to the real site instead.
- Favicons come from WebView2's own cache, never from a third-party favicon service.
- `:clear history|cookies|cache|all [15m|1h|24h|7d|all]` erases browsing data.
- `:mute`, `:css`, `:video` and `:scrollbar` toggle muting, page styles, video players and scrollbars live, without a reload.
- A tab playing sound shows a speaker at the end of its entry in the tab strip; a muted tab shows it crossed out. `:mutetab` (`:mt`) mutes or unmutes the current tab, and `:mutetab 3` the third one. Muting a split tab mutes every page in it, and a muted tab stays muted when you open another page in it.
- **Sleeping tabs.** A web tab you haven't had on screen for 5 minutes goes to sleep: its scripts and timers stop and the engine frees what memory it can. Going back to it wakes it exactly as you left it, with no reload. After 2 hours off screen it's unloaded instead: its page process exits (the biggest saving), and it reloads from its address when you go back to it. The page you're looking at never sleeps, even with the browser minimized or behind other windows, and neither does a tab in another pane of a split. Tabs playing sound stay awake, and private tabs only sleep, never unload. The times are the `tabs.sleep_after` and `tabs.unload_after` [settings](#settings).
- Hovering a tab (in the strip or the sidebar) widens it to show its whole name, with a close button and, for a tab playing sound, a mute button. The close button closes the whole tab, every pane in it; `u` brings it back.
- Private tabs (`:open -n`) are never saved to the session or the closed-tab list.

## Settings

Almost everything the browser does on its own can be switched off or tuned. Each setting
is a line in `config.toml` (`:theme` opens it), and `:ai` can change them too ("load all
my tabs at startup", "keep more terminal scrollback").

- `:settings` (or a bare `:set`) lists them all with their values and what each does;
  `:settings <word>` lists the matching ones (`:settings terminal`).
- `:set tabs.speaker off` switches one off, `:set tabs.speaker` on its own flips it, and
  `:set tabs.speaker default` brings back the default.
- Numbers take a value: `:set term.scrollback 20000`. `:set term.scrollback` on its own
  says what it is and its range.
- `:set <key>?` says what a setting does. `Tab` after `:set ` cycles the keys.
- `:restore` (or `Ctrl+Alt+Shift+R` anywhere) puts every setting back to its default.

A few protections have no off switch on purpose: Trident's sandbox and its ActiveX and
download blocks, and the checksum check on updates. Turning them off would only open a way
in for an attack.

**Window and bars** (`[ui]`)

| Setting | Default | What it does |
|---|---|---|
| `ui.page_fullscreen` | on | A page going fullscreen (a video's fullscreen button) makes the window fullscreen; off: the page fills its pane and the window stays as it is. |
| `ui.page_fullscreen_hides_bars` | on | While a page has made the window fullscreen, the tab strip and command bar hide. |
| `ui.link_preview` | on | The address of the link under the pointer shows at the right of the command bar. |
| `ui.zoom_step` | 10 percent (1–100) | How much each zoom step changes the page (+ / -) or the browser UI (Ctrl+ / Ctrl-) by. |
| `ui.window_step` | 40 pixels (1–2000) | How far h/j/k/l move or resize the window in :move and :resize (Shift: a fifth of it, Ctrl: five times). |
| `ui.sidebar_width` | 190 pixels (80–1000) | How wide the tab sidebar is (:sidebar), at zoom 100%; never more than half the window. |

**Tabs** (`[tabs]`)

| Setting | Default | What it does |
|---|---|---|
| `tabs.lazy_load` | on | Restored tabs load only when first shown (off: every tab loads at launch). |
| `tabs.speaker` | on | Show a speaker on tabs playing sound, crossed out while muted. |
| `tabs.hover_buttons` | on | Hovering a tab widens it and shows its close and mute buttons. |
| `tabs.sleep` | on | Tabs you haven't looked at for 5 minutes go to sleep (scripts stop, memory freed) and wake exactly as they were; tabs playing sound stay awake ([tabs] sleep_after = minutes). |
| `tabs.unload` | on | Tabs you haven't looked at for 2 hours are unloaded and reload when you go back to them; never private tabs or tabs playing sound ([tabs] unload_after = minutes). |
| `tabs.hide_when_minimized` | off | While the browser is minimized, pages are told they're hidden (like Chrome), so they slow their timers and animations and stop drawing; some sites refresh when you come back. |
| `tabs.favicons` | on | Web tabs show their site's icon (from the engine's own cache, never a favicon service). |
| `tabs.type_tints` | on | Tabs are coloured by type: terminals orange, read tabs green, research tabs cyan, pagers red (private tabs keep their colour either way). |
| `tabs.load_animation` | on | A sweep runs along a tab while its page loads. |
| `tabs.drop_links` | on | A link dragged into the browser (from another app or a page) opens in a new tab; pages that take dropped links themselves still get them. |
| `tabs.sleep_after` | 5 minutes (1–10080) | How long a tab stays off screen before it goes to sleep (tabs.sleep). |
| `tabs.unload_after` | 120 minutes (1–43200) | How long a tab stays off screen before it's unloaded (tabs.unload). |
| `tabs.closed_kept` | 20 tabs (1–1000) | How many closed tabs Ctrl+Shift+T can reopen. |

**More than one window** (`[windows]`)

| Setting | Default | What it does |
|---|---|---|
| `windows.detach` | on | :detach (Ctrl+W d) moves the current tab or split into a window of its own; :attach (Ctrl+W a) sends it back where it came from; :focus N, Ctrl+W ] and [ move between windows. |
| `windows.drag_detach` | on | Drag a tab out of the window and it detaches at once into a window of its own that follows the pointer; let go over another window's tab strip to put it there; Ctrl+drag inside a pane pulls just that pane out (needs windows.detach). |

**Modes** (`[modes]`)

| Setting | Default | What it does |
|---|---|---|
| `modes.auto_insert` | on | Clicking or hinting a text field enters Insert so you can type; off: the browser keeps the keyboard until you press i. |
| `modes.page_keeps_keys` | on | Clicking a page's button or menu lets the page keep the arrows, Enter, Space and Tab so its menu works; off: the browser takes the keyboard straight back. |
| `modes.leave_insert_on_blur` | on | Clicking away from a field leaves Insert; off: only Esc (or navigating) leaves. |
| `modes.esc_reaches_page` | on | The Esc that leaves Insert reaches the page too, so a search popup tied to the field closes. |

**Glance** (`[glance]`)

| Setting | Default | What it does |
|---|---|---|
| `glance.enabled` | on | Glance can open links in a card over the page: q hints, the right-click entry and :glance <url> (see also :glance clicks). |

**Two-key commands** (`[keys]`)

| Setting | Default | What it does |
|---|---|---|
| `keys.window_prefix_ms` | 500 ms (100–10000) | How long Ctrl+W waits for the key that says what to do with splits and windows. |
| `keys.go_prefix_ms` | 1000 ms (100–10000) | How long g waits for the second g (gg). |
| `keys.yank_prefix_ms` | 2000 ms (100–10000) | How long y waits for what to copy (yy, yf). |

**Undo** (`[undo]`)

| Setting | Default | What it does |
|---|---|---|
| `undo.steps` | 50 changes (1–10000) | How many changes to tabs and splits u can take back. |

**Pages** (`[page]`)

| Setting | Default | What it does |
|---|---|---|
| `page.context_menu` | on | Right-clicking a page opens the browser's own menu (copy, open in new tab or glance, copy link); off: the engine's own menu. |
| `page.permission_prompts` | on | When a site asks for a permission (camera, microphone, location, notifications, …) the bar asks you (y/n); off: Edge's own pop-up asks. |

**Pop-ups** (`[popups]`)

| Setting | Default | What it does |
|---|---|---|
| `popups.as_panes` | on | A pop-up that has to stay tied to its page (a sign-in window) opens as a narrow pane beside it; off: as a window of its own. |

**Downloads** (`[downloads]`)

| Setting | Default | What it does |
|---|---|---|
| `downloads.ask` | on | Every download asks first in the bar (y saves, n cancels); off: files save straight to the downloads folder, but programs and installers still ask. |

**Ad blocking** (`[adblock]`)

| Setting | Default | What it does |
|---|---|---|
| `adblock.redirect_guard` | on | While ad blocking is on, pop-unders and forced redirects (to known ad and scam sites, or to another site with no click asking for it) are stopped. |

**Privacy** (`[privacy]`)

| Setting | Default | What it does |
|---|---|---|
| `privacy.skip_translate_proxy` | on | Links routed through Google's translate.goog proxy go to the real site instead. |
| `privacy.hide_translate_offer` | on | Edge's "translate this page?" offer is switched off (takes effect the next time the browser starts). |

**History** (`[history]`)

| Setting | Default | What it does |
|---|---|---|
| `history.record` | on | Visited addresses are remembered for autocomplete and :history (never for private tabs). |
| `history.size` | 300 addresses (1–100000) | How many visited addresses are remembered (the oldest go first). |

**Command bar** (`[cmdline]`)

| Setting | Default | What it does |
|---|---|---|
| `cmdline.right_fills_suggestion` | on | Right arrow at the end of the command line fills in the gray suggestion, like PowerShell and nushell (Tab and Ctrl+Right also do). |
| `cmdline.suggestions` | on | A gray suggestion completes what you type in the command bar (a command, a choice, an address); Tab, Ctrl+Right or Right takes it (Tab still cycles fixed choices with this off). |
| `cmdline.history_suggestions` | on | After :open, :tabopen, :read and friends, addresses from your history are suggested. |
| `cmdline.math` | on | An arithmetic expression in the command bar shows its result as you type; Enter replaces the line with it. |
| `cmdline.bangs` | on | A !key in a search jumps to that site's search (!yt lofi, dragon scimitar !osrs); off: it's searched for like any other word. |
| `cmdline.vim_quit_guard` | on | Vim's :q, :q!, :wq and :x don't quit the browser (use :quit or :wl); off: :q and :q! quit, :wq and :x save and quit. |
| `cmdline.message_secs` | 3 seconds (1–600) | How long a message stays in the command bar. |

**Read mode** (`read_width` at the top of `config.toml`)

| Setting | Default | What it does |
|---|---|---|
| `read.width` | 90 characters (0–1000) | How wide read mode's text column is; 0 uses the whole pane (also :readwidth). |

**Sessions** (`[session]`)

| Setting | Default | What it does |
|---|---|---|
| `session.restore_on_launch` | on | A launch reopens the tabs you last saved with :w; off: it starts with no tabs (window size, history and search engine still come back). |
| `session.backup` | on | Each :w keeps the session it replaces as session.toml.bak (only when that one had tabs). |

**Terminal** (`[term]`)

| Setting | Default | What it does |
|---|---|---|
| `term.mouse_reporting` | on | Terminal programs that read the mouse (htop, lazygit, vim) get clicks, drags and the wheel; Shift+drag still selects. |
| `term.text_styles` | on | Terminals draw bold, italic, dim, underlined and struck-through text. |
| `term.cursor_shape` | on | The terminal cursor takes the shape programs ask for (bar, underline) and turns hollow when the terminal doesn't have the keyboard. |
| `term.cursor_blink` | on | The terminal cursor blinks, unless a program asks for a steady one. |
| `term.clipboard_write` | on | Terminal programs can copy to the clipboard (nvim, tmux, also over SSH). |
| `term.visual_bell` | on | The terminal flashes when a program rings the bell. |
| `term.links` | on | Links in a terminal open in a new tab: Ctrl+click one, or label them all with s in copy mode (Ctrl+Shift+O while typing). |
| `term.search` | on | / in a terminal's copy mode searches its whole scrollback (n goes further back, N forward). |
| `term.bundled_conpty` | on | New terminals use the bundled Microsoft ConPTY (what Windows Terminal ships): colour queries, styled underlines, faster output; off uses Windows' own console host. |
| `term.shell_integration` | on | Terminals know where each prompt and command is: [ and ] jump between prompts in copy mode, Y copies a command's output, failed commands get a red mark (PowerShell and cmd are set up automatically). |
| `term.notify_done` | on | A command that ran 5s+ finishing (or the bell) in a terminal you're not looking at marks its tab with ✓/✗/•, and flashes the taskbar when the browser isn't in front. |
| `term.kitty_keyboard` | on | Terminal programs can use the kitty keyboard protocol (nvim, helix, fish): Ctrl+I apart from Tab, Ctrl+Shift chords, key releases. |
| `term.alternate_scroll` | on | In full-screen terminal programs without mouse support (less, man, git's pager) the wheel scrolls with arrow keys. |
| `term.close_on_exit` | on | A terminal whose shell ends (typing exit) closes its tab; off: the tab stays with its output until you close it. |
| `term.restore_cwd` | on | :w saves each terminal's working directory and the next launch reopens the shell there. |
| `term.ime` | on | Input methods (Japanese, Chinese, Korean IME, the emoji panel Win+.) type into terminals, with their window at the cursor. |
| `term.scrollback` | 5000 lines (0–100000) | How many lines of output each new terminal keeps for scrolling back. |
| `term.notify_after` | 5 seconds (0–86400) | How long a command must run before it finishing off screen marks its tab (term.notify_done). |
| `term.blink_stop_after` | 5 seconds (0–3600) | The terminal cursor stops blinking after this long without typing or output; 0: it never stops. |

**The `:ai` assistant** (`[ai]`)

| Setting | Default | What it does |
|---|---|---|
| `ai.wait_on_rate_limit` | on | When Groq's free tier says to slow down, :ai waits the time it asks (up to about a minute, three times) and carries on by itself; off: the request stops with the error. |
| `ai.markdown` | on | :ai answers are rendered (headings, lists, tables, code); off: shown as the plain text Groq sent. |
| `ai.save_chats` | on | :ai chats are saved for :aihist and come back after a restart; off: nothing is written, chats last only until you quit. |
| `ai.chats_kept` | 100 chats (1–10000) | How many :ai chats are kept (the oldest go first). |

**Updates** (`[updates]`)

| Setting | Default | What it does |
|---|---|---|
| `updates.whats_new_notice` | on | The first launch after an update says so in the bar and points at :news. |
| `updates.check_hours` | 6 hours (1–720) | How often the browser checks for an update while it runs (and at launch, if it has been this long). |

**Engines** (`[engines]`)

| Setting | Default | What it does |
|---|---|---|
| `engines.trident` | off | Trident (Internet Explorer 11's engine, for testing old sites) can open pages: :engine trident; also :engine install trident / remove trident. |
| `engines.picker_on_launch` | on | The engine picker (choose Servo / Gecko / WebKit / Trident) opens once on the first launch that has it; :engine pick opens it any time. |
| `engines.servo_follows_updates` | on | After the browser updates, an installed Servo is downloaded again for the new version (Servo only works with its own version; off: it stops working until :engine install servo). |
| `engines.gecko_follows_updates` | on | When the browser updates to a newer Firefox engine, an installed Gecko is downloaded again (off: it stays on the old one, without Firefox's security fixes). |
| `engines.webkit_follows_updates` | on | When the browser updates to a newer WebKit, an installed one is downloaded again (off: it stays on the old one, without WebKit's security fixes). |
| `engines.memory_percent` | 50 percent (0–1000) | How much of the computer's memory Servo, Gecko, WebKit or a Trident page may each take; one that wants more is stopped, so a runaway page can't freeze Windows; 0: no limit (applies when the engine next starts). |

**Network** (`[network]`)

| Setting | Default | What it does |
|---|---|---|
| `network.parallel_downloads` | on | Updates and engine downloads are fetched in pieces over 6 connections at once, several times faster where each single connection is slow (off: one connection). |
| `network.connections` | 6 connections (1–32) | How many connections an update or engine download uses at once (network.parallel_downloads). |

**Diagnostic log** (`[log]`)

| Setting | Default | What it does |
|---|---|---|
| `log.enabled` | on | The browser keeps a detailed diagnostic log of each launch (:logs); takes effect at the next launch. |
| `log.focus` | on | The diagnostic log records which app is in front and which window holds the keyboard (program names only, never window titles), to track down keys going missing after switching back to the browser. |
| `log.keep_days` | 14 days (1–3650) | Logs older than this are deleted at launch. |
| `log.keep_mb` | 200 MB (10–100000) | The logs folder is kept under this size (the oldest go first). |

## Command bar tricks

- **Editing**: arrows, `Ctrl+arrows` by word, `Home`/`End`, `Shift` to select, `Ctrl+A`,
  `Ctrl+C`/`X`/`V`, `Ctrl+W` or `Ctrl+Backspace` delete a word, `Ctrl+U` deletes to the
  start. `Esc` cancels.
- **Autocomplete**: a dim suggestion completes the command name, or an address from your
  history; `Tab`, `Ctrl+Right`, or `Right` with the caret at the end of the line (as in
  PowerShell and nushell; `cmdline.right_fills_suggestion`) accepts it. On commands with fixed choices (`:adblock`,
  `:clear`, `:theme`, …) `Tab`/`Shift+Tab` cycle them.
- **Bangs**: a `!key` anywhere in a search jumps to that site's search, DuckDuckGo-style.
  `!yt lofi` searches YouTube, `dragon scimitar !osrs` the RuneScape wiki. A bang with no
  query opens the site's home page. The bangs are the 13,000+ of
  [Kagi's list](https://github.com/kagisearch/bangs) (the ones Helium uses), built in and
  offline: `:bangs` lists them all (`/` searches the list), `:bangs <word>` filters by key
  or name, `:bang <key>` says what one does. Add your own with `:bang <key> <url>`, putting
  `%s` where the search goes (`:bang rs https://runescape.wiki/?search=%s`); yours win over
  Kagi's for the same key. `:unbang <key>` removes a bang (yours, or switches off one of
  Kagi's), and `:resetbangs <key>` brings it back (`:resetbangs` alone resets them all).
  `:ai` can do all of this too ("add a !rs bang for the RuneScape wiki", "I removed a bang
  by accident").
- **Maths**: type an expression (`+ - * / % ^`, parentheses) to see the result live;
  `Enter` replaces the line with it so you can keep going.
- **Aliases**: `:alias gh open github.com` makes `:gh` open GitHub; `:unalias gh` removes it.
- **Themes**: `:theme` changes the bar colours, height and terminal font and colours;
  `:restore` (or `Ctrl+Alt+Shift+R` anywhere) resets all customization.

## Resource monitor

`:res` shows the browser's real footprint across its whole process tree (the browser,
every WebView2 process and every terminal): total and per-process memory, CPU and disk
I/O, refreshed about once a second. Selecting text pauses the refresh so rows don't move
while you copy.

Copies of `browser.exe` that run another engine's pages are labelled with it:
`(servo)` for the Servo helper and its content processes, and `(trident)` for
Trident's sandboxed helpers. `(gecko)` marks the Gecko helper and its engine's `firefox.exe`, and
`(webkit)` the WebKit helper and its engine's processes. These
engines run outside the browser process, so a crash in one takes down only its own pages.

Task Manager files WebView2's processes under a separate "WebView2 Manager" group, so
`:res` is the easiest place to see the true total.

## Errors, warnings and messages

Everything the status bar says is kept for the session, with the command that caused it
and a timestamp:

- `:err` opens the latest error in a pager, `:errors` all of them. Errors show in red:
  a page that couldn't load, a crashed engine, an extension or download that failed.
- `:warn` opens the latest warning, `:warns` all of them. Warnings show in amber:
  a blocked pop-up or redirect, a page that stopped responding, an engine helper process
  that restarted, a background update check that failed.
- `:msg` (`:messages`) shows everything: messages, warnings and errors, in order.

### The diagnostic log (early development)

While the browser is in early development it keeps a **very detailed log** of every
launch, so a crash, a freeze or a lost session can be traced afterwards, by you or by an
AI reading the file. It records nearly everything: the launch (version, arguments,
profile), every command, the addresses tabs open and navigate to, every page load
(reloads included), tabs going to sleep, waking and unloading, every session save and
load (with the file and the number of tabs), profile switches, mode changes, clicks, the
browser's own keys, every message, warning and error, update steps, engine failures, and
crashes: a Rust panic with its backtrace, or a native crash with a minidump (`.dmp`)
beside the log. It also notes when the browser comes to the front, which program takes
the front from it, and which window holds its keyboard (program names and window kinds
only, never window titles), so keys that go missing after switching back can be traced;
`:set log.focus off` stops that part.

It never records what you type into pages, terminals, prompts or the command line (the
finished command is logged when it runs), or the addresses of private tabs.

- `:logs` opens this launch's log in a vim tab, on the newest line.
- `:logs folder` opens the folder (`%LOCALAPPDATA%\browser\data\logs`): one
  `browser-<date>_<time>-pid<pid>.log` per launch.
- Logs older than 14 days are deleted at launch, and the folder is kept under 200 MB.
- A log that doesn't end with `[exit] shutdown complete` belongs to a launch that
  crashed or was killed.

This level of detail is temporary. It will be cut back once the browser matures.

## The `:ai` assistant

`:ai` opens an assistant that can act on the browser for you: "open github and gmail side
by side", "wipe my cookies from the last hour", "make the command bar taller and green".
It uses [Groq](https://groq.com/); the first time, it asks for your API key, which is
stored in the browser's data folder. `:model` picks the model, and `:aihist` lists past
chats. The `:commands` page lists everything it can do.

Groq's free tier allows about 8,000 tokens a minute, and a multi-step request can run
into that. The assistant then waits as long as Groq asks (usually under half a
minute) and carries on by itself; the chat shows the countdown.

`i` starts typing a question, Enter sends it, and Esc or Ctrl+S leaves the field.
Answers are rendered: headings, lists, tables, links and code blocks show formatted,
and `v`/`y` select and copy the text without the markdown syntax. `H`/`L` step
through saved chats.

## Updates

The browser updates itself. It checks at launch and every few hours; a newer version is
downloaded in the background, checked against the checksum published with the release,
and installed when you quit, so the next launch is the new version. The status bar shows
`[0.4.0 installs when you quit]` for a few seconds once it's downloaded. Nothing asks
for permission: the installer is per-user.

`:update` checks now and shows what's in the new version; `:update install` installs it
right away and restarts the browser with your tabs. `:update notify` only announces new
versions (install them with `:update install`), `:update off` stops checking, and
`:update auto` goes back to the default.

Copies installed by 0.3.0 or earlier live in Program Files; the first `:update install`
moves them to the per-user install (Windows asks once, to remove the old copy). Updating
only works for a copy installed with the installer; a copy built from source updates with
`git pull`.

## What's new

`:news` (or `:changelog`) opens a new tab showing what changed in each release, newest
first; `f` follows a commit link. The first launch after an update says so in the
status bar.

## Engines: WebView2, Servo, Gecko, WebKit and Trident

Web pages render in one of five engines. **WebView2** (Microsoft Edge's Chromium,
built into Windows) is the default and the only one that comes with the browser.
The other four are optional:
- **[Servo](https://servo.org/)**, an independent engine written in Rust, is a separate
  download of about 50 MB.
- **Trident**, Internet Explorer 11's engine for testing old sites, is built into
  Windows, so there's nothing to download. It's off until you switch it on.
- **Gecko**, Firefox's engine, is a separate download of about 95 MB from Mozilla (about
  360 MB once unpacked). You don't need Firefox.
- **WebKit**, Safari's engine, is a separate download of about 65 MB (about 180 MB once
  unpacked). You don't need a Mac.

- The first time you start a browser that has it, a short page asks which of
  Servo, Gecko, WebKit and Trident you want, all unticked: Enter ticks or unticks a row, and Enter on *Apply*
  installs the ticked ones (and removes unticked ones you had). `:engine pick` opens it
  again any time; the `engines.picker_on_launch` setting turns off the first-launch one.
- `:engine install servo` downloads Servo for your version of the browser, checks it,
  and unpacks it into `%LOCALAPPDATA%\browser\data\engines`. `:engine remove servo`
  deletes it (close or switch its tabs first). `:engine install gecko` and
  `:engine remove gecko` do the same for Gecko, and with `webkit` for WebKit.
- `:engine install trident` switches Trident on, and `:engine remove trident` off
  (the `engines.trident` setting).
- `:engines` lists the engines and whether each is installed.
- `:engine servo` (or `gecko`, `webkit`, `trident`) reopens the current page in that engine;
  `:engine webview2` goes back.
- `:engine default servo` makes new web tabs open in Servo.

When the browser updates, it fetches the matching Servo by itself and keeps using the
old one until that's done: the browser and Servo always need to be the same version. An
installed Gecko or WebKit is kept up to date the same way, for its security fixes
(`engines.gecko_follows_updates`, `engines.webkit_follows_updates`).

The engines can sit side by side in a split. Modes, every hint type (`f`, `F`,
`yf`, `s`), zoom and history work the same in either.

Servo's limits for now: no extensions (so no uBlock Origin; the browser blocks ad and
tracker requests itself, from the same filter lists, and a page-side script hides ad
containers), no private (`:open -n`) or no-JavaScript (`:nojs`) tabs, no downloads, and
selecting page text is limited. Many sites render or behave differently than in
Chromium; YouTube, for one, shows its page but not its videos yet, so use
`:engine webview2` there. Servo keeps its own cookies and storage, so you sign in to sites separately
in each engine. Switching engines reopens the page's address; form contents and other
page state don't carry over.

If a page crashes, in any engine, only its pane is affected: it shows what happened,
and `:reload` opens the page again, starting a new engine if the whole engine stopped.
Servo runs in a helper process of its own, shared by all Servo tabs, which exits a few
seconds after the last one closes.

**Trident** is for checking old intranet, government and bank sites that only ever
worked in Internet Explorer, not for everyday browsing. Its tabs are marked `[ie]`.
- **Sandboxed:** IE's engine is old and a favourite target for attacks, so every
  Trident tab runs in its own sandboxed process (a Windows AppContainer). A page there
  can reach the network, but not your files, the browser's profile or other engines'
  cookies, and it can't start programs.
- **Safety settings on top:** ActiveX controls that aren't marked safe, installing
  controls, Java and IE's own downloads are always blocked. Safe built-in controls like
  `Microsoft.XMLHTTP`, which old sites rely on, still work.
- **Crashes:** a crash takes down only that tab, which `:reload` reopens.
- **What works:** modes, hints, zoom and history work as in the other engines.
- **What doesn't:** there's no ad blocking, no private or no-JavaScript tabs and no
  downloads. Pages render in IE11 mode unless they ask for an older one.
- **Sign-ins:** Trident keeps its own cookies, apart from the other engines.

**Gecko** is for checking how a page looks and works in Firefox. `:engine install gecko`
downloads it, then `:engine gecko` opens the current page in it.
- **It's the real engine:** the download is Mozilla's official Firefox, kept in the
  browser's own folder. Only its engine is used, so none of Firefox's windows or menus ever
  show. `:res` and Task Manager list it as `firefox.exe`.
- **Your own Firefox isn't touched,** if you have one: the two don't share tabs, bookmarks,
  add-ons, cookies or sign-ins.
- **Memory:** all Gecko tabs share one engine, which takes a few hundred megabytes and
  closes after the last of them.
- **Crashes:** a crashed page takes down only its tab. If the engine stops, all Gecko tabs
  show what happened, and `:reload` starts it again.
- **Downloads** go straight to your downloads folder. The browser says so, but doesn't list
  them.
- **Protection:** Firefox's own warnings about dangerous sites work, and the browser's keys
  and scripts are out of a page's reach, as in WebView2.
- **What doesn't work:** there's no ad blocking, and no private or no-JavaScript tabs.
  Sites can't ask for your location, camera, microphone or notifications: they're told no.
  A sign-in window that has to stay tied to its page opens as a separate tab, so some
  "sign in with…" buttons don't finish.
- **Cookies** stay after `:engine remove gecko`, in `%LOCALAPPDATA%\browser\data\gecko`;
  delete that folder to be rid of them.

**WebKit** is for checking how a page looks and works in Safari, without a Mac.
`:engine install webkit` downloads it, then `:engine webkit` opens the current page in it.
- **No sandbox:** the other engines wall their pages off from your PC, and this build of
  WebKit can't. Use it for your own sites and ones you trust, not for everyday browsing.
- **It's WebKit, not Safari:** the download is the Windows build that Microsoft's
  [Playwright](https://playwright.dev/) publishes for testing websites. Apple's fonts, some
  video formats and an iPhone's touch behaviour aren't in it.
- **Memory:** all WebKit tabs share one engine, which closes after the last of them. Each
  site has a process of its own in it. Expect most of a gigabyte for even one page, and more
  with every other site.
- **Crashes:** a crashed page takes down only its tab. If the engine stops, all WebKit tabs
  show what happened, and `:reload` starts it again.
- **Protection:** the browser's keys and scripts are out of a page's reach, as in WebView2.
  Servers with a bad certificate are always refused.
- **What doesn't work:** videos that are sent in pieces (YouTube's, for one), fullscreen,
  downloads and ad blocking, and there are no private or no-JavaScript tabs. Sites that ask
  for your location, camera, microphone or notifications are told no. A sign-in window that
  has to stay tied to its page opens as a separate tab, so some "sign in with…" buttons
  don't finish.
- **Cookies** stay after `:engine remove webkit`, in `%LOCALAPPDATA%\browser\data\webkit`;
  delete that folder to be rid of them.
