"use strict";
// Runs before Firefox shows the window (see `boot.js`).
ChromeUtils.importESModule("chrome://host/content/windows.sys.mjs").park(window);
window.arguments[0].wrappedJSObject.attach(window);
