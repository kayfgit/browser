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
- [Command bar tricks](#command-bar-tricks)
- [Resource monitor](#resource-monitor)
- [Errors](#errors)
- [The `:ai` assistant](#the-ai-assistant)
- [Updates](#updates)
- [What's new](#whats-new)
- [Engines: WebView2, Servo and Trident](#engines-webview2-servo-and-trident)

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
  Each of these can be switched off (see the `term.*` settings below).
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
- **Sleeping tabs.** A web tab you haven't had on screen for 5 minutes goes to sleep: its scripts and timers stop and the engine frees what memory it can. Going back to it wakes it exactly as you left it, with no reload. After 2 hours off screen it's unloaded instead: its page process exits (the biggest saving), and it reloads from its address when you go back to it. The page you're looking at never sleeps, even with the browser minimized or behind other windows, and neither does a tab in another pane of a split. Tabs playing sound stay awake, and private tabs only sleep, never unload. The times are `sleep_after` and `unload_after` (minutes) in the `[tabs]` table of `config.toml`.
- Hovering a tab (in the strip or the sidebar) widens it to show its whole name, with a close button and, for a tab playing sound, a mute button. The close button closes the whole tab, every pane in it; `u` brings it back.

**Settings.** Each of these behaviours can be switched off. `:set` lists them with
their values; `:set tabs.speaker off` switches one off, `:set tabs.speaker default`
brings back the default, `:set tabs.speaker` on its own flips it, and
`:set tabs.speaker?` says what it does. They live in
the `[tabs]` and `[term]` tables of `config.toml` (`:theme` opens it), and `:ai` can change them too
("load all my tabs at startup").

| Setting | Default | What it does |
|---|---|---|
| `tabs.lazy_load` | on | Restored tabs load only when first shown; off loads every tab at launch. |
| `tabs.speaker` | on | A speaker on tabs playing sound, crossed out while muted. |
| `tabs.hover_buttons` | on | Hovering a tab widens it and shows its close and mute buttons. |
| `tabs.sleep` | on | Tabs off screen for 5 minutes (`[tabs] sleep_after`) go to sleep, and wake exactly as they were. |
| `tabs.hide_when_minimized` | off | While the browser is minimized, pages are told they're hidden (like Chrome), so they slow down and stop drawing. Some sites refresh when you come back. |
| `engines.trident` | off | Trident (Internet Explorer 11) can open pages (`:engine install trident` / `remove trident` flip it). |
| `engines.picker_on_launch` | on | The engine picker opens once on the first launch that has it (`:engine pick` opens it any time). |
| `network.parallel_downloads` | on | Updates and engine downloads are fetched in pieces over 6 connections at once: several times faster where each single connection is slow (GitHub's file servers often are). Off: one connection. |
| `windows.drag_detach` | on | A tab dragged out of the window detaches at once into a window of its own that follows the pointer; let go over another window's tab strip to put it there. Off: a drag only moves tabs along the strip. |
| `windows.detach` | on | `:detach` moves a tab into a window of its own and `:newwindow` opens an empty one (see *More than one window*). Off: both explain they're switched off. |
| `cmdline.right_fills_suggestion` | on | Right arrow at the end of the command line fills in the gray suggestion, like PowerShell and nushell. Off: Right only moves the caret (Tab and Ctrl+Right still accept). |
| `log.focus` | on | The diagnostic log notes which app is in front and which window holds the browser's keyboard (program names only, never window titles), to track down keys going missing after switching back to the browser. |
| `tabs.unload` | on | Tabs off screen for 2 hours (`[tabs] unload_after`) are unloaded, and reload when you go back to them. |
| `term.mouse_reporting` | on | Terminal programs that use the mouse get clicks, drags and the wheel (`Shift`+drag still selects). |
| `term.text_styles` | on | Terminals draw bold, italic, dim, underlined and struck-through text. |
| `term.cursor_shape` | on | The terminal cursor takes the shape programs ask for and turns hollow without the keyboard; off is always a solid block. |
| `term.cursor_blink` | on | The terminal cursor blinks (it stops after 5 seconds idle), unless a program asks for a steady one. |
| `term.clipboard_write` | on | Terminal programs can copy to the clipboard. |
| `term.visual_bell` | on | The terminal flashes when a program rings the bell. |
| `term.links` | on | Terminal links open in a new tab (`Ctrl`+click, or `s` in copy mode / `Ctrl+Shift+O` while typing to label them). |
| `term.search` | on | `/` in a terminal's copy mode searches its whole scrollback. |
| `term.shell_integration` | on | Terminals know their prompts: `[`/`]` jump between them and `Y` copies a command's output in copy mode, failed commands are marked; PowerShell and cmd are set up automatically. |
| `term.notify_done` | on | A command that ran 5s+ finishing (or the bell) in a terminal off screen marks its tab with ✓/✗/•, and flashes the taskbar when the browser isn't in front. |
| `term.kitty_keyboard` | on | Terminal programs can use the kitty keyboard protocol (Ctrl+I apart from Tab, Ctrl+Shift chords, key releases). |
| `term.ime` | on | Input methods (Japanese/Chinese/Korean IME, the emoji panel) type into terminals, with their window at the cursor. |
| `term.bundled_conpty` | on | New terminals run under the bundled Microsoft ConPTY (what Windows Terminal ships); off uses Windows' own console host. |
- Private tabs (`:open -n`) are never saved to the session or the closed-tab list.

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
Trident's sandboxed helpers. Both engines run outside the browser process, so a crash
in either takes down only its own pages.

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

## Engines: WebView2, Servo and Trident

Web pages render in one of three engines. **WebView2** (Microsoft Edge's Chromium,
built into Windows) is the default and the only one that comes with the browser.
The other two are optional:
- **[Servo](https://servo.org/)**, an independent engine written in Rust, is a separate
  download of about 50 MB.
- **Trident**, Internet Explorer 11's engine for testing old sites, is built into
  Windows, so there's nothing to download. It's off until you switch it on.

- The first time you start a browser that has it, a short page asks which of the
  two you want, all unticked: Enter ticks or unticks a row, and Enter on *Apply*
  installs the ticked ones (and removes unticked ones you had). `:engine pick` opens it
  again any time; the `engines.picker_on_launch` setting turns off the first-launch one.
- `:engine install servo` downloads Servo for your version of the browser, checks it,
  and unpacks it into `%LOCALAPPDATA%\browser\data\engines`. `:engine remove servo`
  deletes it (close or switch its tabs first).
- `:engine install trident` switches Trident on, and `:engine remove trident` off
  (the `engines.trident` setting).
- `:engines` lists the engines and whether each is installed.
- `:engine servo` (or `:engine trident`) reopens the current page in that engine;
  `:engine webview2` goes back.
- `:engine default servo` makes new web tabs open in Servo.

When the browser updates, it fetches the matching Servo by itself and keeps using the
old one until that's done: the browser and Servo always need to be the same version.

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
