# Audio MultiOut

Windows plays to one output device at a time, and remaps nothing. This does
both: it mirrors one device's audio to as many outputs as you like, processes
it on the way through, and remaps your keyboard.

| | |
| --- | --- |
| **GUI** | `target/release/audio-multiout-gui.exe` — Tauri desktop app |
| **CLI** | `target/release/audio-multiout.exe` — audio mirroring in a terminal |

No driver, no installer, nothing registered with the system.

## Audio

Pick a source, tick the outputs that should hear it, press Start. Devices can
be ticked and unticked **while audio is playing** — one joins or leaves without
interrupting any of the others.

Each output row carries its own live level meter, so ticking a device and
confirming it makes sound is one glance rather than two screens.

### The one rule worth knowing

**The source device keeps playing to its own speakers or headphones.** The
outputs list *adds* destinations; it cannot take audio away from the device
Windows is already feeding. If you can still hear the original, that is why.

To silence it, point Windows (or just that app) at a device nobody listens to,
and let this app feed the ones you do:

```
Windows default ─→ a device with nothing plugged into it
                      └╌ captured here ╌→ [EQ] ─┬─→ headphones
                                                └─→ speakers
```

Everything you hear is then a mirrored output sharing one delay, so the devices
stay in sync with each other — and unticking one genuinely silences it.

### Virtual input, for machines with one output

That trick needs a device nobody listens to. A laptop with a single pair of
speakers has none, and on it mirroring has nothing to add: the only output is
both the source and the only destination, so there is nowhere for the equaliser
to sit.

The missing piece is an *input* — something applications play into. Windows
only lets a **driver** create one, which is why no user-mode app can conjure it
up. So the Audio page installs one: press **Install the virtual cable** and the
app downloads VB-Audio's driver, runs it elevated, waits for Windows to publish
the device, makes it the default output and starts the chain. One button, one
Windows prompt.

```
every app ─→ CABLE Input (default output) ─╌ captured here ╌→ [EQ] ─→ speakers
```

With that in place the caveat above disappears: nothing reaches the speakers
except what this app sends there, so the equaliser applies to everything and
unticking an output really does silence it.

The driver is VB-Audio's, not ours — free for personal use, fetched from their
site when asked for, and removed again by **Remove the cable** on the same
panel. Any cable already installed is detected and used instead: VB-CABLE,
VoiceMeeter and Virtual Audio Cable are all recognised.

### Equaliser and effects

Ten ISO bands with a preamp, plus five voicing effects:

| | |
| --- | --- |
| **Bass Boost** | low shelf at 100 Hz |
| **Clarity** | high shelf at 3.5 kHz |
| **Surround Sound** | mid/side widening |
| **Dynamic Boost** | compressor with make-up gain |
| **Ambience** | short Schroeder reverb |

Filters are IIR, so the EQ, compressor and widener add **no latency at all**;
only ambience has a tail, by definition. A flat chain is bypassed entirely and
is verified sample-for-sample identical, so it costs nothing when off.

This is the part of FxSound that matters, without the driver — see
[Limits](#limits).

### Buffer

Lower is tighter sync between devices, higher is safer against dropouts.
Default 80 ms. If the Health strip starts reporting rebuffers, raise it.

## Keyboard

Remap keys, globally or per application. It is one page: pick the base map or
a layer, click a key on the board, and edit what it does. The board is
colour-coded by what each key does, marks keys that carry a double tap, and
lights up whichever keys you are physically holding.

- **Remaps** — any key to any other key, with modifiers, to typed text, or to
  nothing at all.
- **Layers** — hold a trigger key and the whole board changes. Optionally the
  trigger still does its old job when *tapped* rather than held.
- **Double tap** — a second action when a key is tapped twice. The window
  follows your Windows double-click speed, because that is what your fingers
  are already trained on.
- **Profiles** — different mappings depending on the focused executable, with a
  fallback profile for everything else.

Setting a double-tap action necessarily **delays that key's single tap** until
the window closes: until then there is no way to know which was meant. Keys
without one stay instant.

### Getting out of trouble

A bad mapping can make the keyboard hard to use, so the way out never needs the
keyboard: the tray menu has **Disable keyboard mapping**, reachable with the
mouse alone.

## Apps

Lists every program holding an audio stream, across all outputs, with a live
indicator for what is actually making sound.

**Per-tab routing is not possible, on any software.** A browser mixes all its
tabs together before Windows ever sees them, so one browser is one stream
however many tabs are playing — there is no tab anywhere in the audio stack for
anything to route on. Two browser windows started under separate profiles are
two processes, and those *can* go to different outputs:

```
"%LOCALAPPDATA%\Programs\Opera GX\opera.exe" --user-data-dir="%LOCALAPPDATA%\OperaSecond"
```

Moving a program to a device of its own is left to Windows itself. The
interface behind that setting, `IAudioPolicyConfigFactory`, is shipped but not
documented, and its method table differs between builds — on Windows 10 22H2 it
activates only under IID `2a59116d`, whose layout matches no published variant.
Calling a guessed offset means calling an unknown function inside your own
process, so the page opens Windows' own page instead and names the program to
look for.

## Running in the background

Closing the window hides it to the tray and keeps everything running. The tray
icon reports what is active; only **Quit** actually stops it.

Under **Startup**: start with Windows, resume mirroring on launch, and start
hidden in the tray. Tick all three and the machine boots straight into working
audio with nothing to click.

Devices are remembered **by name**, so unplugging a headset and plugging it
into another port still matches. A remembered device that is missing at launch
is skipped, and the rest still start.

## Appearance

Five themes, each carrying its own palette *and* its own motion — how fast
things move, how they ease, how much they glow — plus one signature: Nord
frosts its panels, Graphite squares every corner and takes no time at all,
Daylight lifts surfaces under the pointer, Synthwave runs a scanline across the
window. Midnight is the default.

Nothing is drawn while the window is in the tray. Hiding a window does not
raise the web `visibilitychange` event, so the backend announces it instead and
the interface stops entirely — with a slow watchdog that asks the backend
directly, so a missed event can never leave it frozen. Idle in the tray costs
about 4% of one core, most of it the audio engine doing real work.

## Setting up, and taking it off again

The first launch opens a five-step **walkthrough**: what the app does, pick a
source and its outputs, switch the keyboard mapper on or off, decide about
startup and shortcuts, then finish — optionally starting the mirroring there
and then. Skipping it is one click, and Settings can run it again later.

**Setup** lists everything the app can put on this machine and what is actually
there right now, each row read from the machine rather than remembered:

| | |
| --- | --- |
| Settings folder | `%APPDATA%\com.audiomultiout.app` |
| Start with Windows | one `Run` value under HKCU |
| Start menu entry | a `.lnk` in the per-user Programs folder |
| Desktop shortcut | the same, on the desktop |

The audio device count and the keyboard hook appear as read-only rows, so a
machine with no outputs or a hook that failed to install says so here rather
than looking merely idle. **Run all recommended steps** does the missing ones;
each row can also be installed or removed on its own.

**Uninstall** is the exact inverse: tick the startup entry, the shortcuts, the
settings and profiles — or all three — and remove them, with a second click to
confirm because deleting the settings cannot be undone. Every part reports
separately, so a shortcut that is locked open does not stop the rest.

The program file itself is left alone. A running executable cannot delete
itself on Windows, so a portable copy tells you to quit and delete it; a copy
that came from the MSI or NSIS bundle is detected in the uninstall registry and
offers to hand over to the real uninstaller, quitting so it can do its work.

## Layout

```
engine/     audio: loopback capture, per-device ring buffers, resampling, DSP
keys/       keyboard: the mapper, and the Win32 hook around it
autostart/  Windows login registration
cli/        terminal front end for the audio side
gui/        Tauri app — dist/ is the frontend, src-tauri/ the backend
```

## How it works

**Audio.** Windows can open an output device for *reading* (WASAPI loopback),
handing back what is being mixed to it. Each captured block is equalised once,
then copied into one lock-free ring buffer per target; each target's callback
drains its own.

Two constraints shape it. **Every device runs on its own clock** — two
endpoints both reporting 48 kHz drift apart by a few samples a second, so a
fixed copy would overflow one buffer and starve another. `engine/src/resample.rs`
interpolates at a ratio continuously trimmed by actual buffer fill, capped at
0.2%, far below an audible pitch shift. And **cpal's WASAPI streams are
`!Send`**, so a worker thread owns every stream and serves add/remove commands,
handing new ring buffers to the capture callback through a channel it drains
without ever blocking.

**Keyboard.** A `WH_KEYBOARD_LL` hook feeds `keys/src/mapper.rs`, which is pure
— no Win32 call in sight — and therefore fully testable. The subtle requirement
is symmetry: whatever a press emitted, its release must undo. A layer can drop
or the foreground app can change while a key is still held, so each press
records what it sent and the release replays that, rather than re-resolving
from current state and stranding a key down.

Windows silently removes a low-level hook whose callback runs slow, with no
error and no way to ask. A watchdog reinstalls it every few seconds so a silent
removal heals itself.

## Tests

```
cargo test                      # everything
cargo test -- --ignored         # live tests: real devices, a real hook
```

Unit tests cover resampler ratios and drift bounds, channel mapping, underrun
behaviour, every EQ band and effect (measured against sine waves, not
eyeballed), the mapper's layers, profiles and double-tap timing, and login
registration being idempotent in both directions.

The `--ignored` tests open real audio endpoints and install a genuine
system-wide keyboard hook, using F13–F15 — keys no physical keyboard produces
and no application acts on — so they never type into whatever has focus.

## Building

```
cargo build --release
```

`.cargo/config.toml` points the linker and `dlltool` at the winlibs MinGW-w64
install, because the `windows-gnu` toolchain on this machine ships neither a
working linker nor a working `dlltool`. On a machine with MSVC, or a normal
MinGW in `PATH`, delete that file.

Two notes specific to the GNU toolchain: the Tauri crate is built as `rlib`
only (a `cdylib` overflows the MinGW export table), and the linker warns about
`.rsrc merge failure: multiple non-default manifests` because both rustc and
`tauri-build` supply a manifest. The build succeeds; on MSVC neither applies.

The UI ships **Space Grotesk** (SIL Open Font License) as two local variable
`.woff2` files rather than linking Google Fonts — this app can start before any
network is up, and a UI that needs the internet to draw its own text is a bad
trade. Being variable files, every weight from 300 to 700 is one the designer
drew, rather than something the renderer thickens by hand.

## Limits

- **Windows only.** Loopback capture and the keyboard hook are both Win32.
- **No virtual audio device of its own.** FxSound and friends ship a signed
  kernel driver so *every* app plays through them. That needs WHQL signing, a
  certificate and an elevated installer, none of which this build has — so it
  installs [VB-Audio's](https://vb-audio.com/Cable/) on request instead, and
  otherwise captures a real device, which is why the source keeps playing to
  its own output. Bundling that driver rather than fetching it, or shipping one
  of our own, is the difference between this and a product.
- **Per-process capture would need Windows 11.** Capturing one application
  before the mixer — a middle-man with no driver at all — is
  `AUDIOCLIENT_ACTIVATION_PARAMS`, and Microsoft document it as build 20348 or
  later. On Windows 10 there is no such route.
- **One EQ curve, shared by all outputs.** Per-device voicing is the natural
  next step.
- **Bluetooth** headsets add their own latency, which varies by device, so
  several of them will not be tightly in sync.
- The keyboard hook cannot see input aimed at windows running elevated unless
  this app is elevated too.
- **Audio is per process, never per tab.** See [Apps](#apps); this is a
  property of Windows and of browsers, not of this app.
