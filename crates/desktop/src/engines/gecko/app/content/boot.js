"use strict";
// Runs before Firefox shows the window, which then only shows inside a hidden one.
ChromeUtils.importESModule("chrome://host/content/windows.sys.mjs").park(window);
ChromeUtils.importESModule("chrome://host/content/host.sys.mjs").start();
