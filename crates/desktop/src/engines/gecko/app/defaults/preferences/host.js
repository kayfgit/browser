// This app's settings. They follow Firefox's own (`gecko/app.rs` puts both in one file).

// No updates (the browser replaces the whole folder), studies, reports or first-run pages.
pref("app.update.auto", false);
pref("app.update.background.enabled", false);
pref("app.normandy.enabled", false);
pref("app.shield.optoutstudies.enabled", false);
pref("extensions.update.enabled", false);
pref("extensions.systemAddon.update.enabled", false);
pref("datareporting.policy.dataSubmissionEnabled", false);
pref("datareporting.healthreport.uploadEnabled", false);
pref("toolkit.telemetry.unified", false);
pref("toolkit.telemetry.archive.enabled", false);
pref("browser.region.network.url", "");

// Windows tells only top-level windows that they're active, and these are panes inside the
// browser's: take the app's word for it, or a page has no caret, lists or keys.
pref("focusmanager.testmode", true);
// The browser says when a page is hidden; a child window only looks covered.
pref("widget.windows.window_occlusion_tracking.enabled", false);
// A fullscreen video fills the pane, not the monitor.
pref("full-screen-api.ignore-widgets", true);
pref("full-screen-api.warning.timeout", 0);
pref("full-screen-api.transition-duration.enter", "0 0");
pref("full-screen-api.transition-duration.leave", "0 0");

// New windows go to the browser as tabs (see `view.sys.mjs`).
pref("browser.link.open_newwindow", 3);
pref("browser.link.open_newwindow.restriction", 0);
pref("browser.zoom.siteSpecific", false);

// There's nothing to ask these with yet, so pages are told no.
pref("permissions.default.geo", 2);
pref("permissions.default.camera", 2);
pref("permissions.default.microphone", 2);
pref("permissions.default.desktop-notification", 2);
pref("permissions.default.xr", 2);
// Passwords and forms are the browser's business.
pref("signon.rememberSignons", false);
pref("browser.formfill.enable", false);
pref("accessibility.browsewithcaret_shortcut.enabled", false);

// One process kept ready for the next page instead of three: they cost memory.
pref("dom.ipc.processPrelaunch.fission.number", 1);

// It opens a window of its own to try out the video hardware.
pref("media.sanity-test.disabled", true);
