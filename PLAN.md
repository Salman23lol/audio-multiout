# Audio MultiOut â€” rebuild plan

Written 2026-10-31. Status: **Phases 0â€“2 done (0.6.0). Phase 1 reboot checklist still to confirm on real restarts.**

## Progress

**2026-11-02**
- Phase 0: removed the `MultiAudio` startup entry (was
  `"D:\Random\MultiAudio\bin\MultiAudio.exe" --tray`). Feature scope still open.
- Phase 1, steps 1, 2, 3, 5, 6 implemented:
  - `engine/src/supervisor.rs` â€” pure planning logic: endpoint-ID â†’ exact name â†’
    "`2- `"-prefix-insensitive matching, wait/start/restart/add/remove decisions,
    and a 0.5 s â†’ 30 s backoff with no give-up. 17 unit tests.
  - Engine reports per-stream health (`Engine::health`): fatal output/capture
    errors are recorded instead of `eprintln!`, and a callback counter lets a
    stalled stream be detected (4 s without callbacks).
  - `gui/src-tauri/src/supervisor.rs` â€” background thread that reconciles the
    wanted routing every second and on every device event. Replaces the 2-minute
    boot retry and the 3 s name-only device poller.
  - `gui/src-tauri/src/devnotify.rs` â€” WASAPI `IMMNotificationClient`.
  - `gui/src-tauri/src/diaglog.rs` â€” `%APPDATA%\com.audiomultiout.app\logs\audio.log`
    (1 MB rollover); every activity-feed entry and device event is written there.
  - Settings now remember endpoint IDs (`device_ids`), filled on every start.
  - Status shows why nothing is playing ("Waiting for Speakers (USB Audio Device)").
- Verified live with an isolated config: starts at launch, follows a renamed
  (`2- `) device, waits for a missing one. All workspace tests and clippy pass.
- Not yet done: step 4 (explicit sleep/resume hook â€” device events and the stall
  watchdog should cover it, to be confirmed by the checklist), and the reboot
  checklist itself, which needs this build installed.

## Why

Two problems reported:

1. **It does not work after a reboot.** Headphones are connected, the PC is
   turned on, the app starts hidden from the `Run` key, and no audio comes
   through.
2. **The interface is not good.** `gui/dist/app.js` is about 228 KB of
   hand-written JavaScript with no framework or build step. It is hard to
   change and hard to make look right.

The Rust audio engine (`engine/`) has its own tests and is not what is broken.
The plan keeps it and replaces what sits around it.

## Findings (boot failure)

The saved setup on the dev machine is `CABLE Input (VB-Audio Virtual Cable)` â†’
`Speakers (USB Audio Device)`, with `auto_mirror` and `start_hidden` on.

| # | Problem | Where |
|---|---|---|
| 1 | **Devices are matched by exact display name.** Windows renames a USB device that comes up on another port (`Speakers (2- USB Audio Device)` also exists on this machine). If the name differs, nothing matches and `auto_start` returns without a word. | `gui/src-tauri/src/lib.rs` `auto_start`, `start` |
| 2 | **A dropped stream is never rebuilt.** Windows often resets audio endpoints in the first minute after login. Output stream errors only go to `eprintln!`, which a hidden GUI app has nowhere to print, and the engine still counts as "running", so nothing retries. Result: running but silent. | `engine/src/engine.rs` (output `err` callback) |
| 3 | **The boot retry gives up after 2 minutes** (40 Ã— 3 s) and logs no reason. | `lib.rs` `setup` |
| 4 | **The device watcher only resumes for known names**, and only by polling every 3 s. | `lib.rs` `watch_for_new_devices` |
| 5 | **No persistent log.** Failures at boot leave no trace to diagnose. | `appinfo.rs` (in-memory only) |
| 6 | **A second app competes for the same job.** `D:\Random\MultiAudio` (the earlier C++ port) is also registered in `HKCU\...\Run` with the same source and target. | registry |

**2026-11-02 Â· 0.6.0** â€” Phase 2 done: new interface in `gui/web` (React +
TypeScript + Vite + Tailwind + Motion). One theme with light/dark, font choice
Metrophobic or Red Hat Display. Pages: Home, Audio, Equaliser, Keyboard (full
100% board), Cursors (with preview), Settings, About, welcome, mini panel.
Apps, Network Rooms, Setup and Uninstall screens dropped at the user's request
(their Rust commands remain). Releases publish to the release server configured in PROD_VPS_URL via
`scripts/release.ps1`.

**2026-11-02 Â· 0.7.0** â€” Renamed to Audio Chill (IDs unchanged). Keyboard
Mapper and Cursor Manager moved out into downloadable add-ons on the release server
(catalog + per-add-on apps, SHA-256 verified, child processes, framed UI).
Existing remaps auto-migrate by installing the Keyboard add-on. Icy palette
and the new logo. 0.6.1 shipped the idle-CPU fix (4% â†’ 0.2%).

## Decision: target stack

| Layer | Now | New |
|---|---|---|
| Audio engine | Rust + cpal + ringbuf | **Kept**, plus a supervisor (phase 1) |
| Device events | 3 s polling, by name | **WASAPI `IMMNotificationClient`**, by endpoint ID |
| Desktop shell | Tauri 2 | **Kept** |
| Front-end | One hand-written `app.js` + 100 KB CSS | **React + TypeScript + Vite + Tailwind**, with shadcn/ui-style components |
| Front-end â†” back-end | Hand-typed `invoke` strings | Generated types (`tauri-specta`) |
| Logging | In memory | Rotating file log via `tracing` in `%APPDATA%\com.audiomultiout.app\logs` |

Rejected: finishing the C++ port (same interface, several features never run)
and a C#/WinUI rewrite (would throw away the tested engine and networking).

## Phase 0 â€” clean up (Â½ day)

- [ ] Remove the `MultiAudio` startup entry. Archive `D:\Random\MultiAudio`
      as reference only.
- [ ] Decide which features stay in v1.0. Options: audio routing + EQ (core),
      keyboard remapper, cursor packs, network rooms, apps page, mini player.
      Cutting the rarely used ones makes the new interface much simpler.

## Phase 1 â€” make it start reliably (first, before any UI work)

Goal: **turn the PC on with the headphones plugged in, and audio is playing
within 10 s of login with no window opened. Same after unplugging/replugging,
sleep/resume, and changing USB ports.**

1. **Identify devices by endpoint ID, fall back to name.** Save both the
   WASAPI endpoint ID and the friendly name. Match by ID first, then by name
   with the `N- ` prefix removed, then by unique substring.
2. **Engine supervisor** (new `engine/src/supervisor.rs`): owns the desired
   routing and keeps reality matching it.
   - States: `Idle â†’ WaitingForDevices â†’ Starting â†’ Running â†’ Recovering`.
   - Every stream error (input or output) goes into a channel, not `eprintln!`.
   - A failed output is removed and re-added on its own; a failed source
     restarts the whole graph. Backoff 0.5 s â†’ 1 s â†’ 2 s â†’ â€¦ â†’ 30 s, **no time
     limit**.
   - Watchdog: no callback for 2 s while "running" counts as a failure.
3. **Device notifications.** Register `IMMNotificationClient`
   (`OnDeviceStateChanged`, `OnDeviceAdded/Removed`,
   `OnDefaultDeviceChanged`) and feed events to the supervisor. Keep a 10 s
   poll only as a safety net.
4. **Session events.** Restart streams after resume from sleep
   (`WM_POWERBROADCAST`) and after session unlock.
5. **File log** of every state change, device event and error, plus a
   "Copy diagnostics" button.
6. **Startup.** Keep the `Run` key. Delay first audio start until the
   supervisor sees the devices, not a fixed timer.
7. **Tests:** unit tests for name/ID matching and the supervisor state
   machine (fake device backend); an `#[ignore]` live test that disables
   and re-enables an endpoint; a manual reboot checklist (below).

**Done when** the checklist passes 5 reboots in a row:
- [ ] cold boot, headphones plugged in before power-on
- [ ] headphones plugged in after login
- [ ] unplug / replug while playing
- [ ] different USB port (`2- â€¦` name)
- [ ] sleep â†’ wake
- [ ] the log explains every step

## Phase 2 â€” new front-end

1. Scaffold `gui/web/` (Vite + React + TS + Tailwind); Tauri `frontendDist`
   points at its build output, `devUrl` at the Vite dev server.
2. Generate TypeScript bindings for every Tauri command and event.
3. **Design first:** a short design brief and mock-ups for the main screen
   before any code. Principles:
   - One main screen: **source â†’ outputs**, a big on/off switch, a live
     status line ("Playing to Speakers Â· USB" / "Waiting for headphonesâ€¦").
   - The current state is always visible; errors say what to do.
   - Settings, EQ and extras live in secondary pages, not on the main screen.
   - Follow the Windows light/dark setting; keep one accent colour; drop the
     four-theme system unless wanted.
   - Keyboard accessible, readable at 100â€“200 % scaling.
4. Port the pages one by one, in this order: Audio â†’ Equaliser â†’ Settings â†’
   tray/mini window â†’ kept extras (keys, cursors, rooms).
5. Delete `gui/dist/app.js`, `styles.css` and `themes.css` once each page
   is ported.

## Phase 3 â€” release

- [ ] Version 0.6.0, changelog, README updated for the new interface.
- [ ] Installer (Tauri NSIS bundle) that upgrades the existing 0.5.0 install
      and keeps `settings.json` (migrate saved names â†’ IDs on first run).
- [ ] Code signing to avoid SmartScreen warnings (if a certificate is
      available).
- [ ] Update check keeps working against GitHub releases.

## Order of work

1. Phase 0 â†’ 2. Phase 1 (ship as 0.5.1 so boot is fixed early) â†’
3. Phase 2 â†’ 4. Phase 3 (0.6.0).

## Open questions

- Which extra features stay (keys, cursors, rooms, apps page, mini player)?
- Any visual direction or reference apps for the new interface?
- Is the C++ `MultiAudio` project to be archived or deleted?
