// Firefox's windows as Windows sees them. All of this runs on the thread that owns them.
import { ctypes } from "resource://gre/modules/ctypes.sys.mjs";

const user32 = ctypes.open("user32.dll");
const { int, intptr_t: handle, uint32_t: u32, winapi_abi: abi } = ctypes;
const api = (name, ...types) => user32.declare(name, abi, ...types);

const CreateWindowExW = api("CreateWindowExW", handle, u32, ctypes.char16_t.ptr, ctypes.char16_t.ptr,
  u32, int, int, int, int, handle, handle, handle, handle);
const SetParent = api("SetParent", handle, handle, handle);
const SetWindowLongPtrW = api("SetWindowLongPtrW", handle, handle, int, handle);
const SetWindowPos = api("SetWindowPos", int, handle, handle, int, int, int, int, u32);
const SetFocus = api("SetFocus", handle, handle);
const GetFocus = api("GetFocus", handle);
const GetForegroundWindow = api("GetForegroundWindow", handle);
const GetAncestor = api("GetAncestor", handle, handle, u32);

const GWL_STYLE = -16;
const GWL_EXSTYLE = -20;
const CHILD = 0x40000000 | 0x02000000 | 0x04000000; // and clip children and siblings
const WS_POPUP = 0x80000000;
const NOZORDER = 0x4;
const NOACTIVATE = 0x10;
const FRAMECHANGED = 0x20;
const GA_ROOT = 2;

// A window nobody sees. Inside it, Firefox's own are never on the desktop or the taskbar.
const hidden = CreateWindowExW(0, "Static", "", WS_POPUP, 0, 0, 1024, 768, 0, 0, 0, 0);

/** The window's handle (HWND) as a plain number. */
export function number(window) {
  const base = window.docShell.treeOwner
    .QueryInterface(Ci.nsIInterfaceRequestor)
    .getInterface(Ci.nsIBaseWindow);
  return Number(base.nativeHandle);
}

const handleOf = (window) => handle(number(window));

/** Put `window` inside the hidden one, until the browser takes it into a pane. */
export function park(window) {
  const hwnd = handleOf(window);
  SetWindowLongPtrW(hwnd, GWL_STYLE, CHILD);
  SetWindowLongPtrW(hwnd, GWL_EXSTYLE, 0);
  SetParent(hwnd, hidden);
  SetWindowPos(hwnd, 0, 0, 0, 1024, 768, NOZORDER | NOACTIVATE | FRAMECHANGED);
}

/** Give `window` the keyboard. */
export function focus(window) {
  SetFocus(handleOf(window));
  window.focus();
}

/** Do `act`, and leave the keyboard where it was. */
export function withoutKeyboard(act) {
  const had = GetFocus();
  act();
  SetFocus(had);
}

/** Whether `window` sits in the window the user is working in. */
export function inFront(window) {
  const root = GetAncestor(handleOf(window), GA_ROOT);
  return String(root) === String(GetForegroundWindow());
}
