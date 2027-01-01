// The Gecko helper's half inside Firefox: serves the engine helper protocol
// (`docs/engine-protocol.md`), one window per page (`view.sys.mjs`).
import { setTimeout } from "resource://gre/modules/Timer.sys.mjs";
import { connect, emit, log } from "chrome://host/content/link.sys.mjs";
import { View } from "chrome://host/content/view.sys.mjs";

const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  Downloads: "resource://gre/modules/Downloads.sys.mjs",
  SafeBrowsing: "resource://gre/modules/SafeBrowsing.sys.mjs",
});

const views = new Map();
let processes = "";

/** Called once, by the window Firefox starts with. */
export function start() {
  loadTexts();
  speakTheUsersLanguages();
  registerActors();
  watchDownloads().catch(log);
  // The lists of dangerous sites. Not at once: the first page comes first.
  setTimeout(() => {
    try {
      lazy.SafeBrowsing.init();
    } catch (error) {
      log(error);
    }
  }, 3000);
  connect(onCommand, quit);
}

function quit() {
  views.clear();
  Services.startup.quit(Ci.nsIAppStartup.eForceQuit);
}

function onCommand({ view: id = null, cmd, ...args }) {
  if (cmd === "quit") {
    quit();
  } else if (cmd === "open") {
    views.set(id, new View(id, args, events));
  } else if (cmd === "close") {
    views.get(id)?.close();
    views.delete(id);
  } else {
    // `adblock` is for the whole helper; Gecko has no ad blocker to switch.
    views.get(id)?.command(cmd, args);
  }
}

const events = {
  loaded: tellProcesses,
  /** The window closed though the browser didn't ask. */
  gone(view) {
    if (views.get(view.id) !== view) return;
    views.delete(view.id);
    emit(view.id, { ev: "crashed", reason: "the page closed its window" });
  },
};

/** What `:resources` shows as Gecko's. */
async function tellProcesses() {
  const main = await ChromeUtils.requestProcInfo();
  const pids = [main.pid, ...main.children.map((child) => child.pid)];
  if (pids.join() === processes) return;
  processes = pids.join();
  emit(null, { ev: "processes", pids });
}

/** Ask sites for the languages Windows is set to, as the other engines do. */
function speakTheUsersLanguages() {
  const { systemLocales } = Cc["@mozilla.org/intl/ospreferences;1"].getService(Ci.mozIOSPreferences);
  const wanted = systemLocales.flatMap((locale) => [locale, locale.split("-")[0]]);
  const languages = [...new Set([...wanted, "en-US", "en"])].join(", ");
  Services.prefs.setStringPref("intl.accept_languages", languages);
}

function registerActors() {
  // Firefox's shared ones: drop-down lists, date and color pickers, error pages, …
  ChromeUtils.importESModule("resource://gre/modules/ActorManagerParent.sys.mjs");
  const url = (name) => ({ esModuleURI: `chrome://host/content/${name}.sys.mjs` });
  // Firefox keeps actors without this mark from the processes of ordinary pages.
  const forPages = { allFrames: true, safeForUntrustedWebProcess: true };
  ChromeUtils.registerWindowActor("Prompt", {
    parent: url("dialogs"),
    includeChrome: true,
    ...forPages,
  });
  ChromeUtils.registerWindowActor("Page", {
    parent: url("PageParent"),
    child: {
      ...url("PageChild"),
      events: {
        chromelinkclick: { capture: true, mozSystemGroup: true },
        "MozDOMFullscreen:Request": {},
        "MozDOMFullscreen:Exit": {},
      },
    },
    messageManagerGroups: ["browsers"],
    ...forPages,
  });
  ChromeUtils.registerProcessActor("Process", {
    child: { ...url("PageChild"), observers: ["getUserMedia:request", "PeerConnection:request"] },
    safeForUntrustedWebProcess: true,
  });
}

/** The texts of Firefox's interface, which its own pages use (see `chrome.manifest`). */
function loadTexts() {
  L10nRegistry.getInstance().registerSources([
    new L10nFileSource("browser", "app", ["en-US"], "resource://firefox-interface/localization/{locale}/"),
  ]);
}

/** Files are saved to the downloads folder; the browser only says so. */
async function watchDownloads() {
  const said = new WeakSet();
  const say = (download) => {
    const name = PathUtils.filename(download.target.path ?? "a file");
    let text;
    if (download.succeeded) text = `downloaded ${name} to ${PathUtils.parent(download.target.path)}`;
    else if (download.error) text = `couldn't download ${name}: ${download.error.message}`;
    if (!text || said.has(download)) return;
    said.add(download);
    emit(null, { ev: "notice", text });
  };
  const list = await lazy.Downloads.getList(lazy.Downloads.ALL);
  const before = new Set(await list.getAll());
  await list.addView({
    onDownloadAdded(download) {
      if (before.has(download)) return;
      const name = PathUtils.filename(download.target.path ?? "a file");
      emit(null, { ev: "notice", text: `downloading ${name}…` });
      say(download);
    },
    onDownloadChanged: (download) => before.has(download) || say(download),
  });
}
