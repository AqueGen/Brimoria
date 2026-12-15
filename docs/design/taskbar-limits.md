# Limits on the taskbar and in the tray icon

Status: approved after Codex + Fable review (2 rounds), 2026-12-15.

## Intent

The owner wants Brimoria to replace the VS Code limit extensions. The current limit must be visible at a glance without opening anything: as a number in the tray icon, and, if the user turns it on, as a two-line text strip on the Windows 11 taskbar next to the Windows Widgets weather button.

## Owner decisions (2026-12-15)

- Tray icon draws a number: the fullest limit window (5h or weekly) of the active account. Colour by the existing thresholds. Tooltip: active account, 5h, weekly and reset times.
- One tray icon for both providers: the worst of the active Claude account and the active Codex account.
- Taskbar strip shows both providers in two lines, like the weather: line 1 the 5h and weekly percent of each provider (`Claude 4% · 23%  Codex 9% · 37%`), line 2 the reset time of each window (`↻18:40 · ↻1d 3h`). The owner asked for both windows after using the first version, which showed only the fullest one.
- Strip behaviour: primary monitor only; hidden in fullscreen apps and while the taskbar auto-hides; comes back after an Explorer restart; click opens the tray popup; if there is no free room it hides instead of covering anything.
- The strip setting is OFF by default. Brimoria auto-updates for every user; nobody gets a new overlay without turning it on.
- Security: the strip window gets only a narrow view (numbers, severities, reset times; no emails, no error texts) and may call only its own two commands. No hover tooltip on the strip. The tray tooltip keeps today's email rules and masking.

## Goals

1. Tray icon shows a 1-2 digit number in the severity colour.
2. Tray tooltip lists each active account with 5h, weekly and reset times.
3. Optional taskbar strip on Windows 11, two lines, both providers.
4. Setting "Show limits on the taskbar" (Windows 11 only), default off, with an info button (AGENTS.md rule).

## Non-goals

- macOS menu bar text (the tray number works there through the same icon code).
- Secondary monitors, left-aligned taskbar, Windows 10.
- Custom strip position, hover tooltip on the strip.
- Event hooks (`SetWinEventHook`, appbar `ABM_NEW`) and per-DPI icon font variants in v1: added only if a real-machine check shows the problem they fix.

## Anti-goals

- The strip covers the weather, Start, Search or a taskbar button.
- The strip stays on top of a fullscreen game or video.
- The strip takes focus, shows in Alt+Tab, or sends key presses to the user's app.
- New limit reads: everything renders the existing `Snapshot`.
- A live strip renderer while the setting is off.

## Facts (checked 2026-12-15)

- Owner's machine, UI Automation: `WidgetsButton` x 9..237, `StartButton` x 1256, taskbar 72 px high, 3840x2160 at 150 %, `TaskbarAl` = 1. About 1000 physical px free.
- tao 0.38.0 `window_state.rs`: `focusable(false)` -> `WS_EX_NOACTIVATE` (:293); a show through tao uses `SW_SHOWNOACTIVATE` only while `MARKER_DONT_FOCUS` is set, otherwise `SW_SHOW` (:458-466); tao rebuilds style words from its own flags on every flag change, so native-only styles are erased by a later Tauri call.
- tauri 2.13.0 `webview_window.rs:57-58`: creating a webview window in a synchronous command or event handler deadlocks on Windows.
- wry never tells WebView2 that a hidden window is hidden, so a hidden strip keeps a live renderer.
- tray-icon 0.27 re-adds the icon itself on `TaskbarCreated`; tooltip limit 127 UTF-16 units + NUL.
- `capabilities/default.json` covers `main` and `popup` only; `vite.config.ts` inputs are `index.html` and `popup.html`; `build.rs` uses the default build, so every registered app command is callable from every window today.

## Approaches

A. Tauri webview window (chosen, both reviewers agree). Reuses React, severity colours (`theme.css` light/dark), the popup's reset-time helpers and 60 s clock.

B. Native window drawn with Direct2D/DirectWrite. Lighter, but needs the `windows` crate COM graphics and own text code. Kept as the fallback if A's measured memory is too high.

C. Child of `Shell_TrayWnd` via `SetParent` / owner link. Rejected: cross-process input-queue coupling, the window dies with Explorer.

## Design

### Tray number and tooltip (`tray.rs`)

- `fullest(a, now) -> Option<(kind, pct, resets_at)>`: the 5h/weekly window with the highest `effective_used`. `general_worst` is replaced by it (one rule for "which window").
- Each active account gets a status: Error/Blocked (Crit, no number), Idle (stale health or no 5h/weekly window), or Value(pct) with severity from `severity(pct)`.
- The deciding account is the max by (rank, raw pct): Crit-without-number beats everything, then higher severity, then higher pct. Number and colour come from that one account.
- Render: Value -> round first; 100 or more -> the existing mark in red; else digits 0-99 in the severity colour. Severity is taken from the rounded value (69.6 shows 70 in amber), so the digit and its colour never disagree; the raw value only breaks ties between accounts. Tray colours use darker variants on a light system theme. Error/Blocked -> red mark. Idle or no active account -> grey mark.
- Digits: bitmap font drawn into the 32x32 RGBA icon, two digits fill the width. Test at 16 px (existing halving test) and look at 24 px on the owner's 150 % machine in the visual gate; add a 24 px variant only if it smears.
- Tooltip per active account: `Claude 5h 72% ↻14:30 · wk 40% ↻Mon 09:00`; Codex first as today; email only where today's rules show it; masking unchanged. When the text exceeds 127 units, drop the email first, then cut. Reset text: within 24 h `HH:MM`, otherwise weekday + `HH:MM`; missing or passed reset -> no reset part.
- Accepted limit: if the presentation changes while Explorer is down, tray-icon can replay the previous tooltip after the restart until the next snapshot update (at most one poll interval).

### Strip data (Rust)

- `TaskbarView { providers: [ { name: "Claude"|"Codex", severity: "ok"|"warn"|"crit"|"idle", windows: [ { pct: u8, severity, resetsAt: Option<i64> } ] } ] }`, windows 5h then weekly, built from the snapshot with the same per-account status as the tray; provider severity is the fullest window, or crit/idle with no windows. Providers without an active account are left out. No identities, no error text.
- Commands only for the strip: `taskbar_view(rendered)` (current view plus taskbar theme; `rendered` reports the first paint) and `taskbar_click()` (toggle popup).
- Updates: the page polls `taskbar_view` every 2 s. The strip has no event permission, because `core:event:allow-listen` cannot be limited by event name and the global `snapshot` event carries identities.
- Command scope: `build.rs` switches to `tauri_build::Attributes::app_manifest(AppManifest::commands(&[...all registered commands, fixture commands included...]))`; `capabilities/default.json` allows all existing commands for `main` and `popup` (behaviour unchanged); a new `capabilities/taskbar.json` for window `taskbar` allows exactly `allow-taskbar-view` and `allow-taskbar-click`.

### Strip window

- Label `taskbar`, `taskbar.html` (new Vite input), built at runtime with `WebviewWindowBuilder` (not in `tauri.conf.json`, so macOS never gets it): `visible(false)`, `focused(false)`, `focusable(false)`, `decorations(false)`, `transparent(true)`, `shadow(false)`, `skip_taskbar(true)`, `always_on_top(true)`, `resizable(false)`.
- Lifecycle: created when the setting turns on (and at startup if it is on), destroyed when it turns off. Creation never runs inside the synchronous settings command: it is spawned on an async task. The page does not call `backendReady()`; `taskbar_view` returns null until the backend is ready.
- After `build()`, the window is driven only by native Win32 calls: add `WS_EX_TOOLWINDOW` once (out of Alt+Tab; also not bound to a virtual desktop), then `SetWindowPos(HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW)` to show and `ShowWindow(SW_HIDE)` to hide. No Tauri `show`, `hide`, `set_*` calls on it, because tao would rebuild the styles or flip visibility behind our back.
- First show only after the first render and a valid placement (no white flash).
- WebView2 runs with `CalculateNativeWinOcclusion` disabled: the Windows 11 taskbar preview host (`XamlExplorerHostIslandWindow`) is a full-screen window, and the occlusion check took it as covering the strip and stopped painting it for seconds. WebView2 needs the same browser args for every window in one data folder, so `main` and `popup` get the same string (a test keeps them equal). While Explorer shows thumbnail previews, its own layer still covers the strip for well under a second; that layer sits above every topmost window and the strip cannot go over it.
- Size: fixed, for the longest text (`Claude 100% · 100%  Codex 100% · 100%`), 280 logical px at the current DPI, computed once per DPI; content left-aligned. Height = taskbar height.
- Content: line 1 `Claude 4% · 23%` `Codex 9% · 37%` (5h, then weekly; a missing window is left out), each percent in its own severity colour; line 2 the reset of each window in the same order, `↻14:30` (within 24 h) or `↻2d 5h`, `—` for a window without a reset; error or blocked -> `Claude —` red, unknown -> `—` grey; no providers -> `Brimoria —`. Text and severity palette follow the taskbar theme (`SystemUsesLightTheme`, read on each tick), not the app theme. Font Segoe UI Variable at the weather's size. Each 2 s poll re-renders relative times and applies "reset passed -> 0 %", as the popup does.
- Click: `taskbar_click` -> toggle the popup (same 250 ms guard as the tray), placed above the strip (new anchor argument for `show_popup`).

### Placement (`taskbar_strip.rs`, Windows only)

Gates (strip hidden and setting hidden if they fail): Windows build >= 22000. Runtime gates (strip hidden): `TaskbarAl` = 1 (centered); taskbar on the bottom edge of the primary monitor; auto-hide off and no other bottom appbar (the work area ends exactly at the taskbar top; no message to Explorer); not fullscreen.

- Tick every 1 s on a dedicated thread, cheap Win32 only: `Shell_TrayWnd` HWND and rect, primary monitor, auto-hide, theme, fullscreen. A `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` on its own message-loop thread runs a tick at once on every foreground change, so the strip goes back above the taskbar and comes back after a full-screen window without waiting for the next second. The Alt+Tab switcher (`XamlExplorerHostIslandWindow`) does not count as full screen.
- Fullscreen: hide when `SHQueryUserNotificationState` returns `QUNS_RUNNING_D3D_FULL_SCREEN` or `QUNS_PRESENTATION_MODE`, or when the foreground window (not the desktop or shell windows) covers the whole primary monitor. `QUNS_BUSY` alone means fullscreen on some monitor: hide only if the foreground-rect check also says primary. Other values: no effect.
- UIA lookup on its own thread (COM MTA, `IUIAutomation2` connection and transaction timeouts of 2 s, `windows` 0.62 crate with `Win32_UI_Accessibility`, already in Cargo.lock): every 5th tick and at once when the taskbar HWND or rect changes. Find `WidgetsButton` and `StartButton` under `Shell_TrayWnd`; never cache element pointers; a periodic lookup that misses an element keeps the last known rects for up to 2 lookups in a row (about 10 s; UIA misses elements for a moment while apps switch, and hiding then made the strip blink), then the strip hides; after a taskbar HWND or rect change there is nothing to keep, so the strip hides until a lookup succeeds. One lookup in flight at a time; a late result after the setting turned off is dropped.
- Widgets: if `TaskbarDa` = 1 and `WidgetsButton` is not found -> hide (a renamed button must not be covered). If widgets are off -> left anchor is the taskbar left edge.
- Rect: left = Widgets right (or taskbar left) + 8 px; free room = Start left - 8 px - left; show only if free room >= strip width + one taskbar button width (48 logical px). All UIA and Win32 rects in physical pixels; the strip size is converted once per DPI.
- Topmost: on each tick, if `Shell_TrayWnd` is above the strip in z-order (walk `GW_HWNDPREV`), call `SetWindowPos(HWND_TOPMOST, ..., SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE)`. Fullscreen check runs before this in the same tick.
- Explorer restart: the HWND change drops the cached rects; the strip stays hidden until a fresh UIA lookup succeeds.

### Setting

`showTaskbarStrip` in general settings, default `false`, shown only on Windows build >= 22000, with info text (en/uk/ru): "Shows the current limits of the active Claude and Codex accounts on the taskbar, next to the weather. Works with a centered taskbar on the main monitor. Hidden in fullscreen apps and when the taskbar hides itself." No migration: the loader merges stored values over defaults.

## Checks

- Rust unit tests: account status and deciding-account choice (error vs value, blocked at low pct, Warn 71 vs 89 tie-break, rounding 99.5 -> mark), digits render, tooltip with resets and masking and the 127 cut, `TaskbarView` (no identities), placement as a pure function (rects in -> rect or hide: no Widgets with `TaskbarDa` 0/1, no room, left-aligned, auto-hide, fullscreen, DPI 150 %).
- Vitest: strip component (both, one provider, none, unknown, light/dark palette, reset passes during the 60 s timer).
- Capability test: the strip page cannot call `switch_account` (or any other main command).
- ui-visual-gate: tray icon at 16/24/32 px in all states; strip on dark and light taskbar; real taskbar screenshot on the owner's machine.
- Real-machine checks (owner's Windows 11): click Start/app buttons 20 times (strip stays visible, no blink longer than a frame); click the strip (popup opens above it, gets focus, closes on outside click, no Alt menu flash in the foreground app); Alt+Tab; Win+D; Win+Ctrl+Left/Right; fullscreen video and a game; auto-hide on; Explorer restart; sleep/resume; lock/unlock; scale change while running; accent-coloured taskbar screenshot.
- Measurements in the PR: private working set of Brimoria + WebView2 processes with the strip on vs off; Brimoria CPU over 5 minutes idle with the strip on.

## Fallbacks if real-machine checks fail

- Strip click cannot take focus reliably (tao's `set_focus` falls back to a synthetic Alt press): make the strip click-through (`WS_EX_TRANSPARENT | WS_EX_LAYERED`) and drop the click; ask the owner first, because it changes his decision "click opens the popup".
- Visible blink after taskbar clicks: add `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` re-assert.
- WebView2 cost too high: approach B for the render part.
