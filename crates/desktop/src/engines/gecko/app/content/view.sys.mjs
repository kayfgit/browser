// One page of the browser's: a Firefox window holding nothing but the page.
import { setTimeout } from "resource://gre/modules/Timer.sys.mjs";
import { emit, log } from "chrome://host/content/link.sys.mjs";
import { followFullscreen } from "chrome://host/content/PageParent.sys.mjs";
import * as windows from "chrome://host/content/windows.sys.mjs";

const { STATE_START, STATE_STOP, STATE_IS_NETWORK, LOCATION_CHANGE_ERROR_PAGE } =
  Ci.nsIWebProgressListener;
const SYSTEM = Services.scriptSecurityManager.getSystemPrincipal();
const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, { NetUtil: "resource://gre/modules/NetUtil.sys.mjs" });
/** Runs in the page's process; see the file. */
const FRAME = read("chrome://host/content/frame.js");

function read(url) {
  const stream = lazy.NetUtil.newChannel({ uri: url, loadUsingSystemPrincipal: true }).open();
  return lazy.NetUtil.readInputStreamToString(stream, stream.available(), { charset: "utf-8" });
}

/** Whether the browser may show `uri`: never Firefox's own privileged pages. */
function allowed(uri) {
  if (uri.scheme === "about") return /^(blank|srcdoc|crashcontent)\b/.test(uri.filePath);
  return ["http", "https", "file", "data", "blob", "view-source"].includes(uri.scheme);
}

export class View {
  #init;
  #url;
  #host;
  #window = null;
  #browser = null;
  /** Commands that came before the window was there. */
  #waiting = [];
  /** Messages for the page's process until it listens. */
  #unheard = [];
  /** Queries the page hasn't answered yet, by id. */
  #asked = new Set();
  #zoom = 1;
  #visible = false;
  #loading = false;
  #at = "";
  #history = "";

  constructor(id, { url, init }, host) {
    this.id = id;
    this.#url = url;
    this.#init = init;
    this.#host = host;
    this.wrappedJSObject = this;
    Services.ww.openWindow(null, "chrome://host/content/page.xhtml", "_blank",
      "chrome,dialog=no,all,suppressanimation", this);
  }

  /** The window's own script hands it over, before it's shown. */
  attach(window) {
    window.messageManager.loadFrameScript(script(FRAME, this.#init), true);
    this.#init = "";
    window.addEventListener("load", () => this.#begin(window), { once: true });
    window.addEventListener("unload", () => this.#host.gone(this), { once: true });
  }

  #begin(window) {
    this.#window = window;
    const browser = (this.#browser = window.document.getElementById("page"));
    window.hostView = this;
    window.browserDOMWindow = new NewWindows(this);
    showTooltips(window);
    followFullscreen(window);
    followMoves(window);

    const messages = window.messageManager;
    const mine = (act) => ({ target, data }) => target === browser && act(data);
    messages.addMessageListener("host:here", mine(() => this.#hear()));
    messages.addMessageListener("host:post", mine((body) => this.post(body)));
    messages.addMessageListener("host:answer", mine((answer) => this.#answer(answer)));
    messages.addMessageListener("host:log", mine(log));

    // Going to another site moves the page to another process.
    browser.addEventListener("WillChangeBrowserRemoteness", () => this.#leave());
    browser.addProgressListener(this);
    browser.addEventListener("oop-browser-crashed", (event) => {
      if (!event.isTopFrame) return;
      this.#leave();
      this.#emit("crashed", { reason: "its Firefox content process stopped" });
    });
    browser.addEventListener("DOMWindowClose", (event) => {
      event.preventDefault();
      this.#emit("crashed", { reason: "the page closed itself" });
    });
    // Firefox takes a window in a pane for an inactive one until told otherwise.
    window.addEventListener("mousedown", () => window.focus(), true);

    browser.docShellIsActive = this.#visible;
    this.#navigate(this.#url);
    // A tick later: Firefox still sizes the window itself once it has loaded.
    setTimeout(() => {
      if (!this.#window) return;
      this.#emit("ready", { surface: { kind: "window", handle: windows.number(window) } });
      const waiting = this.#waiting;
      this.#waiting = null;
      for (const [cmd, args] of waiting) this.command(cmd, args);
    }, 0);
  }

  #emit(ev, fields = {}) {
    emit(this.id, { ev, ...fields });
  }

  /** Pass on what the shell's own script in the page says. */
  post(body) {
    this.#emit("message", { body });
  }

  newWindow(url) {
    if (/^(https?|mailto|tel|magnet):/i.test(url)) this.#emit("new-window", { url });
    else this.#emit("notice", { text: "Gecko: this kind of link can't open in a tab" });
  }

  get visible() {
    return this.#visible;
  }

  /** Give the page, or the dialog over it, the keyboard. */
  focus() {
    windows.focus(this.#window);
    const dialog = this.#window.document.querySelector(".dialog:last-of-type [autofocus]");
    (dialog ?? this.#browser).focus();
  }

  close() {
    const window = this.#window;
    this.#window = null;
    if (!window) return;
    windows.park(window);
    window.close();
  }

  command(cmd, args) {
    if (this.#waiting) {
      this.#waiting.push([cmd, args]);
      return;
    }
    if (!this.#window) return;
    const browser = this.#browser;
    switch (cmd) {
      case "navigate":
        this.#navigate(args.url);
        break;
      case "reload":
        browser.reload();
        break;
      case "go":
        if (args.forward) browser.goForward(false);
        else browser.goBack(false);
        break;
      case "zoom":
        this.#zoom = args.percent / 100;
        browser.fullZoom = this.#zoom;
        break;
      case "focus":
        this.focus();
        break;
      case "eval":
        this.#tell("host:eval", args.script);
        break;
      case "query":
        this.#tell("host:query", args);
        break;
      case "click":
        this.#click(args.x * this.#zoom, args.y * this.#zoom);
        break;
      case "show":
        this.#visible = args.visible;
        browser.docShellIsActive = args.visible;
        break;
    }
  }

  /** Send the page's process a message, now or once it listens. */
  #tell(name, data) {
    if (this.#unheard) {
      this.#unheard.push([name, data]);
      return;
    }
    if (name === "host:query") this.#asked.add(data.id);
    this.#browser.messageManager.sendAsyncMessage(name, data);
  }

  #answer(answer) {
    if (this.#asked.delete(answer.id)) this.#emit("answer", answer);
  }

  /** The page's process is done with it: what it was asked stays unanswered. */
  #leave() {
    this.#unheard ??= [];
    for (const id of this.#asked) this.#answer({ id, error: "the page went away" });
  }

  #hear() {
    const unheard = this.#unheard ?? [];
    this.#unheard = null;
    for (const [name, data] of unheard) this.#tell(name, data);
  }

  #navigate(url) {
    let uri;
    try {
      uri = Services.io.newURI(url);
    } catch {
      // Not an address.
    }
    if (!uri || !allowed(uri)) {
      this.#emit("load-end");
      this.#emit("notice", { text: `Gecko can't open ${url}` });
      return;
    }
    this.#loading = true;
    this.#browser.loadURI(uri, { triggeringPrincipal: SYSTEM });
  }

  /** What a mouse would do: the page can't tell, and it counts as the user's. */
  #click(x, y) {
    const window = this.#window;
    // "Async" takes the mouse's usual way in, which finds the frame under the point. Frames
    // of other sites (a captcha's box) are in processes of their own.
    const point = (type, buttons, clickCount) =>
      window.synthesizeMouseEvent(type, x, y, { button: 0, buttons, clickCount }, { isAsyncEnabled: true });
    const press = () => {
      if (!this.#window) return;
      point("mousemove", 0, 0);
      point("mousedown", 1, 1);
      point("mouseup", 0, 1);
    };
    const browser = this.#browser;
    if (Services.focus.activeWindow === window && window.document.activeElement === browser) {
      press();
      return;
    }
    // Some things, like going fullscreen, are only for the page in focus, and its processes
    // learn of that a moment later.
    windows.withoutKeyboard(() => {
      window.focus();
      browser.focus();
    });
    setTimeout(press, 50);
  }

  // nsIWebProgressListener

  onLocationChange(progress, request, uri, flags) {
    if (!progress.isTopLevel) return;
    // An address Firefox refuses by itself gets its error page without a load.
    if (flags & LOCATION_CHANGE_ERROR_PAGE && this.#loading) {
      this.#loading = false;
      this.#emit("load-end");
    }
    if (uri.spec !== this.#at) {
      this.#at = uri.spec;
      this.#emit("url", { url: uri.spec });
    }
    const browser = this.#browser;
    // A page in another process starts out at 100%.
    if (browser.fullZoom !== this.#zoom) browser.fullZoom = this.#zoom;
    if (browser.docShellIsActive !== this.#visible) browser.docShellIsActive = this.#visible;
    const history = { back: browser.canGoBack, forward: browser.canGoForward };
    if (JSON.stringify(history) === this.#history) return;
    this.#history = JSON.stringify(history);
    this.#emit("history", history);
  }

  onStateChange(progress, request, flags) {
    if (!progress.isTopLevel || !(flags & STATE_IS_NETWORK)) return;
    this.#loading = !(flags & STATE_STOP);
    if (flags & STATE_START) this.#emit("load-start");
    if (this.#loading) return;
    this.#emit("load-end");
    this.#host.loaded();
  }

  onProgressChange() {}
  onStatusChange() {}
  onSecurityChange() {}
  onContentBlockingEvent() {}

  QueryInterface = ChromeUtils.generateQI([
    "nsIWebProgressListener",
    "nsISupportsWeakReference",
  ]);
}

function script(source, init) {
  const call = `(${source})(${JSON.stringify(init)});`;
  return `data:application/javascript;charset=utf-8,${encodeURIComponent(call)}`;
}

/**
 * Windows and tabs a page opens. Each becomes a tab of the browser's. The page gets a real
 * window meanwhile, since it may only learn later where that should go.
 */
class NewWindows {
  #view;

  constructor(view) {
    this.#view = view;
  }

  createContentWindowInFrame(uri, params, where, flags, name) {
    const { document } = params.openWindowInfo.parent.topChromeWindow;
    const popup = document.createXULElement("browser");
    for (const [key, value] of Object.entries({
      type: "content",
      remote: "true",
      maychangeremoteness: "true",
      messagemanagergroup: "popups",
      name,
    })) {
      popup.setAttribute(key, value);
    }
    popup.openWindowInfo = params.openWindowInfo;
    const listener = {
      onStateChange: (progress, request, state) => {
        if (!progress.isTopLevel || !(state & STATE_START)) return;
        const url = request instanceof Ci.nsIChannel ? request.URI.spec : "";
        if (!url || url.startsWith("about:")) return;
        popup.removeProgressListener(listener);
        this.#view.newWindow(url);
        // Ends its load too. Not from in here: Firefox is still at it.
        setTimeout(() => popup.remove(), 0);
      },
      QueryInterface: ChromeUtils.generateQI(["nsIWebProgressListener", "nsISupportsWeakReference"]),
    };
    document.getElementById("popups").append(popup);
    popup.hostListener = listener;
    popup.addProgressListener(listener, Ci.nsIWebProgress.NOTIFY_STATE_ALL);
    popup.addEventListener("DOMWindowClose", (event) => {
      event.preventDefault();
      event.stopPropagation();
      popup.remove();
    });
    return popup;
  }

  openURIInFrame(uri) {
    this.#view.newWindow(uri.spec);
    return null;
  }

  createContentWindow(uri) {
    if (uri) this.#view.newWindow(uri.spec);
    return null;
  }

  openURI(uri) {
    this.#view.newWindow(uri.spec);
    return null;
  }

  canClose() {
    return true;
  }

  get tabCount() {
    return 1;
  }

  QueryInterface = ChromeUtils.generateQI(["nsIBrowserDOMWindow"]);
}

/** Windows tells a pane's window nothing when the browser's window moves, so pages would go on
 * opening lists and menus where it was. Look again whenever the user does something. */
function followMoves(window) {
  let at;
  const check = () => {
    const now = `${window.mozInnerScreenX},${window.mozInnerScreenY}`;
    if (now === at) return;
    at = now;
    window.dispatchEvent(new window.Event("MozUpdateWindowPos", { bubbles: true }));
  };
  // Before the page hears of them itself.
  for (const type of ["mousemove", "mousedown", "keydown"]) window.addEventListener(type, check, true);
}

/** A page's `title` tooltips: its process asks the window to show them. */
function showTooltips(window) {
  const tooltip = window.document.getElementById("tooltip");
  const shower = {
    showTooltip(x, y, text, direction) {
      const scale = window.devicePixelRatio;
      tooltip.label = text;
      tooltip.style.direction = direction;
      tooltip.openPopupAtScreen(x / scale, y / scale, false, null);
    },
    hideTooltip: () => tooltip.hidePopup(),
    setOverLink() {},
    onBeforeLinkTraversal: (target) => target,
    getTabCount: () => 1,
    QueryInterface: ChromeUtils.generateQI(["nsIXULBrowserWindow"]),
  };
  window.docShell.treeOwner
    .QueryInterface(Ci.nsIInterfaceRequestor)
    .getInterface(Ci.nsIAppWindow).XULBrowserWindow = shower;
}
