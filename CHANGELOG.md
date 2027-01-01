# Changelog

## [0.21.0](https://github.com/kayfgit/browser/compare/v0.20.2...v0.21.0) (2027-01-01)

**TL;DR**
- Two new engines, both optional downloads: Gecko, Firefox's engine (`:engine install gecko`), and WebKit, Safari's engine (`:engine install webkit`). You need neither Firefox nor a Mac.
- WebKit is for checking sites you trust, not for everyday browsing: this version of it can't wall pages off from your PC the way the other engines do.
- Fixed: some pages made Servo take all of the PC's memory and freeze Windows. Those pages now load, and no optional engine can take more than half of the memory (`engines.memory_percent`).
- Thanks to @TutsGita, whose work Gecko is built on.


### Features

* add WebKit, Safari's engine ([a8d761f](https://github.com/kayfgit/browser/commit/a8d761f98bc95aa3f3df9df242e67cdccf239114))
* run Gecko without installing Firefox ([#139](https://github.com/kayfgit/browser/issues/139)) ([97ac699](https://github.com/kayfgit/browser/commit/97ac699d2733e13f13f73508623b391216de92e0)), closes [#41](https://github.com/kayfgit/browser/issues/41)
* show an engine's first-use notice as a warning ([f64467d](https://github.com/kayfgit/browser/commit/f64467d35082cb2296edb10a407aec6a655f287e))


### Bug Fixes

* keep a runaway engine from freezing Windows ([d9c2769](https://github.com/kayfgit/browser/commit/d9c27695e7116114dfd0d47af01647a5e7e1acf8))
* stop Servo taking all memory on pages that log objects ([ccf3ad0](https://github.com/kayfgit/browser/commit/ccf3ad02dc6f1d1f01e91692fc92d628344fc7d1))

## [0.20.2](https://github.com/kayfgit/browser/compare/v0.20.1...v0.20.2) (2027-01-01)

**TL;DR**
- Security update, worth installing: 28 known security problems in the libraries the browser is built from are fixed, including in the parts that handle secure connections and web addresses.
- In normal tabs, web pages can no longer see or interfere with the browser's own helper scripts. The optional Servo and Internet Explorer engines keep the checks added in 0.20.1.
- A crash or power cut while the browser is saving no longer damages your session, settings or saved pages.
- The ad blocker's filter lists are up to date.


### Bug Fixes

* a crash or power cut while saving no longer damages the file ([#134](https://github.com/kayfgit/browser/issues/134)) ([febd800](https://github.com/kayfgit/browser/commit/febd800ed69360e842e31393a89694527a560d1a))
* keep the browser's page scripts out of the page's reach ([#132](https://github.com/kayfgit/browser/issues/132)) ([7592708](https://github.com/kayfgit/browser/commit/75927082b4c6bae62d7162862f928ed98599aacc))
* update libraries with known security problems, and check them in CI ([#135](https://github.com/kayfgit/browser/issues/135)) ([a6be36b](https://github.com/kayfgit/browser/commit/a6be36bd8a9a3a32f280cc4d111eae5452c8630e))
* update uBlock Origin Lite to 2026.1228.1533 ([#136](https://github.com/kayfgit/browser/issues/136)) ([ca61a51](https://github.com/kayfgit/browser/commit/ca61a512bc61e78b5ce815566c4fd50913c24f2f))

## [0.20.1](https://github.com/kayfgit/browser/compare/v0.20.0...v0.20.1) (2026-12-23)

**TL;DR**
- Security fix, worth updating for: the browser now checks that a key press or click really came from you before acting on what a web page asks, so a page can't make the browser press keys or copy things by itself.
- Dropping a link to a local file onto a page no longer opens it. Web links still work.
- Servo now closes together with the browser, even with its right-click menu open. An installed Servo updates itself after the browser does.


### Bug Fixes

* check what pages ask of the shell against real input ([#129](https://github.com/kayfgit/browser/issues/129)) ([1c41f1d](https://github.com/kayfgit/browser/commit/1c41f1d36ebec9f3ae446e192a5f07124091f607))
* close the Servo helper with the browser, even with a menu open ([#130](https://github.com/kayfgit/browser/issues/130)) ([b2570d3](https://github.com/kayfgit/browser/commit/b2570d3225e59871130664d5b04e989d8022dd19))

## [0.20.0](https://github.com/kayfgit/browser/compare/v0.19.0...v0.20.0) (2026-12-22)

**TL;DR**
- Almost everything the browser does by itself can now be switched off or adjusted: 57 new settings, such as how much a terminal remembers, when tabs go to sleep, or whether links show a preview.
- `:settings` lists them all with what each one does, `:set` changes one, and `:ai` can change them for you. Nothing behaves differently until you change something.
- The ad blocker's filter lists and the component that runs terminals are up to date.


### Features

* a setting for (almost) everything: 57 new switches and numbers and a :settings page ([#122](https://github.com/kayfgit/browser/issues/122)) ([01d4fa9](https://github.com/kayfgit/browser/commit/01d4fa927788b0fbe07b12912c9890641974e01a))


### Bug Fixes

* update the bundled ConPTY to 1.25.261218001 ([#127](https://github.com/kayfgit/browser/issues/127)) ([3894122](https://github.com/kayfgit/browser/commit/389412295d1c9a952a461e58b3b63fbff910c479))
* update uBlock Origin Lite to 2026.1218.1630 ([#126](https://github.com/kayfgit/browser/issues/126)) ([b5e6f09](https://github.com/kayfgit/browser/commit/b5e6f094a9757cdd899978b519ad02e36236d18d))

## [0.19.0](https://github.com/kayfgit/browser/compare/v0.18.0...v0.19.0) (2026-11-30)

**TL;DR**
- Tabs and split panes can now live in windows of their own: `:detach` one, or drag a tab off the tab strip (Ctrl+drag for a pane). `:attach` or dragging it back puts it where it came from, and `:w` remembers every window across restarts.
- `u` undoes the last change, whatever it was and in whichever window it happened, and Ctrl+R redoes it.
- `:cancel` stops downloads and AI answers in progress; updates and engines download faster over several connections; `:resize` and `:move` take sizes and positions.
- Fixes: holding a key in vim repeats again, Ctrl+S out of passthrough no longer opens scroll hints, and the ad blocker's filter lists are up to date.


### Features

* :cancel stops downloads and ai answers in progress ([#111](https://github.com/kayfgit/browser/issues/111)) ([17e839f](https://github.com/kayfgit/browser/commit/17e839f7ce7abe12ef449a882b88dfa076382ccd))
* :detach a single pane out of a split; Ctrl+drag a pane out ([#119](https://github.com/kayfgit/browser/issues/119)) ([1dd1b3d](https://github.com/kayfgit/browser/commit/1dd1b3d15b260542569ce5bd9d89c147b67b1b29))
* :detach tabs into windows of their own, :attach them back (step 2) ([#116](https://github.com/kayfgit/browser/issues/116)) ([a2aac1f](https://github.com/kayfgit/browser/commit/a2aac1fec40468be7d86cce23623768611b2c0af))
* :resize and :move take values ([#110](https://github.com/kayfgit/browser/issues/110)) ([3633920](https://github.com/kayfgit/browser/commit/3633920a1a51562d06950fcdd2c39f3f3acf922e))
* download updates and engines over several connections at once ([#104](https://github.com/kayfgit/browser/issues/104)) ([3bdc8c2](https://github.com/kayfgit/browser/commit/3bdc8c2fd5d7ad93625615ced264218dee165f5a))
* pull tabs out into their own window, and carry them back to re-dock ([#118](https://github.com/kayfgit/browser/issues/118)) ([6b6e26b](https://github.com/kayfgit/browser/commit/6b6e26b1cc028aa1264d5cc4b27b2e59964dce3f))
* Right arrow fills in the command bar's gray suggestion ([#113](https://github.com/kayfgit/browser/issues/113)) ([0ac0afa](https://github.com/kayfgit/browser/commit/0ac0afae09fafd9f7629f520a1323dd76e3d6669))
* sessions reopen detached windows; undo works across windows ([#120](https://github.com/kayfgit/browser/issues/120)) ([7195622](https://github.com/kayfgit/browser/commit/719562286de18e7614eb870ec0c4e7fbc0b63b2a))
* u undoes the last change, whatever it was; Ctrl+R redoes ([#117](https://github.com/kayfgit/browser/issues/117)) ([673753a](https://github.com/kayfgit/browser/commit/673753ac8509cd09ddc71a4bc58df35177abc029))


### Bug Fixes

* :version reads its library versions from Cargo.lock ([#115](https://github.com/kayfgit/browser/issues/115)) ([ebc3915](https://github.com/kayfgit/browser/commit/ebc391536a27875b8155902707c26fe12081b8dd))
* held keys in vim, and log where the keyboard goes after Alt+Tab ([#108](https://github.com/kayfgit/browser/issues/108)) ([2191fe9](https://github.com/kayfgit/browser/commit/2191fe930095527d7fded77506ac179ab11193bc))
* leaving passthrough with Ctrl+S no longer opens scroll hints ([#109](https://github.com/kayfgit/browser/issues/109)) ([83231d3](https://github.com/kayfgit/browser/commit/83231d34268c1f00dc5ffbd7c9c80e9affec59bc))
* update uBlock Origin Lite to 2026.1127.1828 ([#121](https://github.com/kayfgit/browser/issues/121)) ([1fce321](https://github.com/kayfgit/browser/commit/1fce321d8954093657ed0e9e043b5b4f77ee8ecf))

## [0.18.0](https://github.com/kayfgit/browser/compare/v0.17.0...v0.18.0) (2026-11-29)

**TL;DR**
- Tabs you haven't looked at for 5 minutes go to sleep and give memory back, and after 2 hours they're unloaded (they reload when you go back). The page you're looking at never sleeps.
- The download is much smaller: it now ships only Microsoft's built-in engine (WebView2). Servo is an optional extra, and Trident (Internet Explorer) is off until you switch it on. A short page asks which ones you want the first time you start this version; `:engine pick` brings it back any time.
- Servo now runs as a separate program, so if it crashes only its tabs are affected, and the window that used to flash when Servo started is gone.
- Downloads of updates and engines show their progress in the status bar, then a green ✓ or a red ✗ with the reason. A new setting (off by default) lets pages slow down while the browser is minimized.


### Features

* an engine picker on first launch, and :engine pick ([#102](https://github.com/kayfgit/browser/issues/102)) ([eb5ea03](https://github.com/kayfgit/browser/commit/eb5ea035e0ad86e485e374c1e3a51a44418b753a))
* put background tabs to sleep, and unload them after a long while ([#95](https://github.com/kayfgit/browser/issues/95)) ([b692bd5](https://github.com/kayfgit/browser/commit/b692bd5198b3654bd498a3387bdbb677b9189dd4))
* run Servo in its own process ([#99](https://github.com/kayfgit/browser/issues/99)) ([ab95593](https://github.com/kayfgit/browser/commit/ab95593586e7a5b324fb6ad91913ddb2b73312b1))
* setting to tell pages they're hidden while the browser is minimized ([#96](https://github.com/kayfgit/browser/issues/96)) ([d7fe99f](https://github.com/kayfgit/browser/commit/d7fe99fa4180eac09010db4e287e4ff4b9e75946))
* ship WebView2 only, with Servo as an optional download ([#100](https://github.com/kayfgit/browser/issues/100)) ([d5b5069](https://github.com/kayfgit/browser/commit/d5b5069a1fc337d60137224ab655bc74f24f9375))


### Bug Fixes

* stop a window flashing when Servo starts ([#101](https://github.com/kayfgit/browser/issues/101)) ([f731a5c](https://github.com/kayfgit/browser/commit/f731a5c83079646725ffa15ce1e2f7a946b4a4b9))
* update uBlock Origin Lite to 2026.1122.1948 ([#84](https://github.com/kayfgit/browser/issues/84)) ([ab56408](https://github.com/kayfgit/browser/commit/ab564087f8b92c961804957b74e9961cc3c7c892))

## [0.17.0](https://github.com/kayfgit/browser/compare/v0.16.0...v0.17.0) (2026-11-26)

**TL;DR**
- The terminal grew up: programs like htop, lazygit and vim now get mouse clicks, function keys and modern keyboard shortcuts, and text shows bold, italic, underlined and coloured as intended.
- Links in the terminal open in a new tab (Ctrl+click, or `s` in copy mode), `/` searches everything it printed, and `[` / `]` jump between your commands, with failed ones marked in red.
- Japanese, Chinese and Korean input, the emoji panel and AltGr characters now type correctly, and a finished long command marks its tab when you're elsewhere.
- Terminals now use Microsoft's newer console layer (what Windows Terminal uses): faster, and it no longer picks up another app's copy from PATH.


### Features

* bundled Microsoft ConPTY for terminals, and no conpty.dll from PATH ([#87](https://github.com/kayfgit/browser/issues/87)) ([bf0cba3](https://github.com/kayfgit/browser/commit/bf0cba3b0a87662b85b982d6a50d6000e0a5924f))
* clickable links and scrollback search in the terminal ([8e88e01](https://github.com/kayfgit/browser/commit/8e88e01ed89c22b9375d9561605230fb295b2d07))
* draw terminal text styles, cursor shapes and blink, answer colour queries ([a33ad42](https://github.com/kayfgit/browser/commit/a33ad424a88190df68009c1e88bc9b182878d5d9))
* IME and Unicode text input in the terminal ([954d23c](https://github.com/kayfgit/browser/commit/954d23c9b679874a685d8d484a5fba453471152b))
* kitty keyboard protocol in the terminal ([5ea4211](https://github.com/kayfgit/browser/commit/5ea4211780171711129c3b25158e8521965a2596))
* pass mouse clicks, drags and motion to terminal programs ([61223e4](https://github.com/kayfgit/browser/commit/61223e4e37950bbc7e4af654daed75c8dfdca323))
* s labels a terminal's links in copy mode ([062bab0](https://github.com/kayfgit/browser/commit/062bab0f6985509e8fede8034f8e047f8025da64))
* shell integration in the terminal ([#89](https://github.com/kayfgit/browser/issues/89)) ([29c5c26](https://github.com/kayfgit/browser/commit/29c5c26abac63faa1b2f0c79a7ecc11dfda5f87b))


### Bug Fixes

* one wheel report per notch in the terminal, three lines of scrollback ([c656a7d](https://github.com/kayfgit/browser/commit/c656a7d8de14d5c8ef4c037c7da52daaaef7464f))
* send F1-F12 and Ctrl+Backspace to terminal programs ([678b838](https://github.com/kayfgit/browser/commit/678b838bb9b663fed058dc01f374e8e62ac5c401))
* type AltGr characters into the terminal ([63d51a5](https://github.com/kayfgit/browser/commit/63d51a57e9e69ef1eab0056184f437b8f7d9969f))


### Performance

* faster terminal output: skip plain text in the OSC scan, 64 KB reads, paced repaints ([a51db89](https://github.com/kayfgit/browser/commit/a51db89c58d88693d6f6920c9de908f6e802b1c0))

## [0.16.0](https://github.com/kayfgit/browser/compare/v0.15.0...v0.16.0) (2026-11-20)


### Features

* load restored tabs only when they're shown ([#76](https://github.com/kayfgit/browser/issues/76)) ([041fedf](https://github.com/kayfgit/browser/commit/041fedfa87334bb6a9f620e641e309f5fff0d875))
* mark dev builds with "(dev)" in the title and an orange DEV icon ([#81](https://github.com/kayfgit/browser/issues/81)) ([6428a32](https://github.com/kayfgit/browser/commit/6428a3235c44ba0c483df8fc748cec91f5ee2f9a))
* settings for lazy tab loading, the tab speaker and hover buttons ([#80](https://github.com/kayfgit/browser/issues/80)) ([1c539f5](https://github.com/kayfgit/browser/commit/1c539f55d1d65a6d2c99d12f82d03e45937fd1e9))
* show a speaker on tabs playing sound, and :mutetab to mute one ([#77](https://github.com/kayfgit/browser/issues/77)) ([926cee6](https://github.com/kayfgit/browser/commit/926cee6b76215932f6c74ea8b764a089d1cef75e))
* widen a hovered tab and show its close and mute buttons ([#78](https://github.com/kayfgit/browser/issues/78)) ([7205fb5](https://github.com/kayfgit/browser/commit/7205fb5e5aaecb758f1b472f90871300a85d0ecc))


### Bug Fixes

* stop a quick Alt+Tab from typing Tab into a terminal ([#75](https://github.com/kayfgit/browser/issues/75)) ([ff08341](https://github.com/kayfgit/browser/commit/ff083418c73e288ad9ee446bfdd110145dd5d4db))
* update tao to 0.37 to stop a freeze when Alt meets a focus change ([#73](https://github.com/kayfgit/browser/issues/73)) ([ece9877](https://github.com/kayfgit/browser/commit/ece9877dc5664c39cc71161cdb5faadb177c8c1f))

## [0.15.0](https://github.com/kayfgit/browser/compare/v0.14.0...v0.15.0) (2026-11-18)


### Features

* :wl saves the session, then quits ([5d7fa98](https://github.com/kayfgit/browser/commit/5d7fa9831efab40b434d0927086eee728151c82f))
* a detailed diagnostic log for every launch ([5af6a59](https://github.com/kayfgit/browser/commit/5af6a59080b85a20ee640b2ceea279a65f9e37f9))
* clicking outside the command bar closes it ([14f49d6](https://github.com/kayfgit/browser/commit/14f49d6dc6dd42e642166ff16c164ad8b03b56da))
* drag tabs with the mouse to reorder them ([ff230ee](https://github.com/kayfgit/browser/commit/ff230ee688d2580a76e49342a2b18dbee7e6e540))
* keep a backup of the last saved session that had tabs ([ff6ec0d](https://github.com/kayfgit/browser/commit/ff6ec0daf1d197c51c864e284691798945e1728e))


### Bug Fixes

* an update finishing as you quit no longer wipes the saved tabs ([2dd053b](https://github.com/kayfgit/browser/commit/2dd053b8077b35dbe059f5e6f8c7cae0aa853156))

## [0.14.0](https://github.com/kayfgit/browser/compare/v0.13.1...v0.14.0) (2026-11-17)


### Features

* browser is now licensed GPL-3.0-or-later ([2b00114](https://github.com/kayfgit/browser/commit/2b001147045c225ba4b54d64a7dd8e09787f4c04))


### Bug Fixes

* update uBlock Origin Lite to 2026.1110.1816 ([5fb7bd1](https://github.com/kayfgit/browser/commit/5fb7bd1018ef95cb6e415542be0681a5dfa065b0))


### Performance

* build the ad-block engine without copying each rule ([dad43ce](https://github.com/kayfgit/browser/commit/dad43ce410deda7547346536134842e00e2673ad))
* keep rasterized glyphs instead of redrawing them every frame ([574923c](https://github.com/kayfgit/browser/commit/574923ca4e391951f226691f8f5242496f7f074a))
* render the :ai conversation only when it changes ([5d3012d](https://github.com/kayfgit/browser/commit/5d3012da7cc2e130d02abe3de9150dbe1ca1a351))

## [0.13.1](https://github.com/kayfgit/browser/compare/v0.13.0...v0.13.1) (2026-10-25)


### Bug Fixes

* :news opens in a new tab instead of replacing the page ([e6eed65](https://github.com/kayfgit/browser/commit/e6eed6589fd1bb7ea0bcc1f6c048721b74271cef))
* Ctrl+C and Ctrl+Insert copy the page selection in Normal and caret modes ([a5a785f](https://github.com/kayfgit/browser/commit/a5a785f81b539d651b0032b1ff48f35479fbf17b))
* hints follow links with a real click and label ARIA widgets ([7d1a13d](https://github.com/kayfgit/browser/commit/7d1a13d03bfab511280bb35fe02b0181291d78a1))
* the staged-update note clears itself after a few seconds ([eaf2736](https://github.com/kayfgit/browser/commit/eaf273691f8db59c65b49d4f24ae10a74079facc))
* u reopens a closed tab where it was, not at the end ([cd2d48f](https://github.com/kayfgit/browser/commit/cd2d48feedbca205ad808d4e525fb14d1cd5f1b4))

## [0.13.0](https://github.com/kayfgit/browser/compare/v0.12.0...v0.13.0) (2026-10-23)


### Features

* a :buttons tab, a + new-tab button and a catalog of ready-made buttons ([23b662f](https://github.com/kayfgit/browser/commit/23b662f36b4fcad1f5ea6d7835bd936e6a1db54a))
* clear one site's cookies, cache or history ([2a23957](https://github.com/kayfgit/browser/commit/2a2395705463b1408efa5e783a5862ab2826dfd9))
* Ctrl+W T moves a pane into a tab of its own, and the pane keys are documented ([a24d44e](https://github.com/kayfgit/browser/commit/a24d44e902da2ebba0e64702b24bb6e43ca6edab))
* read mode reads the open page, keeps a reading width, and remembers where you were ([1bff087](https://github.com/kayfgit/browser/commit/1bff0873de673da464ce97cd2d5f84d8ef57d418))
* zap mode hides parts of a page from the keyboard ([ea270cd](https://github.com/kayfgit/browser/commit/ea270cd080e7509cc7b9fee94f86ee6381193fd1))


### Bug Fixes

* hide the mouse cursor when a page hides it in Normal mode ([a5ce136](https://github.com/kayfgit/browser/commit/a5ce13632610a21048de8e9250dd28f2c8a0438f))
* keep the spaces around links in read mode ([3ecb9df](https://github.com/kayfgit/browser/commit/3ecb9df91de3b8d2c8ecd6f855f8d6801b3eb6d6))
* update uBlock Origin Lite to 2026.1018.2229 ([d71467d](https://github.com/kayfgit/browser/commit/d71467d810f815119bac1c90be010c82972a20c4))

## [0.12.0](https://github.com/kayfgit/browser/compare/v0.11.0...v0.12.0) (2026-10-17)


### Features

* :msg, :warn and :err keep every status message, warning and error ([97a63a7](https://github.com/kayfgit/browser/commit/97a63a7707e5834b53a532554ea7269b8279fec1))
* :res labels Servo's processes like Trident's ([97a63a7](https://github.com/kayfgit/browser/commit/97a63a7707e5834b53a532554ea7269b8279fec1))
* clickable back, forward and reload buttons on the tab strip and sidebar ([97a63a7](https://github.com/kayfgit/browser/commit/97a63a7707e5834b53a532554ea7269b8279fec1))
* glance opens a link in a floating card over the page ([97a63a7](https://github.com/kayfgit/browser/commit/97a63a7707e5834b53a532554ea7269b8279fec1))
* links dragged into the browser open in a new tab on the default engine ([97a63a7](https://github.com/kayfgit/browser/commit/97a63a7707e5834b53a532554ea7269b8279fec1))


### Bug Fixes

* a terminal's saved folder and :res ignore processes that only reuse a parent's ID ([7428112](https://github.com/kayfgit/browser/commit/7428112f1a6cd18f1fd42a2f5d4ea76b0a992db0))
* history completion works after `:open -t` and `-n` ([97a63a7](https://github.com/kayfgit/browser/commit/97a63a7707e5834b53a532554ea7269b8279fec1))

## [0.11.0](https://github.com/kayfgit/browser/compare/v0.10.0...v0.11.0) (2026-10-15)


### Features

* :fullscreen keeps the bars; `;` and :hud decide whether they show ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))
* pop-up windows open as a narrow pane beside their page ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))
* Shift and Ctrl with hjkl make fine and big steps in :resize and :move ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))
* sign-in pop-ups get through ad blocking ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))
* tabs in a vertical sidebar, and `;` to hide the HUD ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))


### Bug Fixes

* `;` toggles the HUD from terminal copy mode when no find is pending ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))
* a --scratch run no longer points config.toml at the scratch profile ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))
* hints and Insert reach text fields inside web components ([d63798f](https://github.com/kayfgit/browser/commit/d63798f047761ea77691b129162ebeb4e9d5d323))
* mouse-clicked new-window links open as tabs with ad blocking off ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))
* the :ai assistant waits out Groq's rate limit and sends smaller requests ([f41356e](https://github.com/kayfgit/browser/commit/f41356e4c541ad544f0de16136761488d5c788fa))

## [0.10.0](https://github.com/kayfgit/browser/compare/v0.9.0...v0.10.0) (2026-10-11)


### Features

* :resources names Trident and Servo engine processes ([786bd87](https://github.com/kayfgit/browser/commit/786bd87ff1886988f20e0361e1e91bbcf27d6f22))
* crashed WebView2 pages get the crash page and :reload ([e058752](https://github.com/kayfgit/browser/commit/e058752f4325b36724f8c46104b9161a61971e59))
* Trident, Internet Explorer 11's engine, sandboxed ([b802a26](https://github.com/kayfgit/browser/commit/b802a26802f6d06e7e269c27e65c24093d1ebb8a))


### Bug Fixes

* :default opens Settings instead of File Explorer ([a3bcaad](https://github.com/kayfgit/browser/commit/a3bcaadeb2989623d38b04c4bf0a482f64531ce8))
* YouTube's right-click menu no longer closes after a second ([4edb799](https://github.com/kayfgit/browser/commit/4edb79942ae50ecbf2a16e621eadbfd75e7194c8))

## [0.9.0](https://github.com/kayfgit/browser/compare/v0.8.0...v0.9.0) (2026-10-10)


### Features

* open links from other apps in the running browser, and :default ([c0bba08](https://github.com/kayfgit/browser/commit/c0bba087a2cb68fde8643ee98c03c4c32fe4067f))
* split from the welcome screen ([6dc718e](https://github.com/kayfgit/browser/commit/6dc718eca1470879ba3f6ab1a78c6743c239d425))


### Bug Fixes

* a page's own right-click menu no longer gets the browser's on top ([9e5cd58](https://github.com/kayfgit/browser/commit/9e5cd58c3ded56bbaafc385cb41331125f9ef5df))
* drop the key list from the terminal's copy-mode status ([82d5f75](https://github.com/kayfgit/browser/commit/82d5f75b600c1588b84e89e681fc9784711e6411))
* render markdown in the :ai answer shown in the status bar ([d7c5c79](https://github.com/kayfgit/browser/commit/d7c5c79a50e3535e9d34de0a86d9cf4641c5ef55))

## [0.8.0](https://github.com/kayfgit/browser/compare/v0.7.0...v0.8.0) (2026-10-10)


### Features

* answer site permission requests from the bar instead of Edge's pop-up ([289c4a8](https://github.com/kayfgit/browser/commit/289c4a8b27ad04dcb9beb8491ecb23ba5a19696e))
* ask before every download and show its progress ([3b59727](https://github.com/kayfgit/browser/commit/3b597279ac3df3ca056134b1d88a70ecc9fcf653))
* colour the browser's own pages and show :commands natively ([ce86cc1](https://github.com/kayfgit/browser/commit/ce86cc1b2258f24b2c8185611ecbe3652b17bf54))


### Bug Fixes

* Esc in Insert mode also closes the page's popup and leaves the field ([b4fd059](https://github.com/kayfgit/browser/commit/b4fd059e837df6634cd7df237d8b3d50932df854))
* Esc in Insert mode reaches the page, so its popup closes ([a04f1dc](https://github.com/kayfgit/browser/commit/a04f1dcbeb1016d1d6f096c45cf04db3846177f8))
* let server redirects of an allowed navigation through the redirect guard ([330f344](https://github.com/kayfgit/browser/commit/330f3440200f13af8826cd439fdaa575f3db0c62))

## [0.7.0](https://github.com/kayfgit/browser/compare/v0.6.0...v0.7.0) (2026-10-10)


### Features

* block ad and tracker requests in Servo pages ([25d5bad](https://github.com/kayfgit/browser/commit/25d5bad1ed60dceb14b2894a5e1c0fcf85442f44))


### Bug Fixes

* hints click YouTube's skip-ad button and captcha checkboxes ([ca1c894](https://github.com/kayfgit/browser/commit/ca1c8948dc5967303d607fb02aeec06abc0ea5a5))
* internal pages no longer replace the focused pane of a split ([8e0fd0a](https://github.com/kayfgit/browser/commit/8e0fd0a7cd40290925827c8c58588c0f3e56b544))
* jump to the top with gg instead of a single g ([b67712f](https://github.com/kayfgit/browser/commit/b67712f558dddda1584b3e3fa6f202e85ba0e1e0))
* keep uBlock Origin Lite on and make it the only WebView2 ad blocker ([d86d396](https://github.com/kayfgit/browser/commit/d86d396c37a572c4ad97da66b8692425e6db88e7))
* stop reloading uBlock Origin Lite under loading pages ([c7a2aba](https://github.com/kayfgit/browser/commit/c7a2aba6f3c164976192c921cde06963c9d391fc))

## [0.6.0](https://github.com/kayfgit/browser/compare/v0.4.0...v0.6.0) (2026-10-09)


### Features

* a crashing Servo page only takes down its own pane ([b64fc9a](https://github.com/kayfgit/browser/commit/b64fc9a15775735dc486659354783f85fa76c20a))
* ship Servo as a second engine in releases ([c824442](https://github.com/kayfgit/browser/commit/c82444252d98cb2956bf12d92e363c000aed93d3))
* upgrade the Servo engine to 0.6.0 ([51f0686](https://github.com/kayfgit/browser/commit/51f0686b17b64fd8767d32f8399d6d1b1c9133f6))


### Bug Fixes

* drop the PowerShell installer from releases ([47c155a](https://github.com/kayfgit/browser/commit/47c155a1be042bad1fdef5ac6f7fdb1df2791763))
* GitHub and other modern sites work in Servo ([1ea55df](https://github.com/kayfgit/browser/commit/1ea55dfe192915e26e18cc82eed7555ada793d4a))
* hints on buttons and keys a page hands back now work in Servo panes ([c6b47cc](https://github.com/kayfgit/browser/commit/c6b47ccd7a583bbb464b8c4848de9f71202fb818))
* release builds link the C runtime Servo needs, and ship it ([6946cb9](https://github.com/kayfgit/browser/commit/6946cb9d5543cc6d33c4f1781742ea98d2306207))
* Servo's page processes no longer outlive the browser ([7c0c0d8](https://github.com/kayfgit/browser/commit/7c0c0d8826258c90e7aca687bb305a18cf7b2cfc))

## [0.4.0](https://github.com/kayfgit/browser/compare/v0.3.0...v0.4.0) (2026-10-02)


### Features

* install per user and update automatically on quit ([a599b31](https://github.com/kayfgit/browser/commit/a599b315331567d5a9b34bdd86f700a07fe10f25))


### Bug Fixes

* find the old per-machine copy through Windows Installer, not by name ([f356e8d](https://github.com/kayfgit/browser/commit/f356e8d1817e2170d844f01b64e49a12d2fbf807))
* remove the downloaded installer after an update ([2debc4a](https://github.com/kayfgit/browser/commit/2debc4a79dc329ba69f2b5a3926728eaa2b8b864))

## [0.3.0](https://github.com/kayfgit/browser/compare/v0.2.1...v0.3.0) (2026-10-02)


### ⚠ BREAKING CHANGES

* :q, :wq and :x no longer quit. Use :quit (or :leave, :l); save first with :w.

### Features

* :update checks for a new version and installs it ([9647b6b](https://github.com/kayfgit/browser/commit/9647b6b544f2b75071b67dc664d4e3ea6542fad0))
* 13,000+ bangs from Kagi's list, and your own with :bang ([a4b1f8d](https://github.com/kayfgit/browser/commit/a4b1f8da9c562c304b7b6ff82799b8080d8659b6))
* inspect a page and view its source ([206ad3d](https://github.com/kayfgit/browser/commit/206ad3ddef0994c82ee9c2e33e71b20e2c4529ad))
* Kagi's list is the only bang set; :unbang switches bangs off, :resetbangs restores ([a65ab34](https://github.com/kayfgit/browser/commit/a65ab34fe58f883792e50a473612675f67875682))
* quit with :quit, :leave or :l; vim's :q no longer closes the browser ([dd2886e](https://github.com/kayfgit/browser/commit/dd2886e78feefe25d86406c539cadc6bfc03d896))
* undo and redo layout changes with U and R ([1d7db58](https://github.com/kayfgit/browser/commit/1d7db58854446a3242a8de1e1d431290257a4530))


### Bug Fixes

* a view-source tab keeps its address, so undoing its close reopens the source ([904c75f](https://github.com/kayfgit/browser/commit/904c75f3a5bac1ec7bc0450f9f54beda2cf12586))


### Performance

* read fallback fonts one glyph at a time instead of parsing whole faces ([1085da4](https://github.com/kayfgit/browser/commit/1085da4c892efd1bc8269463d6fd24ff35a7fe37))

## [0.2.1](https://github.com/kayfgit/browser/compare/v0.2.0...v0.2.1) (2026-09-30)


### Bug Fixes

* :freeze stops the web engine instead of only suspending pages ([5d4bbce](https://github.com/kayfgit/browser/commit/5d4bbcea3cd8563fa64f229dcd710ff6facbe839))
* closing a split focuses the pane you were in before, not the first one ([7ef0a68](https://github.com/kayfgit/browser/commit/7ef0a68d3a682493f21c547af0f9d90f15f3d1eb))
* hint-clicking a copy button actually copies ([fbc993f](https://github.com/kayfgit/browser/commit/fbc993fff54c9f849cf8b07e52cf41a8805057c9))
* leave passthrough and insert from inside iframes; drop the dead keyboard hook ([bfb5f3a](https://github.com/kayfgit/browser/commit/bfb5f3a36789511eb71620df1a348b3be9e76913))
* typing in a scrolled-up terminal jumps back to the prompt ([f60c1f0](https://github.com/kayfgit/browser/commit/f60c1f0e4dd8a9ba12d4f10289afee8886482b2c))


### Performance

* cut the browser's idle memory from about 160 MB to 22 MB ([8708264](https://github.com/kayfgit/browser/commit/8708264f93f2e46675d897912f92fec6edceb10f))

## [0.2.0](https://github.com/kayfgit/browser/compare/v0.1.0...v0.2.0) (2026-09-29)


### Features

* add :news to show what changed in each release ([4d8f9e9](https://github.com/kayfgit/browser/commit/4d8f9e910ca968ff8a51af2dfb80591b7955fc5d))
* leave the :ai field with Ctrl+S ([b40c9e9](https://github.com/kayfgit/browser/commit/b40c9e949ed955903df9fe9b4a2ac00c10441b8b))
* render markdown in :ai replies ([d664925](https://github.com/kayfgit/browser/commit/d66492553a5e32bfdc0681f8730c6847147c2806))


### Bug Fixes

* keep the active profile when restoring default settings ([0951462](https://github.com/kayfgit/browser/commit/09514623b37876d7a3e514fcb67229c69ecbd92f))
* no stray spaces around links and code in read mode ([fe12ba1](https://github.com/kayfgit/browser/commit/fe12ba147077e9ead3c57191c5c04bd0f213067d))
* stop aliases from replacing built-in commands ([fe492dc](https://github.com/kayfgit/browser/commit/fe492dc17d90a28f6726ae910a73c86340ad765d))

## 0.1.0 (2026-09-29)


### Features

* build MSI and PowerShell installers for each release ([ca53148](https://github.com/kayfgit/browser/commit/ca531486d8016b6f8e3b4a60400878a8a2d72867))
* installable releases (docs, CI, release automation, MSI installer) ([cdaeca2](https://github.com/kayfgit/browser/commit/cdaeca22576c89a9eb0a452c79f30f860fd15960))


### Bug Fixes

* default the terminal to PowerShell instead of nushell ([8cbbbed](https://github.com/kayfgit/browser/commit/8cbbbedc462262d2e957764f2436861527d9add3))
* hand keys a page grabbed in Normal mode back from the page itself ([04336e4](https://github.com/kayfgit/browser/commit/04336e44a51ad5c4ccb69f525124014117082e2e))
* keep the browser profile when uninstalling ([0be6e3e](https://github.com/kayfgit/browser/commit/0be6e3eef687d069a6249494498f400e52c6f29e))
* make release builds self-contained and installable ([4ce2f7e](https://github.com/kayfgit/browser/commit/4ce2f7e03e137715406f081387a491dca38700c7))
* return the keyboard to the browser after clicking a page control ([1dc15be](https://github.com/kayfgit/browser/commit/1dc15be4ef1d5b6bb56b4bc352150962dffa5c57))
* use an HKCU key path for the MSI's Start Menu shortcut ([1a457a2](https://github.com/kayfgit/browser/commit/1a457a23746beb92bd506b96d7eaf255e41a52e8))
