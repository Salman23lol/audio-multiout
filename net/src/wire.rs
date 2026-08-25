//! One socket, both channels: control and audio as datagrams.
//!
//! # Why this exists
//!
//! On a local network a room uses two sockets — TCP for control, because a
//! join must not be lost, and UDP for audio, because a late packet is worse
//! than a missing one. Across the internet neither is available: what NAT
//! traversal produces is *one* UDP socket whose mapping was opened by the
//! packets it sent to the rendezvous server, and a second socket would have a
//! different mapping that leads nowhere. So both channels come down this one,
//! told apart by a tag byte.
//!
//! # What that costs, and what is done about it
//!
//! Control messages become losable. Audio was always losable and the jitter
//! buffer already treats a hole as silence, so it needs nothing; control does.
//! The rule here is that **whoever is waiting for an answer repeats the
//! question**: a join is re-sent until the acceptance arrives, a handshake
//! message until the reply does. Both are idempotent by construction — the
//! host recognises a repeated join from a peer it already has and answers
//! again rather than admitting it twice.
//!
//! Nothing here talks to a socket directly. Sending goes through the
//! [`Rendezvous`], which knows whether the peer is reachable directly or has to
//! be relayed; receiving arrives through the callback it was started with,
//! because that reader owns the socket and there can only be one.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::crypto::{Handshake, RoomKey, Session};
use crate::nat::Rendezvous;
use crate::protocol;
use crate::rendezvous::PeerId;

/// A Noise handshake message, in the clear because it is the thing that
/// establishes the secrecy.
pub const TAG_HANDSHAKE: u8 = 1;
/// A sealed control message, prefixed with the counter that was its nonce.
pub const TAG_CONTROL: u8 = 2;
/// A sealed audio packet, exactly as the local network sends it.
pub const TAG_AUDIO: u8 = 3;

/// Tag, plus the counter a control message carries.
const CONTROL_PREFIX: usize = 1 + 8;

/// Room for the largest audio packet and its tag.
pub const MAX_DATAGRAM: usize = protocol::MAX_PACKET + CONTROL_PREFIX;

/// How often an unanswered question is asked again.
pub const RETRY_EVERY: Duration = Duration::from_millis(300);

/// How many datagrams may wait to be read before the rest are dropped.
///
/// Once a path is punched this socket is reachable from the internet, so what
/// arrives is not bounded by what a peer chooses to send. An unbounded queue
/// would turn a flood — or a reader that fell behind for a second — into memory
/// growth, and would do it *in front of* the jitter buffer whose whole job is
/// to bound exactly this. The limit is deliberately larger than a healthy
/// backlog and far smaller than a problem: at one packet every five
/// milliseconds, this is about a second and a quarter of audio, against a
/// jitter buffer that discards anything past a quarter of a second.
pub const INBOX_LIMIT: usize = 256;

/// A datagram as it waits to be read: who sent it, and what they sent.
type Queued = (PeerId, Vec<u8>);

/// What a datagram from the peer turned out to be.
#[derive(Debug)]
pub enum Incoming {
    Handshake(Vec<u8>),
    /// A sealed control message and the counter it was sealed with. The
    /// counter travels because UDP reorders, and a nonce that counted
    /// arrivals would disagree with the sender the first time it did.
    Control {
        counter: u64,
        body: Vec<u8>,
    },
    Audio(Vec<u8>),
}

pub fn encode_handshake(message: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + message.len());
    out.push(TAG_HANDSHAKE);
    out.extend_from_slice(message);
    out
}

pub fn encode_control(counter: u64, sealed: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(CONTROL_PREFIX + sealed.len());
    out.push(TAG_CONTROL);
    out.extend_from_slice(&counter.to_be_bytes());
    out.extend_from_slice(sealed);
    out
}

pub fn encode_audio(packet: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + packet.len());
    out.push(TAG_AUDIO);
    out.extend_from_slice(packet);
    out
}

/// Sort a datagram into one of the three kinds, or discard it.
///
/// Anything unrecognised returns `None` and is dropped without comment: this
/// socket is reachable from the internet, so it will be sent rubbish, and
/// saying so would only be a way to make it expensive.
pub fn classify(datagram: &[u8]) -> Option<Incoming> {
    match *datagram.first()? {
        TAG_HANDSHAKE if datagram.len() > 1 => Some(Incoming::Handshake(datagram[1..].to_vec())),
        TAG_CONTROL if datagram.len() > CONTROL_PREFIX => {
            let mut counter = [0u8; 8];
            counter.copy_from_slice(&datagram[1..CONTROL_PREFIX]);
            Some(Incoming::Control {
                counter: u64::from_be_bytes(counter),
                body: datagram[CONTROL_PREFIX..].to_vec(),
            })
        }
        TAG_AUDIO if datagram.len() > 1 => Some(Incoming::Audio(datagram[1..].to_vec())),
        _ => None,
    }
}

/* ------------------------------------------------------------------ inbox */

/// Everything the peer has sent, in arrival order.
///
/// The rendezvous reader owns the socket, so this is where its callback puts
/// what it received. Audio and control share the queue: they arrive on one
/// socket and separating them earlier would mean a second thread doing it.
pub struct Inbox {
    rx: Receiver<Queued>,
    dropped: Arc<AtomicUsize>,
    /// Puts back what [`Inbox::recv_from`] took out on somebody else's behalf.
    replay: SyncSender<Queued>,
}

impl Inbox {
    /// The next datagram that made sense, or `None` once patience runs out.
    ///
    /// Junk is skipped rather than returned, and does not extend the wait: a
    /// flood of rubbish must not be able to hold a caller here forever.
    pub fn recv(&self, patience: Duration) -> Option<(PeerId, Incoming)> {
        let deadline = Instant::now() + patience;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            match self.rx.recv_timeout(left) {
                Ok((from, datagram)) => {
                    if let Some(message) = classify(&datagram) {
                        return Some((from, message));
                    }
                }
                Err(_) => return None,
            }
        }
    }

    /// The next thing from one particular peer, ignoring everybody else.
    ///
    /// A host in a room with several listeners has all of their traffic in one
    /// queue, and the parts of a conversation that are strictly between two
    /// machines — a handshake, a join — cannot be conducted out of a queue that
    /// keeps handing over somebody else's turn.
    ///
    /// What arrives for anybody else is put back, so no other conversation
    /// loses its place.
    pub fn recv_from(&self, who: PeerId, patience: Duration) -> Option<Incoming> {
        let deadline = Instant::now() + patience;
        let mut others = Vec::new();
        let mut found = None;
        while Instant::now() < deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok((from, datagram)) = self.rx.recv_timeout(left) else {
                break;
            };
            if from != who {
                others.push((from, datagram));
                continue;
            }
            if let Some(message) = classify(&datagram) {
                found = Some(message);
                break;
            }
        }
        for put_back in others {
            let _ = self.replay.send(put_back);
        }
        found
    }

    /// How many datagrams were thrown away for want of room.
    ///
    /// Non-zero means arrivals outran the reader. A handful during a stall is
    /// survivable — audio has a jitter buffer behind this and control repeats
    /// itself — but a number that climbs steadily is the real complaint.
    pub fn dropped(&self) -> usize {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Whatever is already waiting, without blocking.
    pub fn try_recv(&self) -> Option<(PeerId, Incoming)> {
        loop {
            match self.rx.try_recv() {
                Ok((from, datagram)) => {
                    if let Some(message) = classify(&datagram) {
                        return Some((from, message));
                    }
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => return None,
            }
        }
    }
}

/// The callback to hand [`Rendezvous::start`], and the queue it feeds.
///
/// Bounded, and it drops rather than waits. The thread calling this callback is
/// the rendezvous reader, which owes the server a keepalive every few seconds —
/// and a keepalive that arrives late is a router mapping that closes, which
/// ends the room. Blocking it to preserve one datagram would trade the packet
/// for the path.
pub fn inbox() -> (impl FnMut(PeerId, &[u8]) + Send + 'static, Inbox) {
    let (tx, rx): (SyncSender<Queued>, Receiver<Queued>) = sync_channel(INBOX_LIMIT);
    let dropped = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&dropped);
    let replay = tx.clone();
    let sink = move |from: PeerId, datagram: &[u8]| {
        match tx.try_send((from, datagram.to_vec())) {
            Ok(()) => {}
            // Nobody is keeping up. The newest packet is the one discarded
            // because it is the one not yet depended on: everything already
            // queued is older audio somebody is closer to needing.
            Err(TrySendError::Full(_)) => {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            // The room is gone and nobody is reading. The reader thread must
            // not die of it.
            Err(TrySendError::Disconnected(_)) => {}
        }
    };
    (
        sink,
        Inbox {
            rx,
            dropped,
            replay,
        },
    )
}

/* ------------------------------------------------------------------- link */

/// A sealed conversation with one peer over one punched socket.
pub struct Link {
    rendezvous: Arc<Rendezvous>,
    /// Who is at the other end. A room may hold several, and a session sealed
    /// for one of them is unreadable to the rest.
    peer: PeerId,
    session: Session,
    /// The nonce for the next control message. Never reused, never rewound.
    sending: AtomicU64,
}

impl Link {
    pub fn new(rendezvous: Arc<Rendezvous>, peer: PeerId, session: Session) -> Self {
        Self {
            rendezvous,
            peer,
            session,
            sending: AtomicU64::new(0),
        }
    }

    pub fn peer(&self) -> PeerId {
        self.peer
    }

    pub fn rendezvous(&self) -> &Arc<Rendezvous> {
        &self.rendezvous
    }

    /// Seal a control message and send it, direct or relayed as required.
    pub fn send_control<T: Serialize>(&self, message: &T) -> Result<(), String> {
        let plain = serde_json::to_vec(message).map_err(|e| e.to_string())?;
        let counter = self.sending.fetch_add(1, Ordering::Relaxed);
        let mut sealed = vec![0u8; plain.len() + crate::crypto::TAG_LEN];
        let len = self.session.seal_control(counter, &plain, &mut sealed)?;
        sealed.truncate(len);
        self.rendezvous
            .send_to(self.peer, &encode_control(counter, &sealed))
            .map_err(|e| e.to_string())
    }

    /// Send an audio packet that is already sealed by the protocol layer.
    pub fn send_audio(&self, packet: &[u8]) -> Result<(), String> {
        self.rendezvous
            .send_to(self.peer, &encode_audio(packet))
            .map_err(|e| e.to_string())
    }

    /// Open a control message that arrived with its counter.
    pub fn open_control<T: DeserializeOwned>(
        &self,
        counter: u64,
        body: &[u8],
    ) -> Result<T, String> {
        let mut plain = vec![0u8; body.len()];
        let len = self.session.open_control(counter, body, &mut plain)?;
        serde_json::from_slice(&plain[..len]).map_err(|e| e.to_string())
    }

    /// The session itself, for the audio path: packets are opened with
    /// [`Session::open_audio`] directly, because their nonce is the sequence
    /// number in the header the caller has already read.
    pub fn session(&self) -> &Session {
        &self.session
    }
}

/* -------------------------------------------------------------- handshake */

/// Speak first and keep speaking until answered.
///
/// The message is repeated rather than merely waited for, because the loss
/// this exists to survive is most likely on the very first packet through a
/// hole that has only just been punched.
pub fn handshake_initiator(
    rendezvous: &Rendezvous,
    inbox: &Inbox,
    to: PeerId,
    key: &RoomKey,
    patience: Duration,
) -> Result<Session, String> {
    let deadline = Instant::now() + patience;
    let mut attempt = Handshake::initiator(key)?;
    let first = attempt.write()?;

    loop {
        if Instant::now() >= deadline {
            return Err("the other side never completed the handshake".into());
        }
        rendezvous
            .send_to(to, &encode_handshake(&first))
            .map_err(|e| e.to_string())?;

        // One reply is all it takes; anything else on the wire this early is
        // either a straggler or somebody else's traffic.
        if let Some(Incoming::Handshake(answer)) = inbox.recv_from(to, RETRY_EVERY) {
            match attempt.read(&answer) {
                Ok(()) => return attempt.into_session(),
                // A wrong key looks exactly like this. Starting again would
                // only produce the same failure more slowly.
                Err(e) => return Err(e),
            }
        }
    }
}

/// Answer a handshake, and keep answering while the other side repeats itself.
///
/// The initiator re-sends the *same* first message until it hears back, and
/// this side answers each repetition with a fresh handshake of its own. Only
/// one answer can ever be completed: the initiator's state advances on the
/// first reply it reads, and every other responder session is abandoned with
/// nothing sealed under it. What a lost reply costs is one wasted ephemeral
/// key, not a replayable answer.
pub fn handshake_responder(
    rendezvous: &Rendezvous,
    inbox: &Inbox,
    key: &RoomKey,
    patience: Duration,
) -> Result<(PeerId, Session), String> {
    let deadline = Instant::now() + patience;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("nobody offered a handshake".into());
        }
        let Some((from, Incoming::Handshake(first))) = inbox.recv(left) else {
            continue;
        };
        let mut attempt = Handshake::responder(key)?;
        if attempt.read(&first).is_err() {
            // Wrong key, or not a handshake at all. Say nothing: an answer
            // would tell somebody guessing that they had found a room.
            continue;
        }
        let answer = attempt.write()?;
        rendezvous
            .send_to(from, &encode_handshake(&answer))
            .map_err(|e| e.to_string())?;
        return attempt.into_session().map(|session| (from, session));
    }
}

#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
