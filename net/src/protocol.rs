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
pub const MAX_PACKET: usize = HEADER_LEN + MAX_FRAMES * MAX_CHANNELS * 2 + crate::crypto::TAG_LEN;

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
    /// No samples at all: the header's `frames` worth of silence.
    ///
    /// A room sends a packet every five milliseconds whether or not anything
    /// is playing, because a room that goes dark when the music pauses is
    /// indistinguishable from one that has broken, and a receiver whose buffer
    /// has drained has to prime again before the first note is heard. Saying
    /// that with 960 bytes of zeros costs 1.6 Mbit/s per listener for nothing.
    /// On a local network nobody notices; on somebody's home upload with three
    /// people listening it is most of what they have.
    ///
    /// This says the same thing in the header alone — 52 bytes rather than
    /// 996, at the same cadence, with the same sequence numbers. Nothing
    /// downstream changes: the receiver expands it into exactly the zeros it
    /// would have been sent.
    ///
    /// The header is not covered by the authentication tag, here or anywhere —
    /// the nonce is the sequence number and there is no room for more — so an
    /// attacker on the path could turn a real packet into a silent one. They
    /// could equally have dropped it, which sounds the same, so this adds
    /// nothing they did not already have.
    Silence,
}

impl Format {
    pub fn code(self) -> u8 {
        match self {
            Format::Silence => 1,
            Format::PcmS16Le => 0,
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Format::PcmS16Le),
            1 => Some(Format::Silence),
            _ => None,
        }
    }

    pub fn bytes_per_sample(self) -> usize {
        match self {
            Format::PcmS16Le => 2,
            // Silence carries none, which is the whole idea. Callers must not
            // then go reading `frames * channels * 0` bytes out of an empty
            // payload, so both the length check and the expansion branch on
            // the format rather than multiplying by this.
            Format::Silence => 0,
        }
    }

    /// Whether a packet of this format carries any samples at all.
    pub fn is_silence(self) -> bool {
        matches!(self, Format::Silence)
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

/// Turn samples into the bytes that go on the wire, returning how many.
///
/// Separate from sealing them, because the same block of audio is sent to
/// every receiver under a different key: converting once and sealing many
/// times is the difference between doing this work per room and per receiver.
pub fn samples_to_bytes(samples: &[f32], out: &mut [u8]) -> usize {
    let mut at = 0;
    for s in samples {
        // Clamp before converting: the engine can hand us slightly over-full
        // scale, and wrapping that would turn a loud moment into a click.
        let v = (s.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        out[at..at + 2].copy_from_slice(&v.to_le_bytes());
        at += 2;
    }
    at
}

/// Write the header into `out`, returning where the payload starts.
fn write_header(out: &mut [u8], header: &AudioHeader) {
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
}

/// Build one encrypted packet, returning how many bytes it occupies.
///
/// The header travels in the clear because the receiver has to read the
/// sequence number before it can decrypt anything — the sequence number *is*
/// the nonce. That also means a header somebody tampered with produces the
/// wrong nonce and the packet fails authentication, so meddling can discard a
/// packet but never forge one, and discarding packets is something the network
/// does anyway.
pub fn encode_sealed(
    out: &mut [u8],
    header: &AudioHeader,
    sample_bytes: &[u8],
    session: &crate::crypto::Session,
) -> Result<usize, String> {
    let total = HEADER_LEN + sample_bytes.len() + crate::crypto::TAG_LEN;
    if out.len() < total {
        return Err("packet buffer too small".into());
    }
    write_header(out, header);
    let sealed = session.seal_audio(header.seq, sample_bytes, &mut out[HEADER_LEN..])?;
    Ok(HEADER_LEN + sealed)
}

/// Build one packet without encrypting it. Tests only: nothing sends audio in
/// the clear.
#[cfg(test)]
pub fn encode(out: &mut [u8], header: &AudioHeader, samples: &[f32]) -> usize {
    let wanted = header.frames as usize * header.channels as usize;
    write_header(out, header);
    let n = samples_to_bytes(&samples[..wanted], &mut out[HEADER_LEN..]);
    HEADER_LEN + n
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

    // What the header promises, plus the tag every packet carries.
    // A silent packet claims frames it does not carry, on purpose, so what is
    // required of it is only the tag that proves it is ours.
    let want = if format.is_silence() {
        crate::crypto::TAG_LEN
    } else {
        frames as usize * channels as usize * format.bytes_per_sample()
    };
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

/// Decrypt a validated packet and expand its samples into `out`.
///
/// Returns how many samples were written, or why the packet was rejected.
/// `decode_header` must have accepted `buf` first.
pub fn decode_sealed(
    buf: &[u8],
    header: &AudioHeader,
    session: &crate::crypto::Session,
    scratch: &mut Vec<u8>,
    out: &mut Vec<f32>,
) -> Result<usize, String> {
    let sealed = &buf[HEADER_LEN..];
    scratch.clear();
    scratch.resize(sealed.len(), 0);
    let n = session.open_audio(header.seq, sealed, scratch)?;

    let count = header.frames as usize * header.channels as usize;

    // Nothing to read: the header said silence, and the sealed part carried
    // only its tag. Expanded here rather than left to the caller so that
    // everything downstream — the jitter buffer, the player, the meters — sees
    // exactly the packet it would have been sent.
    if header.format.is_silence() {
        out.clear();
        out.resize(count, 0.0);
        return Ok(count);
    }

    if n < count * header.format.bytes_per_sample() {
        return Err("packet carried less audio than its header claimed".into());
    }

    out.clear();
    out.reserve(count);
    for i in 0..count {
        let v = i16::from_le_bytes([scratch[i * 2], scratch[i * 2 + 1]]);
        out.push(v as f32 / i16::MAX as f32);
    }
    Ok(count)
}

/// Expand an unencrypted packet. Tests only.
#[cfg(test)]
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
    ///
    /// No credential here: by the time this is sent, both sides have already
    /// completed a handshake that only the room key makes possible. Anything
    /// that reaches this point is authorised, and a message that did not would
    /// not have decrypted.
    Join {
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
    ///
    /// Which of those it is decides whether coming back is worth trying, so it
    /// is said rather than guessed at. `permanent` means this receiver in
    /// particular is not welcome; without it the room is simply not there any
    /// more, which is a thing that stops being true.
    Closed {
        reason: String,
        /// Absent from an older host, which read as "do not come back" and made
        /// a restarting room look like a refusal.
        #[serde(default)]
        permanent: bool,
    },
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
}

/// Marks an advertisement as ours, so other broadcast traffic is ignored.
pub const ADVERT_MAGIC: &str = "audio-multiout-room/1";

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
