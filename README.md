# audio-multiout

Play Windows audio through several output devices at the same time — e.g. five
headphones all hearing the same thing. Windows only lets one device be the
default; this mirrors that device's audio to as many others as you like.

Two front ends over one shared engine:

| | |
| --- | --- |
| **GUI** | `target/release/audio-multiout-gui.exe` — Tauri desktop app |
| **CLI** | `target/release/audio-multiout.exe` — same thing in a terminal |

No driver, no installer, nothing registered with the system — just run it.

## The GUI

Pick a source, tick the headphones that should hear it, press **Start**.

**You can tick and untick devices while audio is playing.** A device joins or
leaves on its own without interrupting any of the others — no restart, no gap
for everyone else. The live meters follow along.

The **Live** panel shows one bar per device. They should all move together; one
stuck at *silent* while the others show signal is the one to investigate.

### Running in the background

Closing the window does not stop the audio — it hides to the notification area
and keeps playing. The tray icon's tooltip says what is happening; right-click
it for **Open**, **Stop mirroring** and **Quit**. Only Quit actually ends it.

### Starting automatically

Three independent switches under **Startup**:

| | |
| --- | --- |
| **Start with Windows** | registers the app to launch when you sign in |
| **Resume mirroring on launch** | reconnects the saved devices as soon as it starts |
| **Start hidden in the tray** | launches without opening the window |

Tick all three and the machine boots straight into every headphone working,
with no window and nothing to click.

Your source, targets and buffer are saved whenever you start or change them,
and devices are remembered **by name** — unplugging a headset and plugging it
back into a different port does not confuse it. If a remembered device is
missing at launch it is skipped and the rest still start.

"Start with Windows" is a `Run` registry value under `HKCU`, so it needs no
elevation and shows up in Task Manager's Startup tab like any other entry. Turn
it off there and the app notices: the tick reflects what Windows actually has,
not what was last saved.

## The CLI

```
audio-multiout --list                     see your devices
audio-multiout                            interactive picker
audio-multiout -s 3 -t 0,1,2,4            capture device 3, mirror to the rest
audio-multiout -s fxsound -t usb,realtek  same thing, by name
```

| flag | meaning |
| --- | --- |
| `-s, --source <d>` | device to capture from (normally your default output) |
| `-t, --targets <list>` | comma-separated devices to mirror to |
| `-g, --gain <f>` | volume for all targets, `1.0` = unchanged |
| `--latency <ms>` | buffer depth, 10–2000, default 80 |
| `-l, --list` | list devices and exit |

Devices can be given as an index from `--list` **or** as part of the name.
Prefer names in a saved shortcut: indices shift as soon as a headset is plugged
in or unplugged. Per-device volume goes after a colon: `-t "usb:0.5,realtek"`.

The CLI prints a level meter that redraws in place, and a status line only when
a counter moves:

```
[status] 0 frames dropped, 3 source gaps  Speakers (USB Audio Device): 1 rebuffers
```

- **frames dropped** — a target stalled long enough to overflow its buffer.
  Should stay at 0. If one device keeps dropping, raise the buffer.
- **source gaps** — the source went quiet and started again. Normal: WASAPI
  sends nothing at all while nothing is playing. Not an error.
- **rebuffers** — a target refilled after a gap. Expect one per gap. No audio is
  lost; the delay is just re-established.

## Recommended setup for several headphones

The **source** device keeps playing on its own — it is the audio being copied,
and it plays with normal system latency. The mirrored devices are one buffer
behind it (~80 ms by default).

That gap doesn't matter if each person only hears one headset. But if you want
all of them in step with each other, don't put anyone on the source:

1. Set some device nobody listens to as the Windows default output — onboard
   Realtek with nothing plugged into it works well.
2. Run with that as the source and every headphone as a target.

Now they all go through the same path and share the same delay.

If you need tighter sync, drop the buffer to 30–40 ms. Lower means more risk of
dropouts; if rebuffers start appearing, raise it again.

## How it works

Windows exposes *loopback capture*: an output device can be opened for reading,
handing back exactly what is being mixed to it. That is the source. Each
captured block is copied into one lock-free ring buffer per target, and each
target's playback callback drains its own buffer.

Two things drive the design:

**Every device runs on its own clock.** Two devices that both report 48 000 Hz
drift apart by a few samples per second, so a fixed copy would slowly overflow
one buffer and starve another. `engine/src/resample.rs` interpolates at a ratio
continuously nudged by how full the buffer actually is, capped at 0.2% — far
below an audible pitch shift. It also converts sample rates outright when a
device won't run at the source rate, and maps channel counts.

**cpal's WASAPI streams are `!Send`.** They must be created, used and dropped on
one thread. So `engine/src/engine.rs` owns a worker thread holding every stream;
the `Engine` handle talks to it over channels and reads counters through
atomics. Adding a target mid-run means building a stream on that thread and
handing its ring buffer to the capture callback through a channel the callback
drains without ever blocking — which is why toggling a device doesn't disturb
the others.

Because each target has its own buffer, one slow or flaky device can only
glitch itself.

## Layout

```
engine/     the audio engine, shared by both front ends
autostart/  Windows login registration (its own crate so it is testable
            without linking the whole GUI)
cli/        terminal front end
gui/        Tauri app: dist/ is the frontend, src-tauri/ the backend
```

## Tests

```
cargo test                      # resampler unit tests
cargo test -- --ignored         # live device tests (needs real hardware)
```

The unit tests cover conversion ratios, drift-correction bounds, channel
mapping, gain and underrun behaviour, plus login registration being idempotent
in both directions — turning autostart *off* when it was never *on* must
succeed, which is where `tauri-plugin-autostart` failed and took every other
startup preference down with it. The `--ignored` tests open real endpoints and
exercise adding/removing targets while running.

## Building

```
cargo build --release
```

`.cargo/config.toml` points the linker and `dlltool` at the winlibs MinGW-w64
install, because the `windows-gnu` toolchain on this machine ships neither a
working linker nor a working `dlltool`. On a machine with the MSVC toolchain, or
a normal MinGW in `PATH`, delete that file.

Two notes specific to the GNU toolchain: the Tauri crate is built as `rlib`
only (a `cdylib` overflows the MinGW export table, and the `cdylib`/`staticlib`
types are only needed for Tauri mobile), and the linker warns about
`.rsrc merge failure: multiple non-default manifests` because both rustc and
`tauri-build` supply an application manifest. The build succeeds; on MSVC
neither applies.

## Limits

- Windows only — loopback capture is a WASAPI feature.
- Bluetooth headsets add their own latency (often 100–200 ms) that varies by
  device, so several Bluetooth sets will not be tightly in sync with each other.
- The GUI mirrors at unity gain. Per-device volume is CLI-only for now.
- Changing the source device requires Stop and Start; targets do not.
- Startup registration is per-user (`HKCU`), so it applies to your account
  only, and it points at wherever the .exe currently lives — move the binary
  and you need to re-tick the box.
