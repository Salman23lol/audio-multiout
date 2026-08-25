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

use std::sync::Mutex;
use std::time::Instant;

use multiout_engine::{Engine, Playback, Tap};
use multiout_net::crypto::RoomKey;
use multiout_net::host::{Room, RoomConfig};
use multiout_net::{Discovery, protocol, receiver};
use serde::{Deserialize, Serialize};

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

/// Everything the Network Rooms page needs, in one reading.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoomsState {
    /// Whether this machine can host: only while the engine is running, since
    /// a room sends what the engine captures.
    pub can_host: bool,
    pub hosting: Option<HostView>,
    pub listening: Option<ListenView>,
    pub discovered: Vec<FoundView>,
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
    /// Kilobits per second on the wire, for the whole room.
    pub kbps: u64,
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
    #[allow(dead_code)]
    tap: Tap,
    /// Kept so the page can show it: somebody has to be able to read the key
    /// out to the person joining.
    key: RoomKey,
    opened: Instant,
}

/// The receiving half: the room being listened to, and the speaker playing it.
struct Listening {
    listener: receiver::Listener,
    playback: Playback,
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
    pub fn host(&self, engine: &Engine, room: &str, key: &str, port: u16) -> Result<(), String> {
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
        let audio = tap
            .take_audio()
            .ok_or("the engine handed back a tap with no audio")?;

        // An empty box means "make me one", which is what almost everybody
        // wants: a key nobody chose is a key nobody can guess.
        let key = if key.trim().is_empty() {
            RoomKey::generate()?
        } else {
            RoomKey::parse(key)?
        };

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
            key,
            opened: Instant::now(),
        });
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

    /* ------------------------------------------------------------ join -- */

    /// Join a room and play it on `device`.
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

        *slot = Some(Listening { listener, playback });
        Ok(())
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

    pub fn state(&self, engine_running: bool) -> RoomsState {
        let hosting = self.hosting.lock().unwrap().as_ref().map(|h| {
            let status = h.room.status();
            let secs = h.opened.elapsed().as_secs().max(1);
            HostView {
                room: status.room,
                key: h.key.to_text(),
                port: status.control_port,
                sample_rate: status.sample_rate,
                channels: status.channels,
                receivers: status.receivers.iter().map(receiver_view).collect(),
                packets_sent: status.packets_sent,
                bytes_sent: status.bytes_sent,
                kbps: status.bytes_sent * 8 / 1000 / secs,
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

        RoomsState {
            can_host: engine_running,
            hosting,
            listening,
            discovered,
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
