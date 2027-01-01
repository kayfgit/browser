// The part of a page that Firefox's interface usually handles, in the page's own process.
// One per document, frames included.
const lazy = {};
ChromeUtils.defineESModuleGetters(lazy, {
  BrowserUtils: "resource://gre/modules/BrowserUtils.sys.mjs",
});

export class PageChild extends JSWindowActorChild {
  handleEvent(event) {
    switch (event.type) {
      case "chromelinkclick":
        this.#onClick(event.sourceEvent);
        break;
      case "MozDOMFullscreen:Request":
        this.sendAsyncMessage("fullscreen");
        break;
      case "MozDOMFullscreen:Exit":
        this.sendAsyncMessage("no-fullscreen");
        break;
    }
  }

  /** Ctrl, Shift or the middle button open a link in a new tab, without asking the page. */
  #onClick(event) {
    if (event.defaultPrevented || event.button > 1 || !event.isTrusted) return;
    const where = lazy.BrowserUtils.whereToOpenLink(event);
    if (where === "current" || where === "save") return;
    const [href] = lazy.BrowserUtils.hrefAndLinkNodeForClickEvent(event);
    if (!href) return;
    event.preventDefault();
    this.sendAsyncMessage("open", href);
  }

  /** Fullscreen goes from the window down to the frame that asked, one process at a time. */
  receiveMessage({ name, data: frame }) {
    const utils = this.contentWindow?.windowUtils;
    if (!utils) return;
    if (name === "leave") utils.exitFullscreen();
    else if (!frame) utils.handleFullscreenRequests();
    else if (frame.embedderElement) utils.remoteFrameFullscreenChanged(frame.embedderElement);
  }
}

/** One per process: what a page asks of the whole of Firefox. */
export class ProcessChild extends JSProcessActorChild {
  observe(request, topic) {
    // Calls may connect, as in Firefox. The camera and microphone need a question there's
    // nothing to ask with yet.
    const answer = topic === "getUserMedia:request" ? "getUserMedia:response:deny" : "PeerConnection:response:allow";
    Services.obs.notifyObservers(null, answer, request.callID);
  }
}
