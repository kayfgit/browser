// A page's alert, question or sign-in, shown over that page in its own pane.
import * as windows from "chrome://host/content/windows.sys.mjs";

const HTML = "http://www.w3.org/1999/xhtml";
/** Dialogs still open, by the page (browsing context) they came from. */
const open = new Map();

/** Firefox's own code for dialogs asks the actor of this name. */
export class PromptParent extends JSWindowActorParent {
  async receiveMessage({ name, data: args }) {
    if (name !== "Prompt:Open") return undefined;
    const context = this.browsingContext;
    const window = context.top.embedderElement?.documentGlobal;
    // A page that isn't on show any more, or one still waiting to become a tab.
    if (!window?.hostView || !this.windowContext.isActiveInTab) {
      return { ...args, ok: false, promptAborted: true };
    }
    return new Promise((answer) => {
      const dialogs = open.get(context.id) ?? new Set();
      open.set(context.id, dialogs);
      const close = ask(window, args, (answered) => {
        dialogs.delete(close);
        answer(answered);
      });
      dialogs.add(close);
    });
  }

  /** The page went away: so do its dialogs. */
  didDestroy() {
    const id = this.browsingContext?.id;
    for (const close of open.get(id) ?? []) close();
    open.delete(id);
  }
}

/** Where a dialog says it comes from. */
function source({ authOrigin, promptPrincipal }) {
  if (authOrigin) return authOrigin;
  try {
    return promptPrincipal.URI.displayHostPort || promptPrincipal.URI.spec;
  } catch {
    return "This page";
  }
}

/** Show the dialog `args` describes. Returns how to take it away unanswered. */
function ask(window, args, done) {
  const { document, hostView: view } = window;
  const make = (tag, fields = {}, ...children) => {
    const element = document.createElementNS(HTML, tag);
    Object.assign(element, fields);
    element.append(...children);
    return element;
  };

  const field = (type, value, label) =>
    make("input", { type, value: value ?? "", placeholder: label, ariaLabel: label });
  const fields = {
    prompt: () => ({ value: field("text", args.value, "") }),
    promptUserAndPass: () => ({
      user: field("text", args.user, "Username"),
      pass: field("password", args.pass, "Password"),
    }),
    promptPassword: () => ({ pass: field("password", args.pass, "Password") }),
  }[args.promptType]?.() ?? {};
  const inputs = Object.values(fields);

  const box = args.checkLabel ? make("input", { type: "checkbox", checked: !!args.checked }) : null;
  const button = (number, label) => {
    const element = make("button", { type: "button", textContent: label.replace(/&(?=\S)/, "") });
    element.addEventListener("click", () => finish(number));
    return element;
  };
  const alone = args.promptType.startsWith("alert");
  const labels = [args.button0Label ?? "OK", args.button1Label ?? (alone ? null : "Cancel"),
    args.button2Label, args.button3Label];
  // `confirmEx` names every button it has.
  if (args.promptType === "confirmEx" && !args.button1Label) labels[1] = null;
  const buttons = labels.map((label, number) => label && button(number, label)).filter(Boolean);

  const form = make("form", {},
    make("div", { className: "from", textContent: source(args) }),
    make("div", { className: "text", textContent: String(args.text ?? "").slice(0, 10000) }),
    ...inputs,
    ...(box ? [make("label", {}, box, ` ${args.checkLabel}`)] : []),
    make("div", { className: "buttons" }, ...buttons),
  );
  const layer = make("div", { className: "dialog", role: "alertdialog" }, form);
  const first = inputs[0] ?? buttons[args.defaultButtonNum ?? 0] ?? buttons[0];
  first.setAttribute("autofocus", "");

  let over = false;
  function finish(number, aborted = false) {
    if (over) return;
    over = true;
    layer.remove();
    args.ok = number === 0;
    args.buttonNumClicked = number;
    args.checked = box?.checked ?? args.checked;
    if (args.ok) for (const [name, input] of Object.entries(fields)) args[name] = input.value;
    if (aborted) args.promptAborted = true;
    done(args);
    view.post(inputs.length ? "insert-blur" : "grab-focus");
  }

  layer.addEventListener("keydown", (event) => {
    // Enter on a button presses that one.
    if (event.key === "Escape") finish(alone ? 0 : 1);
    else if (event.key === "Enter" && event.target.localName === "input") finish(0);
    else return;
    event.preventDefault();
  });
  form.addEventListener("submit", (event) => event.preventDefault());
  document.documentElement.append(layer);

  // Typing into a page is the browser's Insert mode, which then gives us the keyboard.
  view.post(inputs.length ? "page-edit" : "page-hold");
  if (view.visible && windows.inFront(window)) view.focus();
  return () => finish(1, true);
}
