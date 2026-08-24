//! What goes over the wire.
//!
//! Two channels carry a room, because they want opposite things:
//!
//! * **Audio** goes over UDP as a hand-rolled binary packet. It is the hot
//!   path — one packet every few milliseconds, for the life of the room — so it
//!   is a fixed-size header and raw samples, with no allocation to encode and
//!   no parsing beyond reading integers out of a slice. Late audio is worse
//!   than no audio, which is exactly what UDP is for.
//! * **Control** goes over TCP as JSON. Joining, leaving and reporting happen
//!   a handful of times per room, so readability and being able to add a field
//!   later are worth far more than the bytes.
//!
//! Every packet arriving from the network is untrusted. Nothing here indexes
//! or allocates based on a length field before checking it against the bytes
//! actually received, and `frames` is bounded, so a hostile or corrupt packet
//! costs a rejection rather than a panic or a huge allocation.

use serde::{Deserialize, Serialize};

/// Marks our packets and separates them from anything else on the port.
pub const MAGIC: [u8; 4] = *b"MOA1";

/// Bumped when the layout below changes in a way older builds cannot read.
pub const VERSION: u8 = 1;

/// Bytes before the samples start.
pub const HEADER_LEN: usize = 36;

/// Frames in one packet: 5 ms at 48 kHz.
///
/// Stereo 16-bit gives 960 bytes of payload, so a packet is 996 bytes and
/// stays well inside a 1500-byte MTU. Fragmenting audio across IP datagrams
/// would mean losing a whole packet whenever either half went missing.
pub const FRAMES_PER_PACKET: usize = 240;

/// The largest packet we will ever construct or accept, so a receiver can use
/// one fixed buffer and never trust a length field.
pub const MAX_PACKET: usize = HEADER_LEN + MAX_FRAMES * MAX_CHANNELS * 2;

/// Bounds on a packet's own claims. A corrupt or hostile header can say
/// anything; these are what we will act on.
pub const MAX_FRAMES: usize = 1024;
pub const MAX_CHANNELS: usize = 8;
pub const MIN_SAMPLE_RATE: u32 = 8_000;
pub const MAX_SAMPLE_RATE: u32 = 384_000;

/// How samples are carried.
///
/// The engine works in `f32`, but the wire uses 16-bit: it halves the
/// bandwidth for a difference nobody can hear under a jitter buffer, and a
/// stereo 48 kHz room fits in about 1.6 Mbit/s including headers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    PcmS16Le,
}

impl Format {
    pub fn code(self) -> u8 {
        match self {
            Format::PcmS16Le => 0,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Format::PcmS16Le),
            _ => None,
        }
    }

    pub fn bytes_per_sample(self) -> usize {
        match self {
            Format::PcmS16Le => 2,
        }
    }
}

/// One packet's header, as read off the wire.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct AudioHeader {
    pub format: Format,
    pub channels: u8,
    pub sample_rate: u32,
    /// Issued by the host when a receiver joins. A receiver ignores audio
    /// carrying any other session, so a stray or spoofed sender on the same
    /// port cannot inject sound into somebody's headphones.
    pub session: u64,
    /// Increments by one per packet sent, per session. Gaps are loss, repeats
    /// are duplicates, and going backwards is reordering.
    pub seq: u32,
    /// Host clock in microseconds since the room opened. Used to measure
    /// drift, never to decide playback order — that is `seq`'s job.
    pub stamp_us: u64,
    pub frames: u16,
}

/// Why a packet was thrown away. Kept specific: "malformed" tells an operator
/// nothing, while "this build speaks version 1 and that said 2" does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PacketError {
    TooShort,
    BadMagic,
    Version(u8),
    UnknownFormat(u8),
    Channels(u8),
    SampleRate(u32),
    Frames(u16),
    /// The header promised more samples than actually arrived.
    Truncated {
        want: usize,
        got: usize,
    },
}

impl std::fmt::Display for PacketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooShort => write!(f, "shorter than a header"),
            Self::BadMagic => write!(f, "not one of ours"),
            Self::Version(v) => write!(f, "protocol version {v}, this build speaks {VERSION}"),
            Self::UnknownFormat(c) => write!(f, "unknown sample format {c}"),
            Self::Channels(c) => write!(f, "{c} channels, out of range"),
            Self::SampleRate(r) => write!(f, "{r} Hz, out of range"),
            Self::Frames(n) => write!(f, "{n} frames, out of range"),
            Self::Truncated { want, got } => {
                write!(f, "header promised {want} sample bytes, {got} arrived")
            }
        }
    }
}

impl std::error::Error for PacketError {}

/// Write a packet into `out`, returning how many bytes it occupies.
///
/// Takes a caller-owned buffer so the send path never allocates.
pub fn encode(out: &mut [u8], header: &AudioHeader, samples: &[f32]) -> usize {
    let channels = header.channels as usize;
    let frames = header.frames as usize;
    let wanted = frames * channels;
    debug_assert!(
        samples.len() >= wanted,
        "fewer samples than the header claims"
    );
    let len = HEADER_LEN + wanted * header.format.bytes_per_sample();
    assert!(out.len() >= len, "encode buffer too small");

    out[0..4].copy_from_slice(&MAGIC);
    out[4] = VERSION;
    out[5] = 1; // kind: audio
    out[6] = header.format.code();
    out[7] = header.channels;
    out[8..12].copy_from_slice(&header.sample_rate.to_le_bytes());
    out[12..20].copy_from_slice(&header.session.to_le_bytes());
    out[20..24].copy_from_slice(&header.seq.to_le_bytes());
    out[24..32].copy_from_slice(&header.stamp_us.to_le_bytes());
    out[32..34].copy_from_slice(&header.frames.to_le_bytes());
    out[34..36].copy_from_slice(&[0, 0]);

    let mut at = HEADER_LEN;
    for s in &samples[..wanted] {
        // Clamp before converting: the engine can hand us slightly over-full
        // scale, and wrapping that would turn a loud moment into a click.
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        out[at..at + 2].copy_from_slice(&v.to_le_bytes());
        at += 2;
    }
    len
}

/// Read a packet's header, checking every claim it makes against the bytes
/// that actually arrived.
pub fn decode_header(buf: &[u8]) -> Result<AudioHeader, PacketError> {
    if buf.len() < HEADER_LEN {
        return Err(PacketError::TooShort);
    }
    if buf[0..4] != MAGIC {
        return Err(PacketError::BadMagic);
    }
    if buf[4] != VERSION {
        return Err(PacketError::Version(buf[4]));
    }
    let format = Format::from_code(buf[6]).ok_or(PacketError::UnknownFormat(buf[6]))?;
    let channels = buf[7];
    if channels == 0 || channels as usize > MAX_CHANNELS {
        return Err(PacketError::Channels(channels));
    }
    let sample_rate = u32::from_le_bytes(buf[8..12].try_into().unwrap());
    if !(MIN_SAMPLE_RATE..=MAX_SAMPLE_RATE).contains(&sample_rate) {
        return Err(PacketError::SampleRate(sample_rate));
    }
    let frames = u16::from_le_bytes(buf[32..34].try_into().unwrap());
    if frames == 0 || frames as usize > MAX_FRAMES {
        return Err(PacketError::Frames(frames));
    }

    let want = frames as usize * channels as usize * format.bytes_per_sample();
    let got = buf.len() - HEADER_LEN;
    if got < want {
        return Err(PacketError::Truncated { want, got });
    }

    Ok(AudioHeader {
        format,
        channels,
        sample_rate,
        session: u64::from_le_bytes(buf[12..20].try_into().unwrap()),
        seq: u32::from_le_bytes(buf[20..24].try_into().unwrap()),
        stamp_us: u64::from_le_bytes(buf[24..32].try_into().unwrap()),
        frames,
    })
}

/// Expand a validated packet's samples into `out`, returning how many were
/// written. `decode_header` must have accepted `buf` first.
pub fn decode_samples(buf: &[u8], header: &AudioHeader, out: &mut Vec<f32>) -> usize {
    let count = header.frames as usize * header.channels as usize;
    out.clear();
    out.reserve(count);
    let mut at = HEADER_LEN;
    for _ in 0..count {
        let v = i16::from_le_bytes([buf[at], buf[at + 1]]);
        out.push(v as f32 / i16::MAX as f32);
        at += 2;
    }
    count
}

/* ------------------------------------------------------------- control -- */

/// What a receiver asks the host, over TCP.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    /// Say hello and ask to be sent audio.
    Join {
        /// The room's code. Wrong code, no room — this is the only thing
        /// standing between a room and anyone else on the network.
        code: String,
        /// Shown in the host's receiver list.
        name: String,
        /// UDP port the receiver is listening on for audio.
        audio_port: u16,
        protocol: u8,
    },
    /// Still here, and here is how it is going.
    Report(ReceiverReport),
    Leave,
}

/// What the host answers.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Joined {
        session: u64,
        sample_rate: u32,
        channels: u8,
        /// Frames per packet, so a receiver can size its buffers once.
        frames_per_packet: u16,
        room: String,
    },
    /// Refused, and why. A receiver shows this rather than retrying blindly.
    Refused { reason: String },
    /// Acknowledges a report; carries nothing yet, but gives the receiver a
    /// liveness signal without a separate ping.
    Ack,
    /// The host is closing, or has removed this receiver.
    Closed { reason: String },
}

/// How a receiver says it is doing, so the host can show it.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ReceiverReport {
    /// Audio held in the jitter buffer, in milliseconds.
    pub buffered_ms: u32,
    /// Packets that never arrived.
    pub lost: u64,
    /// Packets that arrived after their slot had already played.
    pub late: u64,
    /// Times the output ran out of audio.
    pub underruns: u64,
}

/// What a host puts on the wire to announce itself, and what a receiver reads
/// when discovering rooms.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Advert {
    pub magic: String,
    pub room: String,
    /// TCP port for control. Audio is negotiated per receiver.
    pub control_port: u16,
    pub sample_rate: u32,
    pub channels: u8,
    pub receivers: u32,
    /// Whether a code is needed. The code itself is never advertised.
    pub locked: bool,
}

/// Marks an advertisement as ours, so other broadcast traffic is ignored.
pub const ADVERT_MAGIC: &str = "audio-multiout-room/1";

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
