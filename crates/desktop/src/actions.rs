//! The browser **action layer** — one registry of named, described, parameterized
//! operations that change browser state or data, and one [`App::perform`] entry
//! point that runs them. This is the foundation for letting the `:ai` assistant
//! "mess with the browser" without a config panel or a command per knob: the `:`
//! command bar routes `:clear cookies 15m` here, and the assistant is handed
//! [`groq_tools`] (built from this same registry) as its tool menu, so a model
//! choice like `clear(what=history, period=24h)` dispatches through the exact same
//! code and descriptions. One surface, one source of truth.
//!
//! Actions take named string arguments drawn from fixed `values` lists, so the same
//! [`ActionSpec`] serves command autocomplete, the `:commands` help, and the OpenAI
//! tool schema with no bespoke schema language. As the surface grows (tabs, toggles,
//! navigation, chrome customization…) those verbs migrate here too; for now it hosts
//! the privacy/data actions.

use serde_json::Value;

use crate::app::now_epoch;
use crate::data::DataKind;
use crate::panes::SplitDir;
use crate::App;

/// One argument of an action: its `name`, the `values` it accepts, whether it's
/// `required`, and a `desc` written to guide the assistant.
pub(crate) struct ParamSpec {
    pub(crate) name: &'static str,
    pub(crate) values: &'static [&'static str],
    pub(crate) required: bool,
    pub(crate) desc: &'static str,
}

/// One invokable browser action: a stable `name`, a one-line `summary` (written to
/// read as an instruction to the assistant as much as to a person), and its `params`.
pub(crate) struct ActionSpec {
    pub(crate) name: &'static str,
    pub(crate) summary: &'static str,
    pub(crate) params: &'static [ParamSpec],
}

/// Every action the browser exposes through [`App::perform`] — the single list the
/// command bar, the help page, and the assistant all read from. A param with an
/// empty `values` list is free text (no fixed choices).
pub(crate) const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        name: "clear",
        summary:
            "Erase stored browsing data, optionally only one site's or only from a recent \
                  time window. Use when the user asks to clear/delete/wipe history, cookies, \
                  cache, or everything (e.g. \"clear the last 24h history\", \"wipe the last \
                  15 min cache\", \"remove reddit.com's cookies\"). When the user names a \
                  site, ALWAYS pass `site` — leaving it out wipes that data for every site. \
                  For several kinds of one site's data (e.g. cookies and cache), make one \
                  call per kind.",
        params: &[
            ParamSpec {
                name: "what",
                values: &["history", "cookies", "cache", "all"],
                required: true,
                desc: "Which data to erase: history (the visited-URL list), cookies \
                       (sign-ins/sessions), cache (cached files), or all (a fresh profile).",
            },
            ParamSpec {
                name: "period",
                values: &["15m", "1h", "24h", "7d", "all"],
                required: false,
                desc: "How far back to erase; defaults to all time. 15m = last 15 minutes, \
                       1h = last hour, 24h = last day, 7d = last week, all = everything. \
                       With `site`, only history can be limited to a window.",
            },
            ParamSpec {
                name: "site",
                values: &[],
                required: false,
                desc: "Only erase this site's data, e.g. 'reddit.com' (its subdomains too). \
                       Omit to erase it for every site.",
            },
        ],
    },
    ActionSpec {
        name: "alias",
        summary: "Create or update a command alias — a short name typed after ':' that \
                  expands to a full command line (e.g. name 'gh' → 'open github.com', so \
                  ':gh' opens GitHub). Use when the user asks for a shortcut/alias. \
                  Aliases can't reuse a built-in command's name, and you can't create \
                  one that runs a terminal command (te/term) or changes the shell; \
                  tell the user to add those themselves with :alias.",
        params: &[
            ParamSpec {
                name: "name",
                values: &[],
                required: true,
                desc: "The alias name: a single word, no spaces, typed after ':', and \
                       not the name of a built-in command.",
            },
            ParamSpec {
                name: "expansion",
                values: &[],
                required: true,
                desc: "The command line it expands to, WITHOUT the leading ':' \
                       (e.g. 'open github.com', 'research -t', 'clear cache 15m').",
            },
        ],
    },
    ActionSpec {
        name: "unalias",
        summary: "Remove a command alias the user no longer wants.",
        params: &[ParamSpec {
            name: "name",
            values: &[],
            required: true,
            desc: "The alias name to remove.",
        }],
    },
    ActionSpec {
        name: "bang",
        summary: "Add or replace one of the user's bangs: typing '!key words' in an \
                  open/search target then searches a site for those words (e.g. key \
                  'osrs', url 'https://oldschool.runescape.wiki/?search=%s'). Use when \
                  the user asks for a bang or a search shortcut for a site. Thousands \
                  of bangs already exist (Kagi's list); adding one with the same key \
                  replaces it for this user.",
        params: &[
            ParamSpec {
                name: "key",
                values: &[],
                required: true,
                desc: "The key typed after '!': letters, digits, '.', '-' or '_'.",
            },
            ParamSpec {
                name: "url",
                values: &[],
                required: true,
                desc: "The site's search URL with %s where the search words go, \
                       e.g. https://example.com/search?q=%s.",
            },
        ],
    },
    ActionSpec {
        name: "unbang",
        summary: "Remove a bang: one the user added, or switch off one of Kagi's. \
                  resetbangs undoes it.",
        params: &[ParamSpec {
            name: "key",
            values: &[],
            required: true,
            desc: "The bang's key, without the '!'.",
        }],
    },
    ActionSpec {
        name: "resetbangs",
        summary: "Undo changes to the bangs: bring back a bang the user removed (or \
                  replaced with their own), or with no key, return every bang to Kagi's \
                  list. Use when the user removed a bang by accident, e.g. 'help, I \
                  removed a bang I use every day' — if they don't say which, reset all.",
        params: &[ParamSpec {
            name: "key",
            values: &[],
            required: false,
            desc: "The bang to restore, without the '!'. Leave empty to reset all.",
        }],
    },
    ActionSpec {
        name: "profile",
        summary: "Save, switch to, or delete a PROFILE — a named workspace holding the \
                  open tabs, the split layout, the window size/position and the UI \
                  settings, so a whole set-up can be put away and brought back. Use for \
                  'save this as my work profile', 'switch to personal', 'delete the old \
                  profile'. The special 'scratch' action toggles a temporary clean slate: \
                  it parks everything currently open and gives an empty browser, and \
                  running it again brings the parked layout back — use it when the user \
                  wants a fresh start / everything out of the way WITHOUT losing what \
                  they had. Switching always writes what was open to the live session \
                  first, so nothing is lost — but only 'save' ever writes a profile.",
        params: &[
            ParamSpec {
                name: "do",
                values: &["save", "load", "delete", "scratch", "list"],
                required: true,
                desc: "save = snapshot the current tabs/layout as profile <name>; load = \
                       switch to the saved profile <name> ('default' returns to the live \
                       session); delete = remove the saved profile <name>; scratch = toggle \
                       the temporary clean slate (no name needed); list = show the saved \
                       profiles.",
            },
            ParamSpec {
                name: "name",
                values: &[],
                required: false,
                desc: "The profile name, for save/load/delete (a short word like 'work' or \
                       'personal'). Not used by scratch/list.",
            },
        ],
    },
    ActionSpec {
        name: "bookmark",
        summary: "Keep the page that is open NOW for later, list the kept pages, or drop \
                  one. Use for 'save this page', 'bookmark this', 'add this to my \
                  favorites', 'what have I saved?', 'remove X from my saved pages'. \
                  Saving needs a page open — it always saves the CURRENT page, so open \
                  the page first if the user names one.",
        params: &[
            ParamSpec {
                name: "do",
                values: &["save", "list", "delete"],
                required: true,
                desc: "save = keep the current page; list = show the saved pages; \
                       delete = remove a saved page by name.",
            },
            ParamSpec {
                name: "name",
                values: &[],
                required: false,
                desc: "For save: an optional short label to file it under (defaults to \
                       the site/address). For delete: the name (or URL) of the saved \
                       page to remove. Not used by list.",
            },
        ],
    },
    ActionSpec {
        name: "restore",
        summary: "Reset ALL customization (aliases, appearance, and any other tunable \
                  settings) back to defaults. Use when the user asks to restore/reset \
                  defaults or undo their customizations.",
        params: &[],
    },
    ActionSpec {
        name: "theme",
        summary: "Customize the browser's appearance: the command/status bar HEIGHT, the \
                  interface COLOURS (the bar background and text, the accent/highlight \
                  colour, and the page background), where the TABS go (a top strip or a \
                  vertical sidebar), and the `:te` TERMINAL's font, font size, and colours. Use for requests like 'make the command bar 25% \
                  taller', 'set the bar background to green', 'change the terminal font \
                  to Cascadia Code', 'use the dracula terminal colours'. Only set the \
                  fields the user mentions; leave the rest out to keep them unchanged. \
                  The value 'default' resets a field to its built-in default.",
        params: &[
            ParamSpec {
                name: "bar_height_pct",
                values: &[],
                required: false,
                desc: "Command/status bar height as a percent of default: 100 = default, \
                       125 = 25% taller, 75 = shorter. Range 50–300.",
            },
            ParamSpec {
                name: "bar_bg",
                values: &[],
                required: false,
                desc: "Command/status (and tab) bar background colour: a name like 'green' \
                       or a hex like '#0a2a0a'.",
            },
            ParamSpec {
                name: "bar_fg",
                values: &[],
                required: false,
                desc: "Command/status bar text colour (name or hex).",
            },
            ParamSpec {
                name: "accent",
                values: &[],
                required: false,
                desc: "Accent/highlight colour — the active tab, caret, and focused-pane \
                       border (name or hex).",
            },
            ParamSpec {
                name: "bg",
                values: &[],
                required: false,
                desc: "Page and welcome-screen background colour (name or hex).",
            },
            ParamSpec {
                name: "tabs",
                values: &["top", "side"],
                required: false,
                desc: "Where the tabs go: top = a strip above the page (the default); \
                       side = a vertical sidebar on the left, like Zen browser.",
            },
            ParamSpec {
                name: "term_font",
                values: &[],
                required: false,
                desc: "Terminal (`:te`) font: an installed font's name (e.g. 'Cascadia \
                       Code', 'JetBrains Mono') or a .ttf/.otf path. 'default' returns \
                       to the built-in monospace.",
            },
            ParamSpec {
                name: "term_font_px",
                values: &[],
                required: false,
                desc: "Terminal font size in px at zoom 1.0 (e.g. 14). Range 6-72; \
                       'default' matches the interface font size again.",
            },
            ParamSpec {
                name: "term_scheme",
                values: &[],
                required: false,
                desc: "Terminal colour scheme (the 16 ANSI colours + default fg/bg). \
                       Built in: campbell (the default), dracula, gruvbox, nord, \
                       solarized, onedark, monokai. Any scheme installed with \
                       install_scheme works too.",
            },
            ParamSpec {
                name: "term_bg",
                values: &[],
                required: false,
                desc: "Terminal background colour (name or hex) — overrides the scheme's.",
            },
            ParamSpec {
                name: "term_fg",
                values: &[],
                required: false,
                desc: "Terminal default text colour (name or hex) — overrides the scheme's.",
            },
        ],
    },
    ActionSpec {
        name: "set",
        summary: "Change one of the browser's settings: switch an optional behaviour on                   or off, or set a number (a size, a time, a limit). Use for requests                   like 'load all my tabs at startup' (tabs.lazy_load off), 'hide the                   speaker icon on tabs' (tabs.speaker off), 'stop my terminal cursor                   blinking' (term.cursor_blink off) or 'keep more terminal scrollback'.                   Unless you're sure what a key does, call `settings` first.",
        params: &[
            ParamSpec {
                name: "key",
                values: crate::config::SETTING_KEYS,
                required: true,
                desc: "The setting to change (`settings` lists what each one does).",
            },
            ParamSpec {
                name: "value",
                values: &[],
                required: true,
                desc: "For an on/off setting: on, off or default. For a number setting: a                        whole number in its range, or default.",
            },
        ],
    },
    ActionSpec {
        name: "settings",
        summary: "List the browser's settings with their current values, defaults and                   what each one does, before changing one with `set` or to answer what                   can be changed. Give a word to list only the matching ones.",
        params: &[ParamSpec {
            name: "filter",
            values: &[],
            required: false,
            desc: "Only settings whose key or description contains this word (e.g.                    terminal, tabs, download).",
        }],
    },
    ActionSpec {
        name: "install_scheme",
        summary: "Download and install a `:te` terminal colour scheme by name from the \
                  published iTerm2-Color-Schemes and Gogh collections (hundreds of \
                  schemes — e.g. IBM 3270, Catppuccin Mocha, Tokyo Night, Rosé Pine), \
                  then apply it. Use when the user wants a terminal scheme that is \
                  neither built in nor installed — but ALWAYS ask the user to confirm \
                  first (it downloads from the internet); only call this after they \
                  agree. The download finishes in the background: a follow-up message \
                  reports the real outcome, so never claim success yourself. If the \
                  name matches several schemes, the result lists them: ask the user \
                  which one they want.",
        params: &[ParamSpec {
            name: "name",
            values: &[],
            required: true,
            desc: "The scheme to search the collection for, e.g. 'ibm 3270' or \
                   'catppuccin mocha'.",
        }],
    },
    ActionSpec {
        name: "open",
        summary: "Open a URL or search query — in the current tab/pane, or a new tab. \
                  For a side-by-side layout, 'split' first, then 'open' to fill the new pane.",
        params: &[
            ParamSpec {
                name: "target",
                values: &[],
                required: true,
                desc: "A URL (e.g. github.com) or a search query (anything not a URL is searched).",
            },
            ParamSpec {
                name: "where",
                values: &["current", "new"],
                required: false,
                desc: "Where to open it: the current tab/pane (default), or a new tab.",
            },
        ],
    },
    ActionSpec {
        name: "split",
        summary: "Split the layout into tmux-style panes so two pages show at once. The \
                  NEW pane becomes focused; give a target to open it there in the same \
                  step — that's how to put two sites side by side.",
        params: &[
            ParamSpec {
                name: "direction",
                values: &["vertical", "horizontal"],
                required: false,
                desc: "vertical = panes side by side (default); horizontal = stacked top/bottom.",
            },
            ParamSpec {
                name: "target",
                values: &[],
                required: false,
                desc: "A URL or search query to open in the new pane.",
            },
        ],
    },
    ActionSpec {
        name: "close",
        summary: "Close the current tab (or focused pane).",
        params: &[],
    },
    ActionSpec {
        name: "reopen",
        summary: "Reopen the most recently closed tab.",
        params: &[],
    },
    ActionSpec {
        name: "tab",
        summary: "Switch which tab is focused, to the next or previous one.",
        params: &[ParamSpec {
            name: "to",
            values: &["next", "previous"],
            required: false,
            desc: "Which tab to focus; defaults to next.",
        }],
    },
    ActionSpec {
        name: "navigate",
        summary: "Navigate the current page: go back or forward in its history, or reload it.",
        params: &[ParamSpec {
            name: "direction",
            values: &["back", "forward", "reload"],
            required: true,
            desc: "back or forward in history, or reload the current page.",
        }],
    },
    ActionSpec {
        name: "button",
        summary: "Change the clickable buttons on the tab strip (or the sidebar's top row) \
                  — by default back, forward, reload and + (new tab). A button has a short label and \
                  runs any browser command when clicked. Use for 'add a button that opens \
                  my mail', 'remove the reload button', 'hide the buttons'.",
        params: &[
            ParamSpec {
                name: "do",
                values: &["add", "remove", "off", "reset"],
                required: true,
                desc: "add = add or replace the button with this label; remove = drop \
                       it; off = hide all buttons; reset = the defaults again.",
            },
            ParamSpec {
                name: "label",
                values: &[],
                required: false,
                desc: "The button's text: a symbol or a short word, no spaces (e.g. ✉).",
            },
            ParamSpec {
                name: "command",
                values: &[],
                required: false,
                desc: "For add: the command it runs, without ':' (e.g. 'open -t mail.google.com').",
            },
        ],
    },
    ActionSpec {
        name: "docs",
        summary: "Read the browser's own documentation on a feature before answering a \
                  question about it. terminal_cwd: how :w saves and restores each \
                  terminal's working directory, per shell (cmd, nushell, PowerShell, \
                  WSL), and why a directory might not come back.",
        params: &[ParamSpec {
            name: "topic",
            values: &["terminal_cwd"],
            required: true,
            desc: "The feature to read about.",
        }],
    },
];

/// The registry as an OpenAI-style `tools` array for the Groq request: each action
/// becomes a `function` with an object schema whose properties are its params
/// (string + `enum` of accepted values). The assistant picks one and supplies args,
/// which [`App::perform`] runs.
pub(crate) fn groq_tools() -> Value {
    let tools: Vec<Value> = ACTIONS
        .iter()
        .map(|a| {
            let mut props = serde_json::Map::new();
            let mut required = Vec::new();
            for p in a.params {
                let mut schema = serde_json::Map::new();
                schema.insert("type".into(), Value::String("string".into()));
                schema.insert("description".into(), Value::String(p.desc.into()));
                // Only constrain to an enum when the param has fixed choices.
                if !p.values.is_empty() {
                    schema.insert("enum".into(), serde_json::json!(p.values));
                }
                props.insert(p.name.to_string(), Value::Object(schema));
                if p.required {
                    required.push(p.name);
                }
            }
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": a.name,
                    "description": a.summary,
                    "parameters": { "type": "object", "properties": props, "required": required },
                }
            })
        })
        .collect();
    Value::Array(tools)
}

/// Whether `name` is a real action in the registry — used to reject a model's
/// mangled/hallucinated tool name before it's echoed back to Groq (which 400s a
/// `tool_calls` entry naming a tool that wasn't in the request).
pub(crate) fn is_action(name: &str) -> bool {
    ACTIONS.iter().any(|a| a.name == name)
}

/// Whether an action targets the focused CONTENT tab/pane — so the AI dispatch must
/// move focus off the chat before running it (an `open`/`split` on the AI tab would
/// clobber the chat). Settings/data actions (theme, alias, clear, install_scheme, …)
/// don't touch the pane layout and must NOT trigger that blank-tab dance.
pub(crate) fn targets_content(name: &str) -> bool {
    matches!(
        name,
        "open" | "split" | "close" | "reopen" | "tab" | "navigate"
    )
}

/// Verbs an alias created by the assistant may not reach: they run programs on this
/// machine (`:te <cmd>` runs a shell command, `:shell` picks the program `:te` starts).
/// A page the assistant reads could otherwise talk it into planting one.
const AI_FORBIDDEN_VERBS: &[&str] = &["te", "term", "shell"];

/// Whether an alias may be named `name`: never after a built-in command (it would
/// silently change what that command does) or a `!bang`.
pub(crate) fn shadows_builtin(name: &str) -> bool {
    name.starts_with('!') || crate::commands::BUILTIN_VERBS.contains(&name)
}

/// Expand a leading alias in `line`, following chains up to a small depth so a loop
/// can't hang. Typed args after the alias are appended to its expansion. Returns
/// `None` when the first word isn't an alias. An alias named after a built-in (only
/// possible in a config written before that was refused) is ignored.
pub(crate) fn expand_alias_in(
    aliases: &std::collections::BTreeMap<String, String>,
    line: &str,
) -> Option<String> {
    let mut cur = line.to_string();
    let mut changed = false;
    for _ in 0..8 {
        let (verb, rest) = match cur.split_once(char::is_whitespace) {
            Some((v, r)) => (v.to_string(), r.trim().to_string()),
            None => (cur.clone(), String::new()),
        };
        if shadows_builtin(&verb) {
            break;
        }
        let Some(exp) = aliases.get(&verb) else {
            break;
        };
        cur = if rest.is_empty() {
            exp.clone()
        } else {
            format!("{exp} {rest}")
        };
        changed = true;
    }
    changed.then_some(cur)
}

/// Why the alias `name` → `expansion` can't be created, or `None` if it can. Both are
/// expected trimmed, the expansion without a leading `:`. `by_ai` applies the extra
/// rule for the assistant: nothing that ends up running a program, even through
/// other aliases.
pub(crate) fn alias_rejection(
    aliases: &std::collections::BTreeMap<String, String>,
    name: &str,
    expansion: &str,
    by_ai: bool,
) -> Option<String> {
    if name.is_empty() || expansion.is_empty() {
        return Some("usage: :alias <name> <command>  (e.g. :alias gh open github.com)".into());
    }
    if name.split_whitespace().count() != 1 {
        return Some("an alias name must be a single word (no spaces)".into());
    }
    if shadows_builtin(name) {
        return Some(format!(
            "':{name}' is a built-in command — an alias can't replace it; pick another name"
        ));
    }
    if by_ai {
        let resolved = expand_alias_in(aliases, expansion).unwrap_or_else(|| expansion.into());
        let verb = resolved.split_whitespace().next().unwrap_or("");
        if AI_FORBIDDEN_VERBS.contains(&verb) {
            return Some(format!(
                "the assistant can't create aliases that run programs (:{verb}); \
                 add it yourself with :alias {name} {expansion}"
            ));
        }
    }
    None
}

impl App {
    /// Run an action by `name` with a JSON `args` object — the one entry point shared
    /// by the command bar and the assistant. Returns a status line on success or a
    /// human-readable error; unknown names/args are reported, never panic. Anything
    /// asynchronous (an engine data wipe) reports its real completion later via its
    /// own event; the returned line is the "started" acknowledgement.
    pub(crate) fn perform(&mut self, name: &str, args: &Value) -> Result<String, String> {
        let str_arg = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim();
        match name {
            "clear" => {
                let period = args
                    .get("period")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty());
                match str_arg("site") {
                    "" => self.action_clear(str_arg("what"), period),
                    site => self.action_clear_site(str_arg("what"), &normalize_site(site)?, period),
                }
            }
            "alias" => self.set_alias(str_arg("name"), str_arg("expansion")),
            // Profiles. `do` is a keyword in Rust but a natural name for the model;
            // `action` is accepted as a synonym since models reach for it.
            "profile" => {
                let verb = if str_arg("do").is_empty() {
                    str_arg("action")
                } else {
                    str_arg("do")
                };
                let name = str_arg("name");
                match verb.to_ascii_lowercase().as_str() {
                    "save" | "saveprofile" => self.save_profile(name),
                    // A bare name with no verb reads as "switch to it".
                    "load" | "switch" | "open" | "use" | "" => {
                        if name.is_empty() {
                            Err("which profile? give a name, or use list to see them".into())
                        } else {
                            self.load_profile(name)
                        }
                    }
                    "delete" | "remove" | "rm" => self.delete_profile(name),
                    "scratch" | "clean" => Ok(self.toggle_scratch()),
                    "list" | "show" => {
                        self.open_profiles_page();
                        let names = crate::session::list_profiles();
                        Ok(if names.is_empty() {
                            "no saved profiles yet".into()
                        } else {
                            format!("profiles: {}", names.join(", "))
                        })
                    }
                    other => Err(format!(
                        "can't '{other}' a profile — try save, load, delete, scratch, or list"
                    )),
                }
            }
            // Saved pages. Same `do`-verb shape as `profile` (models reach for
            // `action` too, so both spellings are accepted).
            "bookmark" => {
                let verb = if str_arg("do").is_empty() {
                    str_arg("action")
                } else {
                    str_arg("do")
                };
                let name = str_arg("name");
                match verb.to_ascii_lowercase().as_str() {
                    "save" | "add" | "keep" | "" => self.save_current_page(name),
                    "delete" | "remove" | "rm" | "unsave" => self.remove_saved(name),
                    "list" | "show" | "open" => {
                        self.open_saved_page();
                        Ok(if self.saved.is_empty() {
                            "nothing saved yet".into()
                        } else {
                            format!(
                                "saved: {}",
                                self.saved
                                    .iter()
                                    .map(|b| b.name.as_str())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        })
                    }
                    other => Err(format!(
                        "can't '{other}' a saved page — try save, list, or delete"
                    )),
                }
            }
            "unalias" => self.remove_alias(str_arg("name")),
            "bang" => self.set_bang(str_arg("key"), str_arg("url")),
            "unbang" => self.remove_bang(str_arg("key")),
            "resetbangs" => self.reset_bangs(str_arg("key")),
            "restore" => Ok(self.restore_defaults()),
            "theme" => self.set_theme(args),
            "set" => self.apply_setting(str_arg("key"), str_arg("value")),
            "install_scheme" => {
                let name = str_arg("name");
                if name.is_empty() {
                    return Err("which scheme? give a name, e.g. 3270-Dark".into());
                }
                if let Some(cur) = &self.installing_scheme {
                    return Err(format!("already downloading '{cur}' — wait for its result"));
                }
                self.installing_scheme = Some(name.to_string());
                crate::schemes::spawn_install(name.to_string(), self.acting_ai, self.proxy.clone());
                // Shown verbatim in the chat AND fed to the model as the tool result,
                // so keep it user-appropriate; the "don't claim success, don't call
                // again" guidance lives in the action's summary instead.
                Ok(format!(
                    "downloading terminal scheme '{name}' — the result will be posted in \
                     this chat shortly"
                ))
            }
            "open" => {
                let target = str_arg("target");
                if target.is_empty() {
                    return Err("open what? — give a URL or a search query".into());
                }
                let new_tab = str_arg("where") == "new";
                self.open_tab(target, self.nojs, new_tab);
                Ok(format!(
                    "opened {target}{}",
                    if new_tab { " in a new tab" } else { "" }
                ))
            }
            "split" => {
                let horizontal = matches!(str_arg("direction"), "horizontal" | "stacked");
                self.split_pane(if horizontal {
                    SplitDir::Col
                } else {
                    SplitDir::Row
                });
                let how = if horizontal {
                    "top/bottom"
                } else {
                    "side by side"
                };
                // The new pane is focused, so opening here fills it — one round
                // instead of a split round plus an open round.
                let target = str_arg("target");
                if target.is_empty() {
                    return Ok(format!("split the layout {how}"));
                }
                self.open_tab(target, self.nojs, false);
                Ok(format!(
                    "split the layout {how} and opened {target} in the new pane"
                ))
            }
            "button" => self.change_button(str_arg("do"), str_arg("label"), str_arg("command")),
            "settings" => Ok(self.settings_text(str_arg("filter"))),
            "docs" => crate::ai::docs(str_arg("topic"))
                .map(str::to_string)
                .ok_or_else(|| "no docs on that topic — answer from what you know".into()),
            "close" => {
                self.close_active();
                Ok("closed the tab".into())
            }
            "reopen" => {
                self.reopen_closed();
                Ok("reopened the last closed tab".into())
            }
            "tab" => {
                let prev = matches!(str_arg("to"), "previous" | "prev" | "left" | "back");
                self.switch_tab(if prev { -1 } else { 1 });
                Ok(format!(
                    "switched to the {} tab",
                    if prev { "previous" } else { "next" }
                ))
            }
            "navigate" => match str_arg("direction") {
                "forward" => {
                    self.history(true);
                    Ok("went forward".into())
                }
                "reload" | "refresh" => {
                    self.reload_active();
                    Ok("reloaded the page".into())
                }
                "back" | "" => {
                    self.history(false);
                    Ok("went back".into())
                }
                other => Err(format!(
                    "can't navigate '{other}' — try back, forward, or reload"
                )),
            },
            other => Err(format!("unknown action: {other}")),
        }
    }

    /// Define/replace a command alias `name` → `expansion` and persist it, unless
    /// [`alias_rejection`] refuses it: a single-word name that isn't a built-in
    /// command, and, when the assistant is the one asking, an expansion that doesn't
    /// run programs. The expansion is stored without a leading `:`.
    pub(crate) fn set_alias(&mut self, name: &str, expansion: &str) -> Result<String, String> {
        let name = name.trim();
        let expansion = expansion.trim().trim_start_matches(':').trim();
        let by_ai = self.acting_ai.is_some();
        if let Some(reason) = alias_rejection(&self.config.aliases, name, expansion, by_ai) {
            return Err(reason);
        }
        self.config
            .aliases
            .insert(name.to_string(), expansion.to_string());
        crate::config::save(&self.config);
        Ok(format!("alias :{name} → {expansion}"))
    }

    /// The buttons shown on the tab strip / sidebar (see [`crate::config::Button`]).
    pub(crate) fn buttons(&self) -> Vec<crate::config::Button> {
        self.config
            .buttons
            .clone()
            .unwrap_or_else(crate::config::default_buttons)
    }

    /// The `button` action: `add` (or replace) the button `label` running `command`,
    /// `remove` it, turn them all `off`, or `reset` to back/forward/reload. Persisted.
    /// The assistant can't make a button that runs a program, as with aliases.
    pub(crate) fn change_button(
        &mut self,
        verb: &str,
        label: &str,
        command: &str,
    ) -> Result<String, String> {
        let mut buttons = self.buttons();
        let done = match verb {
            "add" => {
                let command = command.trim_start_matches(':').trim();
                if label.is_empty() || command.is_empty() {
                    return Err("usage: :button <label> <command>  (e.g. :button ✉ open -t mail.google.com)".into());
                }
                if label.split_whitespace().count() != 1 {
                    return Err("a button label is one word or symbol, no spaces".into());
                }
                if self.acting_ai.is_some() {
                    let resolved = expand_alias_in(&self.config.aliases, command)
                        .unwrap_or_else(|| command.into());
                    let verb = resolved.split_whitespace().next().unwrap_or("");
                    if AI_FORBIDDEN_VERBS.contains(&verb) {
                        return Err(format!(
                            "the assistant can't make buttons that run programs (:{verb}); \
                             add it yourself with :button {label} {command}"
                        ));
                    }
                }
                let button = crate::config::Button {
                    label: label.into(),
                    run: command.into(),
                };
                match buttons.iter_mut().find(|b| b.label == label) {
                    Some(b) => *b = button,
                    None => buttons.push(button),
                }
                format!("button {label} runs :{command}")
            }
            "remove" => {
                let before = buttons.len();
                buttons.retain(|b| b.label != label);
                if buttons.len() == before {
                    return Err(format!("no button {label}"));
                }
                format!("removed button {label}")
            }
            "off" => {
                buttons.clear();
                "buttons hidden — :buttons reset brings back the defaults".into()
            }
            "reset" => {
                self.config.buttons = None;
                crate::config::save(&self.config);
                self.refresh_visibility();
                self.refresh_buttons_page();
                self.window.request_redraw();
                return Ok("buttons back to back, forward, reload and new tab".into());
            }
            other => {
                return Err(format!(
                    "can't '{other}' a button — try add, remove, off or reset"
                ))
            }
        };
        self.config.buttons = Some(buttons);
        crate::config::save(&self.config);
        // The sidebar's button row moves its tabs; the strip's narrows the tabs.
        self.refresh_visibility();
        self.refresh_buttons_page();
        self.window.request_redraw();
        Ok(done)
    }

    /// Remove a command alias, persisting the change. Errors if it didn't exist.
    pub(crate) fn remove_alias(&mut self, name: &str) -> Result<String, String> {
        let name = name.trim();
        if self.config.aliases.remove(name).is_some() {
            crate::config::save(&self.config);
            Ok(format!("removed alias :{name}"))
        } else {
            Err(format!("no alias :{name}"))
        }
    }

    /// `:set <key> [value]` / the `set` action: change one setting (a switch takes
    /// on/off/default, a number takes a number or default), save it and apply it at
    /// once. A switch with no value flips; a number with no value says what it is.
    /// `key?` says what it does. Returns what it's now set to.
    pub(crate) fn apply_setting(&mut self, key: &str, value: &str) -> Result<String, String> {
        use crate::config::{describe, number_spec, parse_number, parse_switch, switch_spec};
        let key = key.trim();
        let value = value.trim();
        // `:set tabs.speaker?` (vim's query form): say what it is and what it does.
        let (key, query) = match key.strip_suffix('?') {
            Some(k) => (k, true),
            None => (key, false),
        };
        let desc = describe(key).ok_or_else(|| crate::config::unknown_key(key))?;
        let shown = |c: &crate::config::Config| {
            let v = c.value_text(key).unwrap_or_default();
            match number_spec(key) {
                Some(n) => format!("{key} = {v} {}", n.unit),
                None => format!("{key} = {v}"),
            }
        };
        if query || (value.is_empty() && number_spec(key).is_some()) {
            let range = number_spec(key)
                .map(|n| format!(" ({}–{}, default {})", n.min, n.max, n.default))
                .unwrap_or_default();
            return Ok(format!("{}{range} — {desc}", shown(&self.config)));
        }
        let reset = if let Some(spec) = number_spec(key) {
            let n = parse_number(spec, value)?;
            self.config.set_number(key, n)?;
            n.is_none()
        } else {
            debug_assert!(switch_spec(key).is_some());
            let v = if value.is_empty() {
                Some(!self.config.setting(key))
            } else {
                parse_switch(value)?
            };
            self.config.set_setting(key, v)?;
            v.is_none()
        };
        crate::config::save(&self.config);
        self.apply_live_settings();
        let now = shown(&self.config);
        Ok(if reset {
            format!("{now} (default)")
        } else {
            now
        })
    }

    /// Make every setting take effect now, after one changed (or `:restore`): lazy
    /// loading off loads the remaining tabs, the strip repaints without the speaker or
    /// the hover state, terminals pick up their switches, read tabs re-wrap.
    pub(crate) fn apply_live_settings(&mut self) {
        self.apply_global_settings();
        self.apply_tunables();
        let js = self.page_settings_js();
        for tab in &self.tabs {
            if let Some(view) = tab.webview() {
                let _ = view.evaluate_script(&js);
            }
        }
        if self.frames[self.focused].tab_hover.is_some() {
            self.update_tab_hover(Some(self.frames[self.focused].cursor_pos));
        }
        self.refresh_visibility();
        self.apply_focus_trace();
        let blink = self.config.setting("term.cursor_blink");
        let kitty = self.config.setting("term.kitty_keyboard");
        for s in self.tabs.iter_mut().filter_map(|t| t.term_mut()) {
            s.pty.set_cursor_blink(blink);
            s.pty.set_kitty_keyboard(kitty);
        }
        for tab in &mut self.tabs {
            if let Some(nr) = tab.native_mut() {
                nr.dirty = true;
            }
        }
        self.window.request_redraw();
    }

    /// The settings the page scripts read, as a script that hands them to a document
    /// (`window.__settings`). Sent to each new document with its ad-blocking state, and
    /// to every page when a setting changes. A page script treats a missing flag as on.
    pub(crate) fn page_settings_js(&self) -> String {
        let flags = [
            ("glance", "glance.enabled"),
            ("ownMenu", "page.context_menu"),
            ("escToPage", "modes.esc_reaches_page"),
            ("dropLinks", "tabs.drop_links"),
            ("redirectGuard", "adblock.redirect_guard"),
        ]
        .iter()
        .map(|(name, key)| format!("{name}:{}", self.config.setting(key)))
        .collect::<Vec<_>>()
        .join(",");
        format!(
            "window.__settings={{{flags}}};window.__settingsChanged&&window.__settingsChanged();"
        )
    }

    /// Hand the number settings that live outside the config to what uses them: how
    /// long a message stays, how many undo steps are kept. At launch and on a change.
    pub(crate) fn apply_tunables(&mut self) {
        self.status.timeout = Some(std::time::Duration::from_secs(u64::from(
            self.config.number("cmdline.message_secs"),
        )));
        self.layout_history.steps = self.config.number("undo.steps") as usize;
    }

    /// Hand the settings that code outside [`App`] reads (the keyboard hook, the
    /// drop target) to it: at launch and whenever a setting changes.
    pub(crate) fn apply_global_settings(&self) {
        crate::config::publish(&self.config);
    }

    /// Reset ALL customization to defaults and persist the empty config — the safety
    /// net behind `:restore` and the `Ctrl+Alt+Shift+R` hook chord. Re-applies every
    /// config-driven surface live, so a bad theme is undone without a restart.
    /// Returns the status message.
    pub(crate) fn restore_defaults(&mut self) -> String {
        // Reset customization only. Which profile is active (and the scratch state)
        // and the last version seen are state; resetting the theme mustn't move you
        // into a different set of tabs.
        let old = std::mem::take(&mut self.config);
        self.config.profile = old.profile;
        self.config.scratch = old.scratch;
        self.config.scratch_return = old.scratch_return;
        self.config.seen_version = old.seen_version;
        self.config.logging_notice_seen = old.logging_notice_seen;
        self.config.update_checked_at = old.update_checked_at;
        crate::config::save(&self.config);
        self.rebuild_theme();
        self.rebuild_term_style();
        // Bar height may have changed → reflow content/webviews; every switch and
        // number is back to its default.
        self.apply_live_settings();
        "restored default settings".to_string()
    }

    /// `theme {bar_height_pct, bar_bg, bar_fg, accent, bg, term_font, term_font_px,
    /// term_scheme, term_bg, term_fg}` — apply the appearance overrides the user named
    /// (others untouched), persist them, and re-resolve the live theme / terminal
    /// style. Everything is validated up front (a typo is reported, with nothing
    /// partially applied); the value `default` resets a field. A height change reflows
    /// the content band. The `Ctrl+Alt+Shift+R` chord / `:restore` undo it all if a
    /// choice turns out unreadable.
    pub(crate) fn set_theme(&mut self, args: &Value) -> Result<String, String> {
        let arg = |k: &str| {
            args.get(k)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let is_default = |s: &str| {
            matches!(
                s.to_ascii_lowercase().as_str(),
                "default" | "reset" | "none"
            )
        };
        // Validate everything BEFORE mutating, so a bad value aborts cleanly.
        for key in ["bar_bg", "bar_fg", "accent", "bg", "term_bg", "term_fg"] {
            if let Some(s) = arg(key) {
                if !is_default(s) && crate::draw::parse_color(s).is_none() {
                    return Err(format!(
                        "'{s}' isn't a colour I recognise — use a name like green or a hex like #0a2a0a"
                    ));
                }
            }
        }
        if let Some(s) = arg("term_scheme") {
            if !is_default(s)
                && crate::pty_term::scheme(s).is_none()
                && crate::config::load_custom_scheme(s).is_none()
            {
                let installed = crate::config::custom_scheme_names();
                let installed = if installed.is_empty() {
                    String::new()
                } else {
                    format!(" Installed: {}.", installed.join(", "))
                };
                return Err(format!(
                    "the terminal scheme '{s}' isn't installed. Built in: {}.{installed} \
                     install_scheme (`:theme install <name>`) can download it from the \
                     published scheme collections — ask the user before installing.",
                    crate::pty_term::SCHEMES.join(", ")
                ));
            }
        }
        let tabs = arg("tabs").map(str::to_ascii_lowercase);
        if let Some(t) = &tabs {
            if !is_default(t) && !matches!(t.as_str(), "top" | "side" | "sidebar" | "left") {
                return Err(format!("tabs go 'top' or 'side', not '{t}'"));
            }
        }
        let mut term_font_file = String::new();
        if let Some(s) = arg("term_font") {
            if !is_default(s) {
                match crate::draw::find_font(s) {
                    Some(p) => {
                        term_font_file = p
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    }
                    None => {
                        return Err(format!(
                            "no installed font matches '{s}' — use the font's name (as in \
                             Settings > Fonts) or a .ttf/.otf path"
                        ))
                    }
                }
            }
        }
        // Sets an Option<String> field: `default` clears the override.
        fn set_opt(slot: &mut Option<String>, s: &str, clear: bool) {
            *slot = if clear { None } else { Some(s.to_string()) };
        }
        let mut changed: Vec<String> = Vec::new();
        let mut height_changed = false;
        let mut term_changed = false;
        if let Some(v) = args.get("bar_height_pct") {
            // Accept a JSON number, a string like "125" / "125%", or `default`.
            let s = v.as_str().map(str::trim).unwrap_or("");
            let pct = v
                .as_u64()
                .map(|n| n as u32)
                .or_else(|| s.trim_end_matches('%').trim().parse().ok());
            if !s.is_empty() && is_default(s) {
                self.config.theme.bar_height_pct = None;
                changed.push("bar height to default".into());
                height_changed = true;
            } else if let Some(p) = pct {
                let p = p.clamp(50, 300);
                self.config.theme.bar_height_pct = Some(p);
                changed.push(format!("bar height to {p}%"));
                height_changed = true;
            } else {
                return Err("bar_height_pct must be a number like 125 (percent of default)".into());
            }
        }
        if let Some(s) = arg("bar_bg") {
            set_opt(&mut self.config.theme.bar_bg, s, is_default(s));
            changed.push(format!("bar background to {s}"));
        }
        if let Some(s) = arg("bar_fg") {
            set_opt(&mut self.config.theme.bar_fg, s, is_default(s));
            changed.push(format!("bar text to {s}"));
        }
        if let Some(s) = arg("accent") {
            set_opt(&mut self.config.theme.accent, s, is_default(s));
            changed.push(format!("accent to {s}"));
        }
        if let Some(s) = arg("bg") {
            set_opt(&mut self.config.theme.bg, s, is_default(s));
            changed.push(format!("background to {s}"));
        }
        if let Some(t) = &tabs {
            let side = matches!(t.as_str(), "side" | "sidebar" | "left");
            self.config.theme.tabs = side.then(|| "side".to_string());
            changed.push(format!("tabs to the {}", if side { "side" } else { "top" }));
            height_changed = true;
        }
        if let Some(s) = arg("term_font") {
            set_opt(&mut self.config.term.font, s, is_default(s));
            if term_font_file.is_empty() {
                changed.push("terminal font to default".into());
            } else {
                changed.push(format!("terminal font to {s} ({term_font_file})"));
            }
            term_changed = true;
        }
        if let Some(v) = args.get("term_font_px") {
            // Accept a JSON number, a numeric string, or `default` to clear.
            let s = v.as_str().map(str::trim).unwrap_or("");
            if !s.is_empty() && is_default(s) {
                self.config.term.font_px = None;
                changed.push("terminal font size to default".into());
            } else {
                match v
                    .as_f64()
                    .or_else(|| s.trim_end_matches("px").trim().parse().ok())
                {
                    Some(px) => {
                        let px = (px as f32).clamp(6.0, 72.0);
                        self.config.term.font_px = Some(px);
                        changed.push(format!("terminal font size to {px}px"));
                    }
                    None => return Err("term_font_px must be a number like 14".into()),
                }
            }
            term_changed = true;
        }
        if let Some(s) = arg("term_scheme") {
            let name = s.to_ascii_lowercase();
            set_opt(
                &mut self.config.term.scheme,
                &name,
                is_default(s) || name == "campbell",
            );
            changed.push(format!("terminal scheme to {name}"));
            term_changed = true;
        }
        if let Some(s) = arg("term_bg") {
            set_opt(&mut self.config.term.bg, s, is_default(s));
            changed.push(format!("terminal background to {s}"));
            term_changed = true;
        }
        if let Some(s) = arg("term_fg") {
            set_opt(&mut self.config.term.fg, s, is_default(s));
            changed.push(format!("terminal text to {s}"));
            term_changed = true;
        }
        if changed.is_empty() {
            return Err(
                "tell me what to change — bar height, bar background/text, accent, \
                        background, tabs (top/side), or the terminal's font/font \
                        size/scheme/colours"
                    .into(),
            );
        }
        crate::config::save(&self.config);
        self.rebuild_theme();
        if term_changed {
            self.rebuild_term_style(); // re-fits terminal grids if the cell size moved
        }
        if height_changed {
            self.refresh_visibility(); // content band moved → reposition webviews/panes
        }
        self.window.request_redraw();
        Ok(format!("set {}", changed.join(", ")))
    }

    /// Bare `:theme`: open config.toml in a terminal editor tab for direct editing.
    /// The file is (re)written first so it exists and shows the live state. When the
    /// editor terminal closes, the config is re-read and applied — edit → save →
    /// quit is the whole loop. `$EDITOR`/`$VISUAL` wins; else the first terminal
    /// editor found on PATH; with none installed it falls back to notepad (detached)
    /// plus `:theme reload` to apply by hand.
    pub(crate) fn edit_theme_config(&mut self) {
        crate::config::save(&self.config);
        let Some(path) = crate::config::config_path() else {
            self.set_error("no config directory available");
            return;
        };
        let path = path.to_string_lossy().into_owned();
        let editor = std::env::var("EDITOR")
            .or_else(|_| std::env::var("VISUAL"))
            .ok()
            .map(|e| e.split_whitespace().map(String::from).collect::<Vec<_>>())
            .filter(|v| !v.is_empty() && crate::program_exists(&v[0]))
            .or_else(|| {
                ["nvim", "vim", "hx", "helix", "nano", "vi"]
                    .iter()
                    .find(|e| crate::program_exists(e))
                    .map(|e| vec![e.to_string()])
            });
        match editor {
            Some(mut cmd) => {
                cmd.push(path);
                if let Some(id) = self.open_terminal_cmd(cmd) {
                    self.config_edit_term = Some(id);
                    self.set_status("editing config.toml — save & quit the editor to apply");
                }
            }
            None => {
                let _ = std::process::Command::new("notepad").arg(&path).spawn();
                self.set_status(
                    "opened config.toml in notepad — save, then :theme reload to apply",
                );
            }
        }
        self.window.request_redraw();
    }

    /// Re-read config.toml from disk and apply it live — `:theme reload`, and the
    /// automatic apply when the `:theme` editor terminal closes.
    pub(crate) fn reload_config(&mut self) {
        self.config = crate::config::load();
        self.rebuild_theme();
        self.rebuild_term_style();
        self.apply_live_settings();
        self.refresh_visibility(); // the bar height may have changed → reflow panes
        self.set_status("config reloaded");
        self.window.request_redraw();
    }

    /// A background scheme download finished ([`UserEvent::SchemeInstalled`](crate::app::UserEvent::SchemeInstalled)): apply
    /// it on success, report either way — into the initiating `:ai` chat when there
    /// was one (falling back to the status bar when that chat isn't on screen).
    pub(crate) fn finish_scheme_install(
        &mut self,
        ai_id: Option<u64>,
        result: Result<String, String>,
    ) {
        self.installing_scheme = None;
        match result {
            Ok(name) => {
                self.config.term.scheme = Some(crate::config::scheme_key(&name));
                crate::config::save(&self.config);
                self.rebuild_term_style();
                let in_chat = ai_id.is_some_and(|id| {
                    self.ai_note(
                        id,
                        &format!("Done — installed the {name} terminal scheme and applied it."),
                    )
                });
                if !in_chat {
                    self.set_status(format!("installed terminal scheme {name} and applied it"));
                }
            }
            Err(e) => {
                let in_chat = ai_id
                    .is_some_and(|id| self.ai_note(id, &format!("Scheme install failed: {e}")));
                if !in_chat {
                    self.set_error(format!("scheme install: {e}"));
                }
            }
        }
        self.window.request_redraw();
    }

    /// One-line summary of the current appearance overrides, for `:theme show` —
    /// each customized field as `key=value`, or a hint when everything is default.
    pub(crate) fn theme_summary(&self) -> String {
        let t = &self.config.theme;
        let tc = &self.config.term;
        let mut parts: Vec<String> = Vec::new();
        if let Some(p) = t.bar_height_pct {
            parts.push(format!("bar_height_pct={p}"));
        }
        for (k, v) in [
            ("bar_bg", &t.bar_bg),
            ("bar_fg", &t.bar_fg),
            ("accent", &t.accent),
            ("bg", &t.bg),
            ("tabs", &t.tabs),
            ("term_font", &tc.font),
            ("term_scheme", &tc.scheme),
            ("term_bg", &tc.bg),
            ("term_fg", &tc.fg),
        ] {
            if let Some(v) = v {
                parts.push(format!("{k}={v}"));
            }
        }
        if let Some(px) = tc.font_px {
            parts.push(format!("term_font_px={px}"));
        }
        if parts.is_empty() {
            "theme: all defaults — :theme <key> <value> to customize".into()
        } else {
            format!("theme: {}", parts.join("  "))
        }
    }

    /// Expand a leading command alias in `line` (see [`expand_alias_in`]).
    pub(crate) fn expand_alias(&self, line: &str) -> Option<String> {
        expand_alias_in(&self.config.aliases, line)
    }

    /// Run an action and report the outcome in the status bar — the command-bar
    /// convenience over [`perform`](App::perform). (The assistant calls `perform`
    /// directly so it can show the result text in the chat.)
    pub(crate) fn run_action(&mut self, name: &str, args: Value) {
        match self.perform(name, &args) {
            Ok(msg) => self.set_status(msg),
            Err(e) => self.set_error(e),
        }
        self.window.request_redraw();
    }

    /// `clear <what> [period]` — wipe a slice of stored data, optionally only the
    /// part from a recent time window. `history` clears the shell's own visited list
    /// (windowed by visit time) and reopen stack, plus the engine's history;
    /// `cookies`/`cache`/`all` go through the WebView2 profile and so need a web tab
    /// open. `period` omitted (or `all`) means all time.
    fn action_clear(&mut self, what: &str, period: Option<&str>) -> Result<String, String> {
        let (secs, disp) = resolve_period(period)?;
        let now = now_epoch();
        // The engine wants an absolute [start, end] window in epoch seconds; `None`
        // = all time. The shell history uses the same cutoff as a `u64`.
        let range = secs.map(|s| (now.saturating_sub(s) as f64, now as f64));
        let cutoff = secs.map(|s| now.saturating_sub(s));
        match what {
            "history" | "hist" => {
                let removed = self.clear_history_window(cutoff);
                // Best-effort: also drop the engine's own history for the same window.
                self.clear_engine(DataKind::History, range);
                self.window.request_redraw();
                let plural = if removed == 1 { "entry" } else { "entries" };
                Ok(format!("cleared {removed} history {plural} ({disp})"))
            }
            "cookies" => {
                self.clear_engine_required(DataKind::Cookies, range, &format!("cookies ({disp})"))
            }
            "cache" => {
                self.clear_engine_required(DataKind::Cache, range, &format!("cache ({disp})"))
            }
            "all" | "everything" => {
                // A full wipe takes the shell's own lists with it (windowed too), then
                // the engine profile. With no web tab we can't reach the engine, but
                // the shell part still happened — report that rather than erroring.
                let removed = self.clear_history_window(cutoff);
                self.window.request_redraw();
                match self.clear_engine_required(DataKind::All, range, &format!("all browsing data ({disp})")) {
                    Ok(msg) => Ok(msg),
                    Err(_) => Ok(format!(
                        "cleared {removed} local history ({disp}); open a page to also wipe cookies & cache"
                    )),
                }
            }
            "" => Err("clear what? — history, cookies, cache, or all".into()),
            other => Err(format!(
                "can't clear '{other}' — try history, cookies, cache, or all"
            )),
        }
    }

    /// Drop visited-history entries inside the time window: `None` cutoff wipes
    /// everything (and the reopen stack); `Some(cutoff)` removes only entries
    /// stamped at-or-after `cutoff` (entries with an unknown time of `0`, e.g.
    /// restored from an old session, survive any windowed clear). Returns the count
    /// removed.
    fn clear_history_window(&mut self, cutoff: Option<u64>) -> usize {
        match cutoff {
            None => {
                self.closed_tabs.clear();
                self.visited.clear()
            }
            Some(c) => self.visited.clear_since(c),
        }
    }

    /// Fire an engine data-clear if a web tab exists, ignoring the no-engine case
    /// (used for the bonus engine-history wipe alongside the shell's own list).
    fn clear_engine(&self, kind: DataKind, range: Option<(f64, f64)>) {
        if let Some(wv) = self.any_webview() {
            let _ = crate::data::clear(
                wv,
                kind,
                range,
                String::new(),
                self.acting_ai,
                self.proxy.clone(),
            );
        }
    }

    /// Fire an engine data-clear, requiring a live web tab to reach the shared
    /// profile. Returns the "clearing…" acknowledgement; the real confirmation
    /// arrives later as [`UserEvent::DataCleared`](crate::UserEvent::DataCleared).
    fn clear_engine_required(
        &self,
        kind: DataKind,
        range: Option<(f64, f64)>,
        label: &str,
    ) -> Result<String, String> {
        let Some(wv) = self.any_webview() else {
            return Err(format!("open a page first, then clear {label}"));
        };
        crate::data::clear(
            wv,
            kind,
            range,
            label.to_string(),
            self.acting_ai,
            self.proxy.clone(),
        )?;
        Ok(format!("clearing {label}…"))
    }

    /// `clear <what> [period] <site>` — like [`Self::action_clear`] for one site and
    /// its subdomains. History can still be windowed; engine data can't (cookies and
    /// storage carry no time WebView2 can filter on), so a period there is refused
    /// rather than quietly widened to all time. Chromium's HTTP disk cache has no
    /// per-site clear, so `cache` here means the caches the site's scripts keep.
    fn action_clear_site(
        &mut self,
        what: &str,
        site: &str,
        period: Option<&str>,
    ) -> Result<String, String> {
        let (secs, disp) = resolve_period(period)?;
        let cutoff = secs.map(|s| now_epoch().saturating_sub(s));
        let windowed = |kind: &str| -> Result<String, String> {
            Err(format!(
                "can't limit {site}'s {kind} to a time window — drop the period to clear all of it"
            ))
        };
        match what {
            "history" | "hist" => {
                let removed = self.clear_site_history(site, cutoff);
                let plural = if removed == 1 { "entry" } else { "entries" };
                Ok(format!(
                    "cleared {removed} {site} history {plural} ({disp})"
                ))
            }
            "cookies" if secs.is_some() => windowed("cookies"),
            "cache" if secs.is_some() => windowed("cache"),
            "all" | "everything" if secs.is_some() => windowed("data"),
            "cookies" => {
                self.clear_site_engine(DataKind::Cookies, site, &format!("cookies for {site}"))
            }
            "cache" => self.clear_site_engine(
                DataKind::Cache,
                site,
                &format!("{site}'s site caches (the shared HTTP cache can't be split by site)"),
            ),
            "all" | "everything" => {
                let removed = self.clear_site_history(site, None);
                match self.clear_site_engine(DataKind::All, site, &format!("all data for {site}")) {
                    Ok(msg) => Ok(msg),
                    Err(_) => Ok(format!(
                        "cleared {removed} {site} history entries; open a page to also wipe its cookies & storage"
                    )),
                }
            }
            "" => Err(format!(
                "clear what for {site}? — history, cookies, cache, or all"
            )),
            other => Err(format!(
                "can't clear '{other}' — try history, cookies, cache, or all"
            )),
        }
    }

    /// Drop `site`'s visits (from `cutoff` on, if given) and, for an all-time clear,
    /// its entries in the reopen stack. Returns the visits removed.
    fn clear_site_history(&mut self, site: &str, cutoff: Option<u64>) -> usize {
        if cutoff.is_none() {
            self.closed_tabs
                .retain(|t| !crate::visited::url_in_site(&t.saved.url, site));
        }
        let removed = self.visited.clear_site(site, cutoff);
        self.window.request_redraw();
        removed
    }

    /// Fire a one-site engine clear; needs a live web tab like
    /// [`Self::clear_engine_required`]. The site's origins from the shell's history
    /// and open tabs ride along so ones the engine can't enumerate (or that use a
    /// non-default port) still get cleared.
    fn clear_site_engine(&self, kind: DataKind, site: &str, label: &str) -> Result<String, String> {
        let Some(wv) = self.any_webview() else {
            return Err(format!("open a page first, then clear {label}"));
        };
        let mut origins = self.visited.origins_in_site(site);
        origins.extend(
            self.tabs
                .iter()
                .filter_map(|t| t.webview())
                .filter_map(|v| v.url().ok())
                .filter(|u| crate::visited::url_in_site(u, site))
                .map(|u| crate::tabs::origin_of(&u)),
        );
        crate::data::clear_site(
            wv,
            kind,
            site,
            origins,
            label.to_string(),
            self.acting_ai,
            self.proxy.clone(),
        )?;
        Ok(format!("clearing {label}…"))
    }
}

/// Reduce what a person or the model calls a site — `reddit.com`, `www.reddit.com`,
/// `https://www.reddit.com/r/rust`, `Reddit.com:443` — to the bare host whose data a
/// one-site clear targets (`reddit.com`; subdomains are covered by matching). Only a
/// leading `www.` is dropped: `old.reddit.com` stays as given, so a clear never
/// widens past what was named. `Err` for anything that isn't a hostname.
pub(crate) fn normalize_site(raw: &str) -> Result<String, String> {
    let mut s = raw.trim().to_ascii_lowercase();
    if let Some((_, rest)) = s.split_once("://") {
        s = rest.to_string();
    }
    let s = s.split(['/', '?', '#']).next().unwrap_or("");
    let s = s.rsplit_once('@').map_or(s, |(_, host)| host);
    let s = s.split(':').next().unwrap_or("");
    let s = s.trim_start_matches("*.").trim_matches('.');
    let s = s.strip_prefix("www.").unwrap_or(s);
    let valid = !s.is_empty()
        && (s.contains('.') || s == "localhost")
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    if valid {
        Ok(s.to_string())
    } else {
        Err(format!(
            "'{}' isn't a site — give one like reddit.com",
            raw.trim()
        ))
    }
}

/// Parse a `:clear` command line — `<what> [period] [site]`, the last two in either
/// order — into the action's args. A token that reads as a period is the period;
/// anything else is the site (so `:clear cookies reddit.com` and `:clear history
/// 24h reddit.com` both work, and a mistyped period is reported as a bad site
/// instead of silently clearing all time).
pub(crate) fn clear_line_args(rest: &str) -> Value {
    let mut map = serde_json::Map::new();
    let mut toks = rest.split_whitespace();
    if let Some(what) = toks.next() {
        map.insert("what".into(), Value::String(what.into()));
    }
    for t in toks {
        let key = if resolve_period(Some(t)).is_ok() && !map.contains_key("period") {
            "period"
        } else {
            "site"
        };
        map.insert(key.into(), Value::String(t.into()));
    }
    Value::Object(map)
}

/// Resolve a `period` argument into `(duration_secs, display)`: `None`/`all`/empty
/// → all time (`None` duration); a token like `15m`/`1h`/`24h`/`7d`/`1w` → its
/// length in seconds. Accepts the bare unit words too (`hour`/`day`/`week`). `Err`
/// for an unparseable token, so a typo is reported rather than silently wiping all.
fn resolve_period(period: Option<&str>) -> Result<(Option<u64>, String), String> {
    let raw = period.map(|p| p.trim().to_lowercase());
    let secs = match raw.as_deref() {
        None | Some("") | Some("all") | Some("everything") | Some("alltime") => None,
        Some(p) => Some(parse_duration(p)?),
    };
    let disp = match (&raw, secs) {
        (_, None) => "all time".to_string(),
        (Some(r), Some(_)) => format!("last {r}"),
        (None, Some(_)) => unreachable!(),
    };
    Ok((secs, disp))
}

/// Parse a compact duration token (`15m`, `1h`, `24h`, `7d`, `1w`, or a bare
/// `hour`/`day`/`week`) into seconds.
fn parse_duration(p: &str) -> Result<u64, String> {
    match p {
        "min" | "minute" => return Ok(60),
        "hour" => return Ok(3600),
        "day" => return Ok(86_400),
        "week" => return Ok(604_800),
        _ => {}
    }
    let split = p.find(|c: char| !c.is_ascii_digit()).unwrap_or(p.len());
    let (num, unit) = p.split_at(split);
    let n: u64 = num
        .parse()
        .map_err(|_| format!("don't understand the time period '{p}'"))?;
    let mult = match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        "w" | "wk" | "week" | "weeks" => 604_800,
        other => return Err(format!("unknown time unit '{other}' — use m, h, d, or w")),
    };
    n.checked_mul(mult)
        .ok_or_else(|| "that time period is too large".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aliases(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn aliases_cannot_take_a_builtin_or_bang_name() {
        let none = aliases(&[]);
        for name in ["open", "o", "q!", "restore", "te", "!yt"] {
            assert!(
                alias_rejection(&none, name, "open example.com", false).is_some(),
                "{name} should be refused"
            );
        }
        assert!(alias_rejection(&none, "gh", "open github.com", false).is_none());
        assert!(alias_rejection(&none, "two words", "open x", false).is_some());
        assert!(alias_rejection(&none, "gh", "", false).is_some());
    }

    #[test]
    fn a_builtin_named_alias_left_in_config_is_ignored() {
        let map = aliases(&[("open", "te calc"), ("gh", "open github.com")]);
        assert_eq!(expand_alias_in(&map, "open example.com"), None);
        assert_eq!(
            expand_alias_in(&map, "gh").as_deref(),
            Some("open github.com")
        );
    }

    #[test]
    fn the_assistant_cannot_alias_its_way_to_running_programs() {
        let map = aliases(&[("build", "te cargo build"), ("b", "build")]);
        for expansion in ["te calc", "term", "shell cmd", "build", "b --release"] {
            assert!(
                alias_rejection(&map, "mk", expansion, true).is_some(),
                "{expansion} should be refused for the assistant"
            );
            // The user may still create these deliberately.
            assert!(alias_rejection(&map, "mk", expansion, false).is_none());
        }
        assert!(alias_rejection(&map, "gh", "open github.com", true).is_none());
    }

    #[test]
    fn action_specs_expose_params_for_rendering() {
        // The `:commands` cards and the Groq tool schema both render straight from
        // ACTIONS; sanity-check the param shapes they rely on.
        let spec = |name: &str| ACTIONS.iter().find(|a| a.name == name).unwrap();
        let clear = spec("clear");
        assert!(
            clear.params[0].required
                && clear.params[0].values == ["history", "cookies", "cache", "all"]
        );
        assert!(!clear.params[1].required);
        assert!(clear.params[2].name == "site" && !clear.params[2].required);
        assert!(clear.params[2].values.is_empty());
        // Free-text params have no fixed values; their NAME is the placeholder.
        assert!(spec("alias")
            .params
            .iter()
            .all(|p| p.values.is_empty() && p.required));
        assert!(spec("restore").params.is_empty());
    }

    #[test]
    fn groq_tools_emit_enum_only_for_fixed_params() {
        let tools = groq_tools();
        let by_name = |n: &str| {
            tools
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["function"]["name"] == n)
                .unwrap()["function"]["parameters"]["properties"]
                .clone()
        };
        // `clear.what` is constrained; `alias.name` is free text (no enum).
        assert!(by_name("clear")["what"].get("enum").is_some());
        assert!(by_name("alias")["name"].get("enum").is_none());
        assert_eq!(by_name("alias")["name"]["type"], "string");
    }

    #[test]
    fn every_docs_topic_has_docs() {
        let docs = ACTIONS.iter().find(|a| a.name == "docs").unwrap();
        for topic in docs.params[0].values {
            assert!(crate::ai::docs(topic).is_some(), "no docs for {topic}");
        }
    }

    #[test]
    fn periods_parse_to_seconds_or_all_time() {
        assert_eq!(resolve_period(None).unwrap().0, None);
        assert_eq!(resolve_period(Some("all")).unwrap().0, None);
        assert_eq!(resolve_period(Some("15m")).unwrap().0, Some(900));
        assert_eq!(resolve_period(Some("1h")).unwrap().0, Some(3600));
        assert_eq!(resolve_period(Some("24h")).unwrap().0, Some(86_400));
        assert_eq!(resolve_period(Some("7d")).unwrap().0, Some(604_800));
        assert_eq!(
            resolve_period(Some("2 hours".replace(' ', "").as_str()))
                .unwrap()
                .0,
            Some(7200)
        );
        assert!(resolve_period(Some("banana")).is_err());
    }

    #[test]
    fn period_display_reads_naturally() {
        assert_eq!(resolve_period(Some("24h")).unwrap().1, "last 24h");
        assert_eq!(resolve_period(None).unwrap().1, "all time");
    }

    #[test]
    fn sites_normalize_to_a_bare_host() {
        for raw in [
            "reddit.com",
            "Reddit.COM",
            "www.reddit.com",
            "https://www.reddit.com/r/rust?x=1",
            "reddit.com:443",
            ".reddit.com",
            "*.reddit.com",
        ] {
            assert_eq!(normalize_site(raw).as_deref(), Ok("reddit.com"), "{raw}");
        }
        // A named subdomain is kept, so the clear never widens past it.
        assert_eq!(
            normalize_site("old.reddit.com").as_deref(),
            Ok("old.reddit.com")
        );
        assert_eq!(normalize_site("localhost:8080").as_deref(), Ok("localhost"));
        for bad in ["", "reddit", "15x", "red dit.com", "a..b", "https://"] {
            assert!(normalize_site(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn clear_lines_take_period_and_site_in_either_order() {
        let v = clear_line_args("cookies reddit.com");
        assert_eq!(v["what"], "cookies");
        assert_eq!(v["site"], "reddit.com");
        assert!(v.get("period").is_none());
        for line in ["history 24h reddit.com", "history reddit.com 24h"] {
            let v = clear_line_args(line);
            assert_eq!(v["period"], "24h", "{line}");
            assert_eq!(v["site"], "reddit.com", "{line}");
        }
        let v = clear_line_args("cache 15m");
        assert_eq!(v["period"], "15m");
        assert!(v.get("site").is_none());
        // A mistyped period lands in `site`, which then refuses it.
        assert_eq!(clear_line_args("cache 15x")["site"], "15x");
    }
}
