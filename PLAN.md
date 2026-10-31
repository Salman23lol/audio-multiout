# Audio MultiOut — rebuild plan

Written 2026-10-31. Status: **plan only, nothing changed yet.**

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

The saved setup on the dev machine is `CABLE Input (VB-Audio Virtual Cable)` →
`Speakers (USB Audio Device)`, with `auto_mirror` and `start_hidden` on.

| # | Problem | Where |
|---|---|---|
| 1 | **Devices are matched by exact display name.** Windows renames a USB device that comes up on another port (`Speakers (2- USB Audio Device)` also exists on this machine). If the name differs, nothing matches and `auto_start` returns without a word. | `gui/src-tauri/src/lib.rs` `auto_start`, `start` |
| 2 | **A dropped stream is never rebuilt.** Windows often resets audio endpoints in the first minute after login. Output stream errors only go to `eprintln!`, which a hidden GUI app has nowhere to print, and the engine still counts as "running", so nothing retries. Result: running but silent. | `engine/src/engine.rs` (output `err` callback) |
| 3 | **The boot retry gives up after 2 minutes** (40 × 3 s) and logs no reason. | `lib.rs` `setup` |
| 4 | **The device watcher only resumes for known names**, and only by polling every 3 s. | `lib.rs` `watch_for_new_devices` |
| 5 | **No persistent log.** Failures at boot leave no trace to diagnose. | `appinfo.rs` (in-memory only) |
| 6 | **A second app competes for the same job.** `D:\Random\MultiAudio` (the earlier C++ port) is also registered in `HKCU\...\Run` with the same source and target. | registry |

## Decision: target stack

| Layer | Now | New |
|---|---|---|
| Audio engine | Rust + cpal + ringbuf | **Kept**, plus a supervisor (phase 1) |
| Device events | 3 s polling, by name | **WASAPI `IMMNotificationClient`**, by endpoint ID |
| Desktop shell | Tauri 2 | **Kept** |
| Front-end | One hand-written `app.js` + 100 KB CSS | **React + TypeScript + Vite + Tailwind**, with shadcn/ui-style components |
| Front-end ↔ back-end | Hand-typed `invoke` strings | Generated types (`tauri-specta`) |
| Logging | In memory | Rotating file log via `tracing` in `%APPDATA%\com.audiomultiout.app\logs` |

Rejected: finishing the C++ port (same interface, several features never run)
and a C#/WinUI rewrite (would throw away the tested engine and networking).

## Phase 0 — clean up (½ day)

- [ ] Remove the `MultiAudio` startup entry. Archive `D:\Random\MultiAudio`
      as reference only.
- [ ] Decide which features stay in v1.0. Options: audio routing + EQ (core),
      keyboard remapper, cursor packs, network rooms, apps page, mini player.
      Cutting the rarely used ones makes the new interface much simpler.

## Phase 1 — make it start reliably (first, before any UI work)

Goal: **turn the PC on with the headphones plugged in, and audio is playing
within 10 s of login with no window opened. Same after unplugging/replugging,
sleep/resume, and changing USB ports.**

1. **Identify devices by endpoint ID, fall back to name.** Save both the
   WASAPI endpoint ID and the friendly name. Match by ID first, then by name
   with the `N- ` prefix removed, then by unique substring.
2. **Engine supervisor** (new `engine/src/supervisor.rs`): owns the desired
   routing and keeps reality matching it.
   - States: `Idle → WaitingForDevices → Starting → Running → Recovering`.
   - Every stream error (input or output) goes into a channel, not `eprintln!`.
   - A failed output is removed and re-added on its own; a failed source
     restarts the whole graph. Backoff 0.5 s → 1 s → 2 s → … → 30 s, **no time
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
- [ ] different USB port (`2- …` name)
- [ ] sleep → wake
- [ ] the log explains every step

## Phase 2 — new front-end

1. Scaffold `gui/web/` (Vite + React + TS + Tailwind); Tauri `frontendDist`
   points at its build output, `devUrl` at the Vite dev server.
2. Generate TypeScript bindings for every Tauri command and event.
3. **Design first:** a short design brief and mock-ups for the main screen
   before any code. Principles:
   - One main screen: **source → outputs**, a big on/off switch, a live
     status line ("Playing to Speakers · USB" / "Waiting for headphones…").
   - The current state is always visible; errors say what to do.
   - Settings, EQ and extras live in secondary pages, not on the main screen.
   - Follow the Windows light/dark setting; keep one accent colour; drop the
     four-theme system unless wanted.
   - Keyboard accessible, readable at 100–200 % scaling.
4. Port the pages one by one, in this order: Audio → Equaliser → Settings →
   tray/mini window → kept extras (keys, cursors, rooms).
5. Delete `gui/dist/app.js`, `styles.css` and `themes.css` once each page
   is ported.

## Phase 3 — release

- [ ] Version 0.6.0, changelog, README updated for the new interface.
- [ ] Installer (Tauri NSIS bundle) that upgrades the existing 0.5.0 install
      and keeps `settings.json` (migrate saved names → IDs on first run).
- [ ] Code signing to avoid SmartScreen warnings (if a certificate is
      available).
- [ ] Update check keeps working against GitHub releases.

## Order of work

1. Phase 0 → 2. Phase 1 (ship as 0.5.1 so boot is fixed early) →
3. Phase 2 → 4. Phase 3 (0.6.0).

## Open questions

- Which extra features stay (keys, cursors, rooms, apps page, mini player)?
- Any visual direction or reference apps for the new interface?
- Is the C++ `MultiAudio` project to be archived or deleted?
