// What a page's document asks of the window it's in (see `PageChild.sys.mjs`).

/** The frame that is fullscreen in a window, and the ones around it. */
const fullscreen = new WeakMap();

export class PageParent extends JSWindowActorParent {
  get #window() {
    return this.browsingContext?.top.embedderElement?.documentGlobal;
  }

  receiveMessage({ name, data }) {
    const window = this.#window;
    if (!window?.hostView) return;
    switch (name) {
      case "open":
        window.hostView.newWindow(data);
        break;
      case "fullscreen":
        fullscreen.set(window, path(this.browsingContext));
        window.windowUtils.remoteFrameFullscreenChanged(this.browsingContext.top.embedderElement);
        break;
      case "no-fullscreen":
        window.windowUtils.remoteFrameFullscreenReverted();
        break;
    }
  }

  /** The page went away while it was fullscreen. */
  didDestroy() {
    const window = this.#window;
    if (!window || !fullscreen.get(window)?.some(({ actor }) => actor === this)) return;
    fullscreen.delete(window);
    window.windowUtils.remoteFrameFullscreenReverted();
  }
}

/** The actors to tell, from the page down to `context`, with the frame each has to grow. */
function path(context) {
  const steps = [];
  let frame = null;
  for (let at = context; at; at = frame.parent) {
    steps.unshift({ actor: at.currentWindowGlobal.getActor("Page"), frame });
    // Up to the frame another process shows.
    let inside = at.currentWindowGlobal;
    while (!inside.isProcessRoot) inside = inside.parentWindowContext;
    frame = inside.browsingContext;
  }
  return steps;
}

/** Pass `window`'s own fullscreen changes on to its page. */
export function followFullscreen(window) {
  const tell = (message) => {
    for (const { actor, frame } of fullscreen.get(window) ?? []) {
      try {
        actor.sendAsyncMessage(message, frame);
      } catch {
        // That frame is gone.
      }
    }
  };
  window.addEventListener("MozDOMFullscreen:Entered", () => tell("enter"), true);
  window.addEventListener("MozDOMFullscreen:Exited", () => {
    tell("leave");
    fullscreen.delete(window);
  }, true);
}
