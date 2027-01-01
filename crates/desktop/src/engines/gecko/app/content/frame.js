// Runs in the process of a page, for its top document. `init` is the shell's scripts.
//
// They run in a world of their own (a sandbox, as Firefox's extensions have): it shares the
// page's document but not its `window`, so the page can't see, call or replace anything they
// define, and can't send the shell a message.
function (init) {
  const LIMIT = 4 * 1024 * 1024; // what the browser accepts (`protocol::MAX_LINE`)
  const worlds = new WeakMap();
  const say = (name) => (body) => {
    if (body.length < LIMIT) sendAsyncMessage(name, body);
  };

  /** The private world of the page shown now, with the shell's scripts in it. */
  function world(document = content.document) {
    let box = worlds.get(document);
    if (box) return box;
    const window = document.defaultView;
    // Its own principal, above the page's: the page's content policy doesn't apply to it.
    box = Cu.Sandbox([window], {
      sandboxPrototype: window,
      sameZoneAs: window,
      wantXrays: true,
      sandboxName: "browser",
    });
    worlds.set(document, box);
    Cu.exportFunction(say("host:post"), box, { defineAs: "__send" });
    run("window.__post = (message) => __send(String(message));", box);
    run(init, box);
    return box;
  }

  function run(source, box) {
    return Cu.evalInSandbox(source, box, null, "browser", 1);
  }

  function attempt(act) {
    try {
      return act();
    } catch (error) {
      sendAsyncMessage("host:log", `${error}`);
      return undefined;
    }
  }

  addEventListener("DOMWindowCreated", ({ target }) => {
    if (target.defaultView === target.defaultView?.top) attempt(() => world(target));
  }, true);

  addMessageListener("host:eval", ({ data }) => attempt(() => run(data, world())));

  addMessageListener("host:query", async ({ data: { id, script } }) => {
    try {
      const value = String(await run(script, world()));
      if (value.length >= LIMIT) throw new Error("the answer is too long");
      sendAsyncMessage("host:answer", { id, value });
    } catch (error) {
      sendAsyncMessage("host:answer", { id, error: `${error}` });
    }
  });

  sendAsyncMessage("host:here");
}
