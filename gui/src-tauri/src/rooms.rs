//! Network rooms, as the app sees them.
//!
//! This is the seam between the audio engine and the network crate, and it is
//! deliberately thin, because neither side should know about the other:
//!
//! * **Hosting** takes a tap on the running engine — a share of the same
//!   captured, equalised audio the speakers get — and hands it to a room. A
//!   room is therefore another output, not a second pipeline, and what a
//!   receiver hears is what the host hears.
//! * **Joining** opens a local output and gives the room its producer, so
//!   audio off the network goes through the same channel mapping, resampling
//!   and drift correction as audio from a local capture.
//!
//! Hosting and joining are kept apart on purpose. A machine that hosts is
//! already playing that audio locally; joining its own room would play it
//! twice, slightly out of step.

use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Mutex;
use std::time::Duration;

use multiout_engine::input::Microphone;
use multiout_engine::{Engine, Playback, Tap};
use multiout_net::crypto::RoomKey;
use multiout_net::host::{Room, RoomConfig};
use multiout_net::{Discovery, protocol, receiver};
use serde::{Deserialize, Serialize};
use tauri::Manager;

/// How much captured audio a room may fall behind by before the oldest is
/// dropped.
///
/// A room that stalls — a receiver gone, a thread starved — must not be able
/// to push back into the capture callback. Half a second is far more than a
/// working network needs, and far less than anybody would tolerate hearing.
const TAP_BUFFER_MS: u32 = 500;

/// Audio kept ahead of the local speaker when playing a room.
///
/// Small on purpose: riding out network jitter is the jitter buffer's job, and
/// stacking a second cushion on top of it would only add delay.
const PLAYBACK_BUFFER_MS: u32 = 40;

/// How much microphone audio to hold before the mixer takes it.
///
/// Enough to ride out the gap between capture callbacks, and no more: a voice
/// held longer is a voice heard later, and the mixer drops anything older
/// rather than letting a delay build up.
const MIC_BUFFER_MS: u32 = 60;

/// How long a remote join keeps at it before giving up.
///
/// Reaching a room across the internet means registering with the rendezvous
/// server, waiting for the host to be told, punching, and possibly falling
/// back to the relay. Each step has its own timeouts; fifteen seconds covers
/// the slow path without leaving somebody staring at a button that appears to
/// have done nothing.
const REMOTE_JOIN_PATIENCE: Duration = Duration::from_secs(15);

/// Everything the Network Rooms page needs, in one reading.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoomsState {
    /// Whether this machine can host: only while the engine is running, since
    /// a room sends what the engine captures.
    pub can_host: bool,
    pub hosting: Option<HostView>,
    pub listening: Option<ListenView>,
    pub discovered: Vec<FoundView>,
    /// Capture devices on this machine, so the page can offer them without a
    /// command of its own.
    pub microphones: Vec<MicView>,
    /// Set when discovery could not start, so the page can say why the list is
    /// empty rather than looking broken.
    pub discovery_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostView {
    pub room: String,
    /// Shown so it can be passed on. This is the only place it is ever
    /// displayed, and it is never broadcast or logged.
    pub key: String,
    pub port: u16,
    pub sample_rate: u32,
    pub channels: u16,
    pub receivers: Vec<ReceiverView>,
    pub packets_sent: u64,
    pub bytes_sent: u64,
    /// Kilobits per second on the wire right now, for the whole room.
    ///
    /// What it is costing at this moment rather than what it has averaged
    /// since it opened. A room that played for an hour and has been paused for
    /// the last ten minutes is not costing an hour's average, and the figure
    /// somebody wants when they are wondering whether this fits down their
    /// upload is the one for now.
    pub kbps: u64,
    /// The one string to pass to somebody joining: the key, and — once the
    /// room is open to the internet — where to be introduced.
    pub invite: String,
    /// Where the room stands with the wider internet, so the page can show
    /// the punching-through story rather than a button that just sits there.
    pub remote: RemoteView,
    /// The microphone going out with the audio, if one was chosen.
    pub mic: MicState,
}

/// The room's reach beyond the LAN, in terms the page can print.
///
/// Addresses come through as text: the page only ever shows them to somebody,
/// and a `SocketAddr` would be parsed back out of JSON for no reason.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteView {
    pub enabled: bool,
    /// `off`, `registering`, `waiting`, `punching`, `connected` — whatever
    /// the room reports, passed through untranslated so the page and the
    /// backend can never disagree about what a state is called.
    pub state: String,
    /// What this machine looks like from outside, once the server has said.
    pub public: Option<String>,
    /// True once a direct path has been given up on and the server is
    /// carrying the audio.
    pub relaying: bool,
    pub peer: Option<String>,
}

impl RemoteView {
    fn off() -> Self {
        Self {
            enabled: false,
            state: "off".into(),
            public: None,
            relaying: false,
            peer: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReceiverView {
    pub id: u64,
    pub name: String,
    pub address: String,
    pub connected_secs: u64,
    pub silent_secs: u64,
    pub buffered_ms: u32,
    pub lost: u64,
    pub late: u64,
    pub underruns: u64,
    /// One word for the state of this receiver, so the page does not have to
    /// work it out from four numbers.
    pub health: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListenView {
    pub room: String,
    pub host: String,
    /// `connecting`, `playing`, `reconnecting` or `stopped`.
    pub state: String,
    /// Why, when the state is one that has a reason.
    pub detail: String,
    pub device: String,
    pub sample_rate: u32,
    pub rate_converted: bool,
    pub buffered_ms: u32,
    pub lost: u64,
    pub late: u64,
    pub underruns: u64,
    pub reconnects: u64,
    pub packets: u64,
    pub gain: f32,
    pub muted: bool,
    /// True when the room was joined through a rendezvous server rather than
    /// found on the LAN, so the page can say which kind of connection it is.
    pub remote: bool,
}

/// A capture device, as the page lists it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MicView {
    pub name: String,
    pub is_default: bool,
}

/// The microphone mixed into a hosted room, if any.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MicState {
    /// `None` when nothing is being mixed in — the room carries only what the
    /// machine is playing.
    pub device: Option<String>,
    /// Loudest sample of the last block, 0.0..=1.0, so somebody can see the
    /// microphone is live before they speak into it.
    pub level: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FoundView {
    pub room: String,
    pub address: String,
    pub sample_rate: u32,
    pub channels: u8,
    pub receivers: u32,
}

/// The host half: a room, and the tap feeding it.
///
/// The tap is kept only so that it lives exactly as long as the room. Dropping
/// it unhooks the room from the capture fan-out.
struct Hosting {
    room: Room,
    /// Kept so that it lives exactly as long as the room, and replaced when
    /// the engine restarts. Dropping it unhooks the room from the fan-out.
    tap: Tap,
    /// Kept so the page can show it: somebody has to be able to read the key
    /// out to the person joining.
    key: RoomKey,
    /// Sums the capture and the microphone into the one stream a room can be
    /// fed from.
    mixer: crate::mixer::Mixer,
    /// The open microphone, kept alive for exactly as long as it is being
    /// mixed in. Dropping it releases the device.
    mic: Option<Microphone>,
    /// The rendezvous this room was opened to, as it was typed. Kept so the
    /// invite can name it — the room itself only knows the address it
    /// resolved to, which is not what anybody should be asked to pass on.
    server: Option<String>,
}

/// The receiving half: the room being listened to, and the speaker playing it.
struct Listening {
    listener: receiver::Listener,
    playback: Playback,
    /// Remembered because the listener does not say: once joined, LAN and
    /// internet rooms look identical from in here.
    remote: bool,
}

#[derive(Default)]
pub struct Rooms {
    hosting: Mutex<Option<Hosting>>,
    listening: Mutex<Option<Listening>>,
    discovery: Mutex<Option<Discovery>>,
    discovery_error: Mutex<Option<String>>,
}

impl Rooms {
    /// Start listening for rooms on the network. Safe to call repeatedly.
    pub fn watch(&self) {
        let mut slot = self.discovery.lock().unwrap();
        if slot.is_some() {
            return;
        }
        match Discovery::start() {
            Ok(d) => {
                *slot = Some(d);
                *self.discovery_error.lock().unwrap() = None;
            }
            Err(e) => *self.discovery_error.lock().unwrap() = Some(format!("{e:#}")),
        }
    }

    /* ------------------------------------------------------------ host -- */

    /// Open a room carrying whatever the engine is currently mirroring.
    /// Open a room, and say which key it ended up with.
    ///
    /// The key is handed back rather than merely used, because it is the thing
    /// worth keeping: an invite is something you give people, and one that
    /// stopped working every time the room was closed would be no use to
    /// anybody. The caller writes it down.
    pub fn host(
        &self,
        engine: &Engine,
        room: &str,
        key: &str,
        port: u16,
    ) -> Result<String, String> {
        let mut slot = self.hosting.lock().unwrap();
        if slot.is_some() {
            return Err("a room is already open".into());
        }
        if self.listening.lock().unwrap().is_some() {
            // Hosting while joined would mean playing the remote room and
            // sending our own capture at once — a feedback loop waiting to
            // happen, and impossible to reason about when it goes wrong.
            return Err("leave the room you have joined before hosting one".into());
        }

        let mut tap = engine
            .add_tap(TAP_BUFFER_MS)
            .map_err(|e| format!("{e:#}"))?;
        let captured = tap
            .take_audio()
            .ok_or("the engine handed back a tap with no audio")?;

        // Everything the room sends goes through the mixer, whether or not a
        // microphone is ever switched on: a room that had to be reopened to
        // start talking would be a room nobody talks in.
        let (mixer, audio) =
            crate::mixer::Mixer::start(captured, tap.sample_rate, tap.channels, TAP_BUFFER_MS);

        // Nothing remembered means make one, which is what happens exactly
        // once per machine: a key nobody chose is a key nobody can guess, and
        // from then on it is the one the room keeps.
        let key = if key.trim().is_empty() {
            RoomKey::generate()?
        } else {
            RoomKey::parse(key)?
        };
        let text = key.to_text();

        let cfg = RoomConfig {
            room: display_name(room),
            key: key.clone(),
            control_port: port,
            sample_rate: tap.sample_rate,
            channels: tap.channels,
            frames_per_packet: protocol::FRAMES_PER_PACKET,
            advertise: true,
        };

        let opened = Room::open(cfg, audio).map_err(|e| format!("{e:#}"))?;
        *slot = Some(Hosting {
            room: opened,
            tap,
            mixer,
            mic: None,
            key,
            server: None,
        });
        Ok(text)
    }

    /// Point a hosted room at the engine that is running now.
    ///
    /// Stopping the engine — which is what changing the buffer does — kills
    /// the tap the room was opened with, and a room holding a dead tap sends
    /// silence for the rest of its life. Rather than close the room out from
    /// under everybody listening, it is handed the new engine's tap: the
    /// listeners hear a pause and then the music, which is the truth of what
    /// happened. Does nothing when no room is open.
    pub fn retap(&self, engine: &Engine) -> Result<(), String> {
        let mut slot = self.hosting.lock().unwrap();
        let Some(hosting) = slot.as_mut() else {
            return Ok(());
        };
        let mut tap = engine
            .add_tap(TAP_BUFFER_MS)
            .map_err(|e| format!("{e:#}"))?;
        let audio = tap
            .take_audio()
            .ok_or("the engine handed back a tap with no audio")?;
        // The mixer sits between the engine and the room, so it is the mixer
        // that has to follow the restart; the room's own source never changes.
        hosting.mixer.replace_system(audio);
        // The old tap is dropped only now: holding it until the new one is
        // accepted means a failure leaves the room exactly as it was.
        hosting.tap = tap;
        Ok(())
    }

    /// Mix a microphone into the room, or stop mixing one.
    ///
    /// Opened at the room's own rate and channel count, so what arrives at the
    /// far end needs no second conversion — and so a mono headset is heard in
    /// both ears rather than only the left.
    pub fn set_microphone(&self, device: Option<&str>) -> Result<(), String> {
        let mut slot = self.hosting.lock().unwrap();
        let Some(hosting) = slot.as_mut() else {
            return Err("open a room first".into());
        };

        let Some(name) = device else {
            hosting.mixer.set_microphone(None);
            hosting.mic = None;
            return Ok(());
        };

        let status = hosting.room.status();
        let (mic, audio) = Microphone::open(
            Some(name),
            status.sample_rate,
            status.channels,
            MIC_BUFFER_MS,
        )
        .map_err(|e| format!("{e:#}"))?;
        hosting.mixer.set_microphone(Some(audio));
        // Held only now: the old microphone is released once the new one is
        // being mixed, so switching devices never leaves the room silent.
        hosting.mic = Some(mic);
        Ok(())
    }

    pub fn stop_hosting(&self) {
        // Dropping the room stops its threads; dropping the tap unhooks it
        // from the capture.
        *self.hosting.lock().unwrap() = None;
    }

    pub fn remove_receiver(&self, id: u64) -> Result<(), String> {
        match self.hosting.lock().unwrap().as_ref() {
            Some(h) if h.room.remove(id) => Ok(()),
            Some(_) => Err("that receiver has already gone".into()),
            None => Err("no room is open".into()),
        }
    }

    /// Register the hosted room with a rendezvous server, so machines beyond
    /// this network can find and join it.
    pub fn open_remote(&self, server: &str) -> Result<(), String> {
        let addr = rendezvous_addr(server)?;
        match self.hosting.lock().unwrap().as_mut() {
            Some(h) => {
                h.room.open_remote(addr).map_err(|e| format!("{e:#}"))?;
                h.server = Some(server.trim().to_string());
                Ok(())
            }
            None => Err("host a room first".into()),
        }
    }

    pub fn close_remote(&self) -> Result<(), String> {
        match self.hosting.lock().unwrap().as_mut() {
            Some(h) => {
                h.room.close_remote();
                h.server = None;
                Ok(())
            }
            None => Err("no room is open".into()),
        }
    }

    /* ------------------------------------------------------------ join -- */

    /// Join a room and play it on `device`.
    /// Join whatever an invite turns out to describe.
    ///
    /// One box on the page, because a server address and a room key are two
    /// things nobody should have to keep together — and the person joining
    /// has no way to tell which of them they are missing when it goes wrong.
    /// `picked` is the address of a room chosen from the discovered list, used
    /// only when the invite is a bare key; `saved` is the rendezvous server
    /// this machine already knows, used when there is nothing else to go on.
    pub fn join_invite(
        &self,
        invite: &str,
        picked: &str,
        saved: &str,
        name: &str,
        device: &str,
    ) -> Result<(), String> {
        let parsed = multiout_net::invite::parse(invite)?;
        let key = parsed.key.to_text();
        match parsed.target {
            multiout_net::invite::Target::Server(server) => {
                self.join_remote(&server, &key, name, device)
            }
            multiout_net::invite::Target::Address(address) => {
                self.join(&address, &key, name, device)
            }
            // A key on its own says who may join, never where. The room the
            // user clicked is the likeliest answer, then the server they have
            // used before; failing both, say plainly what is missing rather
            // than guessing at an address and timing out against it.
            multiout_net::invite::Target::Unspecified => {
                if !picked.trim().is_empty() {
                    self.join(picked.trim(), &key, name, device)
                } else if !saved.trim().is_empty() {
                    self.join_remote(saved.trim(), &key, name, device)
                } else {
                    Err("that is the room key on its own. Paste the whole invite — \
                         the part after the @ is what says where the room is."
                        .into())
                }
            }
        }
    }

    pub fn join(&self, address: &str, key: &str, name: &str, device: &str) -> Result<(), String> {
        let mut slot = self.listening.lock().unwrap();
        if slot.is_some() {
            return Err("already listening to a room".into());
        }
        if self.hosting.lock().unwrap().is_some() {
            return Err("close the room you are hosting before joining one".into());
        }

        // The format is only known once the host has answered, and the output
        // cannot be opened until the format is known — so join first with a
        // throwaway buffer, learn the format, then open the speaker and join
        // for real. The first attempt is also what surfaces a wrong code
        // immediately rather than after a device has been opened.
        let key = RoomKey::parse(key)?;
        let (probe_prod, _probe_cons) = {
            use ringbuf::traits::Split;
            ringbuf::HeapRb::<f32>::new(1024).split()
        };
        let (probe, joined) =
            receiver::join(address, &key, name, probe_prod).map_err(|e| format!("{e:#}"))?;
        drop(probe);

        let (playback, prod) = Playback::open(
            device,
            joined.sample_rate,
            joined.channels,
            PLAYBACK_BUFFER_MS,
        )
        .map_err(|e| format!("{e:#}"))?;

        let (listener, _) =
            receiver::join(address, &key, name, prod).map_err(|e| format!("{e:#}"))?;

        *slot = Some(Listening {
            listener,
            playback,
            remote: false,
        });
        Ok(())
    }

    /// Join a room through a rendezvous server and play it on `device`.
    ///
    /// The same two-step dance as [`Rooms::join`], for the same reason: the
    /// format is only known once the host has answered, and the output cannot
    /// be opened until the format is known. The probe join costs a second
    /// punch, but a wrong code still surfaces before any device is touched.
    pub fn join_remote(
        &self,
        server: &str,
        key: &str,
        name: &str,
        device: &str,
    ) -> Result<(), String> {
        let mut slot = self.listening.lock().unwrap();
        if slot.is_some() {
            return Err("already listening to a room".into());
        }
        if self.hosting.lock().unwrap().is_some() {
            return Err("close the room you are hosting before joining one".into());
        }

        let server = rendezvous_addr(server)?;
        let key = RoomKey::parse(key)?;
        let (probe_prod, _probe_cons) = {
            use ringbuf::traits::Split;
            ringbuf::HeapRb::<f32>::new(1024).split()
        };
        let (probe, joined) =
            receiver::join_remote(server, &key, name, probe_prod, REMOTE_JOIN_PATIENCE)
                .map_err(|e| format!("{e:#}"))?;
        drop(probe);

        let (playback, prod) = Playback::open(
            device,
            joined.sample_rate,
            joined.channels,
            PLAYBACK_BUFFER_MS,
        )
        .map_err(|e| format!("{e:#}"))?;

        let (listener, _) = receiver::join_remote(server, &key, name, prod, REMOTE_JOIN_PATIENCE)
            .map_err(|e| format!("{e:#}"))?;

        *slot = Some(Listening {
            listener,
            playback,
            remote: true,
        });
        Ok(())
    }

    /// Tell the speaker how much audio is still queued behind it.
    ///
    /// The drift correction steers the playback ring towards a target fill,
    /// which is the whole queue for a local device. A room has a jitter buffer
    /// in front of it, and audio waiting *there* is invisible to the
    /// correction — so a clock difference of a fraction of a percent piles up
    /// in the jitter buffer instead of being corrected away, until it reaches
    /// the cap and packets start being discarded. That discard is what a
    /// listener hears as crackle, and it was the fault behind a real report of
    /// "distorted" audio sitting at 385 ms of a 400 ms buffer.
    ///
    /// Reporting the depth closes the loop: the correction then steers on the
    /// whole queue, and the difference is absorbed by resampling nobody can
    /// hear. Cheap enough to call twenty times a second, which is far faster
    /// than any clock can drift.
    pub fn report_depth(&self) {
        if let Some(listening) = self.listening.lock().unwrap().as_ref() {
            listening
                .playback
                .set_extra_buffered(listening.listener.buffered_frames());
        }
    }

    pub fn stop_listening(&self) {
        *self.listening.lock().unwrap() = None;
    }

    pub fn set_listen_volume(&self, gain: Option<f32>, muted: Option<bool>) -> Result<(), String> {
        let slot = self.listening.lock().unwrap();
        let listening = slot.as_ref().ok_or("not listening to a room")?;
        if let Some(g) = gain {
            listening.playback.set_gain(g);
        }
        if let Some(m) = muted {
            listening.playback.set_muted(m);
        }
        Ok(())
    }

    /* ---------------------------------------------------------- status -- */

    /// Whether this machine is in a room at all, either end of it.
    ///
    /// Deliberately cheaper than [`Rooms::state`]: it is what the floating
    /// panel asks to decide whether it should be on screen, and answering
    /// that should not mean building a status report, reading a room's
    /// counters and formatting an invite.
    pub fn live(&self) -> bool {
        // One lock at a time. Joining takes the listening side before it looks
        // at the hosting side, so a reader holding both in the other order is
        // how two threads end up waiting for each other.
        let hosting = self.hosting.lock().unwrap().is_some();
        hosting || self.listening.lock().unwrap().is_some()
    }

    pub fn state(&self, engine_running: bool) -> RoomsState {
        let hosting = self.hosting.lock().unwrap().as_ref().map(|h| {
            let status = h.room.status();
            let remote = h.room.remote();
            HostView {
                room: status.room,
                key: h.key.to_text(),
                port: status.control_port,
                sample_rate: status.sample_rate,
                channels: status.channels,
                receivers: status.receivers.iter().map(receiver_view).collect(),
                packets_sent: status.packets_sent,
                bytes_sent: status.bytes_sent,
                kbps: status.bits_per_second / 1000,
                // The one string to hand somebody. It carries the server only
                // once there is a path through it: an invite naming a
                // rendezvous nobody has opened yet would be an invitation to
                // wait for nothing.
                invite: multiout_net::invite::to_text(
                    &h.key,
                    if remote.enabled {
                        h.server.as_deref()
                    } else {
                        None
                    },
                ),
                mic: MicState {
                    device: h.mic.as_ref().map(|m| m.info().device),
                    level: h.mixer.mic_level(),
                },
                remote: if remote.enabled {
                    RemoteView {
                        enabled: true,
                        state: remote.state,
                        public: remote.public.map(|a| a.to_string()),
                        relaying: remote.relaying,
                        peer: remote.peer,
                    }
                } else {
                    RemoteView::off()
                },
            }
        });

        let listening = self.listening.lock().unwrap().as_ref().map(|l| {
            let s = l.listener.status();
            // The host shows underruns as reported by the receiver, so keep
            // the receiver's idea of them current.
            l.listener.note_underruns(l.playback.underruns());
            let (state, detail) = match &s.state {
                receiver::Connection::Connecting => ("connecting", String::new()),
                receiver::Connection::Playing => ("playing", String::new()),
                receiver::Connection::Reconnecting(why) => ("reconnecting", why.clone()),
                receiver::Connection::Stopped(why) => ("stopped", why.clone()),
            };
            let info = l.playback.info();
            ListenView {
                room: s.room,
                host: s.host,
                state: state.into(),
                detail,
                device: info.device.clone(),
                sample_rate: info.sample_rate,
                rate_converted: info.rate_converted,
                buffered_ms: s.buffered_ms,
                lost: s.lost,
                late: s.late,
                underruns: l.playback.underruns(),
                reconnects: s.reconnects,
                packets: s.packets,
                gain: l.playback.gain(),
                muted: l.playback.muted(),
                remote: l.remote,
            }
        });

        let discovered = self
            .discovery
            .lock()
            .unwrap()
            .as_ref()
            .map(|d| {
                d.rooms()
                    .into_iter()
                    .map(|f| FoundView {
                        room: f.room,
                        address: f.address,
                        sample_rate: f.sample_rate,
                        channels: f.channels,
                        receivers: f.receivers,
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Enumerating capture devices is a WASAPI walk, so it is done here
        // with the rest of the page's state rather than on its own timer: the
        // list changes when somebody plugs a headset in, not between frames.
        let microphones = multiout_engine::input::input_devices()
            .map(|list| {
                list.into_iter()
                    .map(|d| MicView {
                        name: d.name,
                        is_default: d.is_default,
                    })
                    .collect()
            })
            .unwrap_or_default();

        RoomsState {
            can_host: engine_running,
            hosting,
            listening,
            discovered,
            microphones,
            discovery_error: self.discovery_error.lock().unwrap().clone(),
        }
    }
}

/// Turn four numbers into the word somebody actually wants to read.
///
/// The order matters: silence beats everything, because a receiver that has
/// stopped talking is not going to report the loss that follows.
fn receiver_view(r: &multiout_net::host::ReceiverStatus) -> ReceiverView {
    let health = if r.silent_secs > 5 {
        "silent"
    } else if r.report.underruns > 0 && r.report.buffered_ms < 20 {
        "struggling"
    } else if r.report.lost > 0 || r.report.late > 0 {
        "lossy"
    } else if r.report.buffered_ms == 0 {
        "starting"
    } else {
        "good"
    };

    ReceiverView {
        id: r.id,
        name: r.name.clone(),
        address: r.address.clone(),
        connected_secs: r.connected_secs,
        silent_secs: r.silent_secs,
        buffered_ms: r.report.buffered_ms,
        lost: r.report.lost,
        late: r.report.late,
        underruns: r.report.underruns,
        health: health.into(),
    }
}

fn display_name(room: &str) -> String {
    let trimmed = room.trim();
    if trimmed.is_empty() {
        "Audio MultiOut".to_string()
    } else {
        trimmed.chars().take(48).collect()
    }
}

/// Turn what somebody typed into the box into a rendezvous server address.
///
/// The port is optional on purpose: "rooms.example.org" is what gets passed
/// around, and making everybody remember the port would only manufacture
/// support questions. A name is resolved here, once, so a server that does
/// not exist fails with a message rather than a punch that never lands.
fn rendezvous_addr(server: &str) -> Result<SocketAddr, String> {
    let typed = server.trim();
    if typed.is_empty() {
        // Short, because it goes in a one-line banner. What a rendezvous
        // server is for belongs on the page next to the box, where it can be
        // read before the button is pressed rather than after.
        return Err("The rendezvous server box is empty.".into());
    }
    let first = |s: &str| s.to_socket_addrs().ok().and_then(|mut a| a.next());
    first(typed)
        .or_else(|| {
            first(&format!(
                "{typed}:{}",
                multiout_net::rendezvous::DEFAULT_PORT
            ))
        })
        .ok_or_else(|| format!("cannot make sense of \"{typed}\" as a server address"))
}

/* ---------------------------------------------------------- commands ----- */
//
// The LAN commands live in lib.rs with the rest of the app's surface; the
// internet ones live here because everything they touch does. Each is a thin
// translation to the methods above, plus the activity note the others leave.

#[tauri::command]
pub fn open_room_remote(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    server: String,
) -> Result<(), String> {
    state.rooms.open_remote(&server)?;
    app.state::<crate::appinfo::AppInfo>()
        .record("audio", "opened the room to the internet");
    Ok(())
}

#[tauri::command]
pub fn close_room_remote(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
) -> Result<(), String> {
    state.rooms.close_remote()?;
    app.state::<crate::appinfo::AppInfo>()
        .record("audio", "closed the room to the internet");
    Ok(())
}

/// Join a room across the internet and play it on one of this machine's
/// outputs.
#[tauri::command]
pub fn join_room_remote(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    server: String,
    key: String,
    name: String,
    device: String,
) -> Result<(), String> {
    state.rooms.join_remote(&server, &key, &name, &device)?;
    app.state::<crate::appinfo::AppInfo>()
        .record("audio", format!("joined a room via {server}"));
    Ok(())
}

/// Choose which microphone goes out with the room, or `null` for none.
#[tauri::command]
pub fn set_room_mic(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    device: Option<String>,
) -> Result<(), String> {
    state.rooms.set_microphone(device.as_deref())?;
    app.state::<crate::appinfo::AppInfo>().record(
        "audio",
        match device {
            Some(name) => format!("talking into the room through {name}"),
            None => "microphone off".to_string(),
        },
    );
    Ok(())
}

/// Join from one pasted string, whatever it turns out to be.
///
/// The page has one box and one button; everything about where the room is
/// and how to reach it comes out of what was pasted into it.
#[tauri::command]
pub fn join_room_invite(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    invite: String,
    picked: String,
    name: String,
    device: String,
) -> Result<(), String> {
    let saved = state.settings.lock().unwrap().rendezvous_server.clone();
    state
        .rooms
        .join_invite(&invite, &picked, &saved, &name, &device)?;
    app.state::<crate::appinfo::AppInfo>()
        .record("audio", "joined a room from an invite");
    Ok(())
}

/// Remember the rendezvous server, so it is filled in next time on both the
/// hosting and joining sides.
#[tauri::command]
pub fn set_rendezvous_server(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::AppState>,
    server: String,
) -> Result<(), String> {
    let mut s = state.settings.lock().unwrap();
    s.rendezvous_server = server.trim().to_string();
    crate::settings::save(&app, &s)
}
