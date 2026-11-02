# Audio Chill

*Formerly Audio MultiOut.* The internal identifier (`com.audiomultiout.app`),
settings folder and Prod Cloud app id (`audio-multiout`) are unchanged, so
upgrades keep everything.

## Add-ons

Keyboard Mapper and Cursor Manager are **add-ons**: separate programs in
`addons/<id>`, published to Prod Cloud as `chill-addon-<id>`, listed by the
catalog app `chill-addons` (`addons/catalog.json`). The host downloads a
zip, checks its SHA-256, unpacks it to `<settings>/addons/<id>`, starts it
with `--addon --data-dir --addon-dir`, and talks JSON lines over stdio
(`addons/sdk`). Its page is served at `http://addon.localhost/<id>/` and
framed; calls go page → host → add-on process. Publish with
`./scripts/publish-addons.ps1` (bump the add-on's version first).


Windows plays to one output device at a time, and remaps nothing. This does
both: it mirrors one device's audio to as many outputs as you like, processes
it on the way through, remaps your keyboard, and changes your pointer.

Built by **Golden Salman** at **GS Minds**.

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

The **Equaliser** page in the sidebar. Ten ISO bands with a preamp, plus five
voicing effects:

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

#### Presets

A preset is the **whole chain** — the ten bands, the five effects and the
preamp together — not just the curve. Recalling one that got the bass right
and then left yesterday's ambience and compression running would hand back a
sound nobody chose.

Ten are built in (Music, Movie, Gaming, Vocal, Podcast, Bass Heavy, Night,
Classical, Rock, Flat), and anything you dial in can be saved under a name of
your own and deleted again from the same panel.

#### Automatic headroom

On by default. The chain is pulled down by its largest band boost, so raising
a band changes the *tone* rather than the level — without it, a boost on
material already near full scale has nowhere to go and the limiter has to
work, which is audible.

Bass Boost and Clarity are deliberately exempt: they are asking for *more* of
something, and quietening everything else is not what the control says.

The curve drawn on the page is evaluated from the coefficients of the filters
that are actually running, headroom and preamp included, so it cannot drift
away from what you are hearing.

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

## Cursors

Every pointer pack Windows has, with the actual artwork, and one click to wear
one. Windows' own Mouse Properties lists the schemes by name and makes you
apply one to find out what it looks like; this draws all seventeen roles of any
pack without touching a thing.

**Try it** opens a pack's seventeen roles as tiles. Hovering a tile puts that
cursor under your pointer for as long as you are over it — the pack is being
rendered, not installed, and nothing has reached the system. **Wear this** is
the only thing on the page that changes Windows.

### What it will and will not do

- Writes to `HKCU\Control Panel\Cursors` and nowhere else. Per-user, so it
  needs no elevation, and no other key is touched.
- **Never deletes a cursor file or a scheme.** Removing a pack stays the job of
  whatever installed it.
- Checks every path before writing any of them. A pack with a missing file is
  refused rather than half-applied: Windows quietly substitutes a default for
  each file it cannot find, and the result is a mixture nobody chose. The card
  says which files are missing instead.
- Writes the seventeen values it understands and leaves any others alone. Some
  packs add their own — `Grab`, `Pan`, `Zoom-in` — and those are not ours to
  rewrite.
- Saves a JSON snapshot of the live configuration before every change, and puts
  it straight back if Windows rejects the new one. **Undo last change** applies
  the newest snapshot and then consumes it, so a second undo does not put back
  what the first one just undid. Twenty are kept, under `cursors\` in the
  config folder.
- **Windows default** activates the built-in `Windows Aero` scheme by name.
  Blanking the values instead would leave Windows with no cursors at all rather
  than with its own.

### Drawing a cursor

A `.cur` is a Win32 resource and a `.ani` is a container of them; a browser
will draw neither. The backend loads each file the way Windows does and draws
it into an off-screen bitmap, so the picture on the page is the picture the
pointer will be.

Transparency is recovered by drawing the same cursor **twice**, on black and on
white. Compositing gives `black = c·a` and `white = c·a + 255(1−a)`, so the
difference is `255(1−a)` and both the alpha and the un-premultiplied colour
fall out of it. Reading the bitmap's own alpha channel does not work: the older
1-bit cursors have no alpha to read, and every pixel of them would come back
fully transparent — a row of blank squares where the pack should be.

## Network Rooms

One machine hosts a room; other machines running Audio MultiOut on the same
network play what it is playing, each through an output of its own.

**Host** names a room; opening it produces a key. The room is announced on
the network once a second, so receivers find it without anybody typing an
address. The host sees each receiver, how much it has buffered, what it has
lost and whether it has gone quiet, and can remove any of them.

**Join** is one box. The host copies an **invite** — the room key, and, once
the room is open to the internet, the rendezvous that introduces the two
machines, as `7K3QM-9XF2P-…@rooms.example.org` — and whoever is joining pastes
that one string and presses Join. A room on the same network needs no address
typed at all: it is already in the list, so clicking it and pasting the key is
enough. Volume and mute are local to the machine playing: they change what it
plays and nothing else in the room.

### How it is put together

A room is **another output of the existing engine**, not a second pipeline. The
engine captures one device, equalises it once and fans the result out to every
target; hosting takes a share of that same fan-out, so what a receiver hears is
what the host hears. On the other end, a receiver drives the same `Player` that
drives a mirrored speaker, and gets the same channel mapping, resampling and
drift correction for free.

Audio goes over **UDP**, control over **TCP**. Audio is one packet every 5 ms
for the life of the room, so it is a fixed 36-byte header and raw 16-bit
samples — no allocation to send, and 996 bytes per packet, which stays inside a
1500-byte MTU so IP never fragments audio. Stereo 48 kHz costs about
1.6 Mbit/s. Control happens a handful of times per room, so it is newline-
delimited JSON, where being readable and extensible is worth far more than the
bytes.

### What goes wrong on a network, and what happens then

| | |
| --- | --- |
| Packets arrive out of order | Played in sequence order, never arrival order |
| A packet never arrives | One packet of silence — **never** a repeat of the last one |
| A packet arrives too late | Counted and dropped; its slot has already played |
| The same packet twice | Counted and ignored |
| The receiver falls behind | Oldest audio dropped, jumping to the present rather than drifting further behind |
| Clocks differ | Absorbed by the buffer, then capped |
| The host pauses | Reported as a pause, not as loss |
| The host restarts | Followed, rather than counting a billion packets as lost |
| Wi-Fi drops | Reconnects on its own, with a backoff |
| Removed by the host | Stays removed — the host refuses that address for 30 seconds |
| A packet from somebody without the key | Fails authentication and never reaches a speaker |

A gap is silence because repeating audio sounds worse than the hole and hides
the fault. A receiver that stops draining cannot slow the host or any other
receiver: sending is non-blocking, and a receiver that is not keeping up simply
misses packets.

### The room key

Every room has a key: thirty-two random bytes, shown as `7K3QM-9XF2P-…`.
Whoever has it can join and nobody else can — there is no account, no server
that vouches for anybody, and nothing that phones home. The alphabet has no
`I`, `L`, `O` or `U`, and typing `O` where a zero belongs is understood rather
than refused, because somebody is going to read this out over the phone.

There is no short code. Six digits is fine when an attacker has to be in your
house and gets one attempt per connection; it is hopeless once a room can be
reached from anywhere, and having two grades of secret would mean the weaker
one eventually being used for the wrong thing.

### Encryption

Both channels are encrypted, always, LAN included.

The handshake is Noise `NNpsk0`: ephemeral Diffie-Hellman on both sides mixed
with the room key. Every session gets fresh keys, so recording today's traffic
and learning the key tomorrow does not decrypt it. A wrong key fails the
handshake, and the host answers a failed handshake by closing the connection —
there is no error to mine and nothing to guess against. Each receiver gets its
own session, so what one of them can read tells it nothing about another's
stream.

Audio is sealed per packet with the packet's **sequence number as the nonce**,
because UDP reorders and a running counter would desynchronise the first time
one packet overtook another. That also means a packet moved to a different slot
in the stream fails authentication: tampering can discard a packet, which the
network can do anyway, but it can never forge or rearrange one. Control
messages are numbered separately, above the top bit of the nonce, so the fifth
packet and the fifth control message can never collide — nonce reuse is the one
mistake that breaks this cipher outright.

The header travels in the clear, because the receiver has to read the sequence
number before it can decrypt anything. It carries no secret.

Cryptography is `snow`'s Noise implementation and the operating system's
randomness. Nothing here invents any.

### Leaving the building

A room can also admit one receiver from across the internet. Two machines
behind home routers have no address the other can type, so a **rendezvous
server** at a fixed address introduces them: each says which room it belongs
to, learns how its own router presents it to the world, and is told where the
other appears to be. Then they hole-punch — both send to the other's addresses
at once, which opens each router's mapping from the inside — and talk
directly. When a router refuses (some do, by design), the server carries the
packets instead, and neither side has to care which happened.

The server learns nothing worth stealing. A room is identified to it by a
*hash* of the key, so the key never leaves the two machines; relayed packets
are already sealed end to end, so an operator sees two addresses exchanging
encrypted bytes at a steady rate, and that is the whole of it. On the host the
Internet access block shows registering → waiting → punching → connected, the
public address, and whether the path is relayed; on the receiver, Join over
the internet takes the server's address and the room key.

Because control now crosses networks that lose packets, it rides the same
punched UDP socket as the audio — a router mapping belongs to a socket, so a
second socket would have carefully learned an address that leads nowhere —
and whoever is waiting for an answer repeats the question until it comes.

The server is `rendezvous/`: one UDP port, no state on disk, forgets a room a
minute after both sides stop talking. `rendezvous/deploy/` has a Dockerfile
and a systemd unit, and CI builds a static Linux binary. It needs a host that
accepts public UDP — a plain VPS does; most PaaS front ends (Railway
included) only forward TCP and cannot run it.

### Staying on the local network

Discovery uses the limited broadcast address, `255.255.255.255`, which routers
do not forward — the announcement cannot leave the link it was sent on by
construction rather than by configuration. Every peer address is checked
against private, loopback and link-local ranges, on both sides, before
connecting and after accepting. The room code is never broadcast; the
announcement says only whether one is *needed*, and a wrong code gets a
deliberately vague refusal.

Hosting and joining are mutually exclusive on one machine. A host is already
playing that audio, so joining its own room would play it twice, slightly out
of step.

## Running in the background

Closing the window hides it to the tray and keeps everything running. The tray
icon reports what is active; only **Quit** actually stops it.

Under **Startup**: start with Windows, resume mirroring on launch, and start
hidden in the tray. Tick all three and the machine boots straight into working
audio with nothing to click.

Devices are remembered **by name**, so unplugging a headset and plugging it
into another port still matches. A remembered device that is missing at launch
is skipped, and the rest still start.

## Updates

The **About** page says who made this, what this particular build is, and
whether there is a newer one. It is the only page that talks to the internet,
and only about releases.

A check is one request to Prod Cloud for the newest release —
`GET https://prod-cloud.vercel.app/api/apps/get/salman/audio-multiout/latest` —
once at launch and every six hours after. The switch on the About page turns
that off, and with it off nothing here reaches the network unless **Check now**
is pressed. Nothing about you or the machine is sent: it is a `GET` of a public
feed, over the `curl` Windows has shipped since 10/1803, which is also what
fetches the virtual cable. No token is needed and none is in the app.

Versions are compared as numbers, component by component, so `0.10.0` is newer
than `0.9.0`. A pre-release counts as the version it precedes, so `1.0.0` is
never offered `1.0.0-rc2` as an upgrade. Nothing published yet (the feed's
`404 unknown app`) is an answer, not an error, and reads differently on the
page from "the update server could not be reached", which is also shown, with
the reason.

**Install** downloads the release's setup.exe (or its .msi, if a release has no
setup.exe) from `…/audio-multiout/download/<file>` and runs it. That response
carries an `x-sha256` header; the file is hashed on disk and **thrown away
unless it matches exactly** — and unless it matches the hash the feed listed,
when both are present. A download with no stated checksum is never run. The
size is checked too, because half an installer still starts and still fails,
later and less clearly.

A program cannot replace the binary it is currently executing, so the app closes
once the installer is up and the installer puts it back — nothing here
overwrites anything itself, and the version already installed stays installed
until the new one succeeds. The download address is built from the feed's file
name and refused unless it is exactly `…/get/salman/audio-multiout/download/`
followed by one path segment; otherwise an updater is a way to run an executable
of somebody else's choosing.

### Publishing a release

```powershell
./scripts/release.ps1            # build, then publish
./scripts/release.ps1 -SkipBuild # publish what is already built
```

Bump `version` in `Cargo.toml` and `gui/src-tauri/tauri.conf.json` first:
every release must be a higher version. The script builds the setup.exe and
.msi, stages them with the portable exe, and publishes all three to Prod Cloud
(app id `audio-multiout`, publisher `salman`) the way
[its guide](https://prod-cloud.vercel.app/api/apps/docs) describes: an upload
session per file, the bytes PUT straight to Google Drive, then one release call
with each file's size and SHA-256. It finishes by reading `/latest` back.

It needs the publishing token as `PROD_CLOUD_TOKEN` — an environment variable,
or a line `PROD_CLOUD_TOKEN=…` in a `.env` file at the repository root, which
git ignores. The token is never printed and never goes into the app. Prod Cloud
keeps the last three releases.

Release notes and the issue tracker stay on
[Salman23lol/audio-multiout-releases](https://github.com/Salman23lol/audio-multiout-releases),
the public repository the About page links to — the source repository is
private, and a link nobody but the author can open is worse than no link.
**Open the release page** is still there for anyone who would rather update by
hand, and is the only route for a portable copy: an installer would put the
installed version somewhere else rather than replacing the loose exe.

When an update is waiting, the sidebar puts a dot on **About** and the status
bar offers it by version. That is the whole of the notification: a version
number is not an emergency.

## Appearance

One theme, in light and dark. It follows Windows by default; the sun/moon
button in the title bar or **Settings → Look** overrides it. The typeface is a
choice of two, **Metrophobic** (default) or **Red Hat Display**, with JetBrains
Mono for numbers so meters and timings do not jitter. All three are bundled —
the app can start before any network is up.

Motion is there to say what is happening: the logo's bars move while audio
plays, output icons pulse with their level, the equaliser curve morphs as a
band is dragged, keys light up as they are pressed. With Windows' *reduce
motion* on, all of it collapses to short fades.

**Cursors** previews a pack before applying it: every pointer in the set,
drawn large, and a set of tiles where your real pointer turns into that pack's
cursor on hover. Nothing changes on the PC until **Use this pack**.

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
net/        network rooms: wire format, jitter buffer, host and receiver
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

The network side is tested in two layers. The wire format and the jitter buffer
are pure, so loss, reordering, duplication, sequence wrap-around, sender
restarts, clock drift and hostile packets are all exercised without a network —
including a sweep of random bytes that must never panic, and a flood that must
never grow the buffer past its cap. Above that, integration tests run a real
host and real receivers over loopback sockets and check the promise the design
rests on: three receivers served at once, and a receiver whose buffer is never
drained while another must keep playing and the host must keep sending.

The `--ignored` tests open real audio endpoints and install a genuine
system-wide keyboard hook, using F13–F15 — keys no physical keyboard produces
and no application acts on — so they never type into whatever has focus.

### Running a second copy safely

Two copies of the app share one configuration folder, so a test build will
otherwise adopt the real one's devices, keyboard hook and startup entry.
`MULTIOUT_CONFIG_DIR` points a copy somewhere else:

```
$env:MULTIOUT_CONFIG_DIR = "C:\Temp\multiout-test"
.	arget
eleaseudio-multiout-gui.exe
```

Note that `%APPDATA%` does **not** do this: Windows resolves the roaming
profile through `SHGetKnownFolderPath`, which ignores the environment variable.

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

The interface is a React + TypeScript app in `gui/web` (Vite, Tailwind,
Motion). `cargo tauri dev` from `gui/src-tauri` starts its dev server on
`127.0.0.1:1420` and reloads the window on every edit; `cargo tauri build`
builds it into `gui/dist` first. Run `npm install` in `gui/web` once.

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
- **An internet room now carries as many remote receivers as arrive.** A
  punched socket is a pair, so the room the guests all know is only a lobby:
  when a guest meets the host there, the rendezvous mints the two of them a
  room of their own, they finish meeting in it over a socket of its own, and
  the lobby is free for the next guest. Old receivers that cannot follow are
  served in the lobby exactly as before, one at a time — and old servers never
  mint, so against one of those the room behaves as it always did.
- **A room is stereo 48 kHz.** Other formats are negotiated by being refused,
  cleanly, rather than played wrongly.
