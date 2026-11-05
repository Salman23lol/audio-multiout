//! Introducing two machines that cannot see each other.
//!
//! # The problem
//!
//! Two computers behind ordinary routers have no address the other can reach.
//! Each has a private address meaningful only on its own network, and a public
//! one that belongs to the router and changes per destination. Neither can be
//! typed into the other. Somebody at a fixed, reachable address has to
//! introduce them — that is all a rendezvous server is.
//!
//! # What the server learns, and what it does not
//!
//! It never sees the room key. Peers identify their room by a [`RoomId`], which
//! is a hash of the key: enough to match two peers who already share the
//! secret, useless to anyone who does not. Knowing an id lets somebody claim to
//! be in a room, but not get any audio from it — the Noise handshake is still
//! waiting on the other side, and it needs the key itself.
//!
//! When hole punching fails and the server has to relay, the packets it
//! forwards are already sealed end to end. A relay operator sees two addresses
//! exchanging encrypted bytes at a steady rate. That is all there is to see,
//! which is what makes running one somebody else's problem rather than a
//! matter of trust.
//!
//! # Why the server also does the job of a STUN server
//!
//! A peer needs to know how its router presents it to the outside world. That
//! is normally asked of a STUN server — but the rendezvous server is already
//! receiving a packet from exactly that address, so it can simply say what it
//! saw. One server, one mechanism, one thing to run.

use std::net::SocketAddr;

use blake2::digest::consts::U16;
use blake2::{Blake2s, Digest};
use serde::{Deserialize, Serialize};

use crate::crypto::RoomKey;

/// Marks a rendezvous datagram, so a stray packet on the port is ignored.
pub const MAGIC: [u8; 4] = *b"MOR1";

/// Prefixes a datagram the server should forward to the other peer.
///
/// Relayed audio must be told apart from a control message without parsing it,
/// and cheaply: a relay handles one of these every few milliseconds per pair.
pub const RELAY_MAGIC: [u8; 4] = *b"MORX";

/// Bytes a relay adds in front of each forwarded packet: the marker, the room
/// it belongs to, and the two peers it is travelling between.
///
/// Both ends are named. The destination because a room may hold several
/// listeners and "the other one" is no longer an answer; the source because the
/// far end has the same problem in reverse, and a relayed packet carries no
/// address it could be recognised by.
pub const RELAY_OVERHEAD: usize = 4 + 16 + 8 + 8;

/// The largest payload a relay will carry: one audio packet, sealed, plus the
/// tag and counter the punched-socket framing puts in front of it. Without
/// that allowance a packet at the protocol's own maximum would travel the
/// direct path and be refused by the relay — and whether the path is direct
/// is exactly what callers are promised they need not know.
///
/// Sized from the protocol rather than picked, so a packet that fits the wire
/// cannot fail to fit the relay.
pub const MAX_RELAY_PAYLOAD: usize = crate::protocol::MAX_PACKET + 16;

/// Marks a hole-punching probe, which is neither a server message nor audio.
pub const PUNCH_MAGIC: [u8; 4] = *b"MOP1";

/// A probe: the marker, which way round it is, the token proving the sender
/// knows the room key, and who is sending it.
///
/// The sender names itself because a host punching to several listeners at once
/// learns an address from each answer, and an address is no use to it unless it
/// knows whose it is.
pub const PUNCH_LEN: usize = 4 + 1 + 16 + 8;

/// Which half of a probe exchange a packet is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Probe {
    /// Is anybody there?
    Ping,
    /// Yes, and I heard you.
    Pong,
}

/// Proof that a prober knows the room key.
///
/// Without one, anybody who could guess a peer's address could send a probe and
/// have the audio pointed at them. It is not a strong secret — it travels in the
/// clear, so anyone watching the wire has it — but watching the wire is not the
/// attack this is for, and the audio behind it is sealed regardless: an impostor
/// who redirects the stream still cannot open a packet or complete a handshake.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PunchToken(pub [u8; 16]);

impl PunchToken {
    pub fn of(key: &RoomKey) -> Self {
        let mut hasher = Blake2s::<U16>::new();
        hasher.update(b"audio-multiout/punch-token/v1");
        hasher.update(key.as_bytes());
        let out = hasher.finalize();
        let mut token = [0u8; 16];
        token.copy_from_slice(&out);
        Self(token)
    }
}

/// Never printed: a token in a log is a token in a bug report.
impl std::fmt::Debug for PunchToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PunchToken(hidden)")
    }
}

pub fn write_punch(out: &mut [u8; PUNCH_LEN], probe: Probe, token: &PunchToken, from: PeerId) {
    out[..4].copy_from_slice(&PUNCH_MAGIC);
    out[4] = match probe {
        Probe::Ping => 0,
        Probe::Pong => 1,
    };
    out[5..21].copy_from_slice(&token.0);
    out[21..].copy_from_slice(&from.0);
}

pub fn read_punch(datagram: &[u8]) -> Option<(Probe, PunchToken, PeerId)> {
    if datagram.len() != PUNCH_LEN || datagram[..4] != PUNCH_MAGIC {
        return None;
    }
    let probe = match datagram[4] {
        0 => Probe::Ping,
        1 => Probe::Pong,
        _ => return None,
    };
    let mut token = [0u8; 16];
    token.copy_from_slice(&datagram[5..21]);
    let mut from = [0u8; 8];
    from.copy_from_slice(&datagram[21..]);
    Some((probe, PunchToken(token), PeerId(from)))
}

/// The default port a rendezvous server listens on.
pub const DEFAULT_PORT: u16 = 45_780;

/// A room, as the server knows it: a hash of the key, never the key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RoomId(#[serde(with = "hex_bytes")] pub [u8; 16]);

impl RoomId {
    /// Derive the identifier two peers will both arrive at.
    ///
    /// Domain-separated, so this value can never coincide with anything else
    /// derived from the same key: a hash used for two purposes is a hash that
    /// leaks one into the other.
    pub fn of(key: &RoomKey) -> Self {
        let mut hasher = Blake2s::<U16>::new();
        hasher.update(b"audio-multiout/rendezvous-id/v1");
        hasher.update(key.as_bytes());
        let out = hasher.finalize();
        let mut id = [0u8; 16];
        id.copy_from_slice(&out);
        Self(id)
    }

    pub fn to_hex(self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Mint an identifier for a private pair room, on the server.
    ///
    /// When a guest meets a host in a room, the server sends them both off to
    /// a room of their own so the one they met in is free for the next guest.
    /// The id only has to be unique — the punch token still gates the audio,
    /// and the server already sees every room id there is — but unique it must
    /// be, so it is hashed from the lobby, the moment, and a counter the
    /// server never repeats. Domain-separated from [`RoomId::of`] so no key
    /// could ever hash to something a mint might also produce.
    pub fn mint(lobby: RoomId, nanos: u128, counter: u64) -> Self {
        let mut hasher = Blake2s::<U16>::new();
        hasher.update(b"audio-multiout/pair-room/v1");
        hasher.update(lobby.0);
        hasher.update(nanos.to_le_bytes());
        hasher.update(counter.to_le_bytes());
        let out = hasher.finalize();
        let mut id = [0u8; 16];
        id.copy_from_slice(&out);
        Self(id)
    }
}

/// Printed as hex, never as bytes, so a log line is readable and a room id is
/// recognisable across the two machines that share it.
impl std::fmt::Debug for RoomId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RoomId({})", self.to_hex())
    }
}

/// One peer in a room, told apart from the others.
///
/// A room used to hold exactly two machines, so a role was identity enough:
/// whatever was not the host was the guest. With several listeners the server
/// has to know which one a packet is for, and "the other one" stops being an
/// answer.
///
/// Random rather than counted, so a peer keeps its name across a server restart
/// and two peers cannot be handed the same one by a server that forgot.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PeerId(#[serde(with = "hex_id")] pub [u8; 8]);

impl PeerId {
    /// The host's name in every room. Fixed rather than random, because a
    /// listener has to be able to address the host before it has been told
    /// anything about it.
    pub const HOST: Self = Self([0; 8]);

    pub fn generate() -> Result<Self, String> {
        let mut id = [0u8; 8];
        getrandom::fill(&mut id).map_err(|e| format!("no randomness available: {e}"))?;
        // Never collide with the host's reserved name.
        if id == [0; 8] {
            id[0] = 1;
        }
        Ok(Self(id))
    }

    pub fn is_host(self) -> bool {
        self == Self::HOST
    }

    pub fn to_hex(self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl std::fmt::Debug for PeerId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_host() {
            return f.write_str("PeerId(host)");
        }
        write!(f, "PeerId({})", self.to_hex())
    }
}

/// Which end of the room a peer is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Host,
    Guest,
}

impl Role {
    pub fn other(self) -> Self {
        match self {
            Role::Host => Role::Guest,
            Role::Guest => Role::Host,
        }
    }
}

/// What a peer says to the server.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToServer {
    /// I am here, and these are the addresses I can be reached at from my own
    /// network.
    ///
    /// The private addresses matter more than they look: two machines in the
    /// same building often reach the server by different public addresses and
    /// could never punch to each other, while a direct connection over the LAN
    /// was available all along.
    Hello {
        room: RoomId,
        role: Role,
        /// Who is speaking. A host says [`PeerId::HOST`].
        peer: PeerId,
        private: Vec<SocketAddr>,
        /// Whether this peer understands pair rooms — being sent, with the
        /// other side, to a room of their own so this one stays free for the
        /// next arrival. Absent from older clients, which is exactly the
        /// point: a server that never sees it behaves as it always did.
        #[serde(default)]
        pairing: bool,
    },
    /// Still here. Also what keeps the router's mapping open, which is the
    /// real reason this is sent so often.
    Keepalive {
        room: RoomId,
        role: Role,
        peer: PeerId,
    },
    /// Punching did not work; please carry the packets instead.
    ///
    /// Settled per pair rather than per room: one listener behind a router that
    /// refuses to be punched must not push everybody else onto the server's
    /// bandwidth.
    NeedRelay {
        room: RoomId,
        role: Role,
        peer: PeerId,
        /// The peer on the other end of the pair that could not be opened.
        with: PeerId,
    },
    Bye {
        room: RoomId,
        role: Role,
        peer: PeerId,
    },
}

/// What the server says back.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromServer {
    /// This is the address your packet arrived from — what the world sees.
    Seen { public: SocketAddr },
    /// Somebody else in the room. Try these addresses, in this order.
    ///
    /// A host is told about each listener as it arrives, so this can come many
    /// times with a different `peer` each time.
    Peer {
        role: Role,
        peer: PeerId,
        public: SocketAddr,
        private: Vec<SocketAddr>,
        /// A room of your own, minted because both of you can migrate: finish
        /// meeting there, and leave this one free for the next guest. Absent
        /// when either side is too old to follow, and everything then works
        /// as it did when a room only ever held one guest.
        #[serde(default)]
        pair: Option<RoomId>,
    },
    /// The other side is not here yet. Keep waiting.
    Waiting,
    /// Relaying is on for this pair; send to `with` through the server.
    Relaying { with: PeerId },
    /// Something is wrong and waiting will not fix it.
    Refused { reason: String },
}

/// Wrap a message in the magic that marks it as ours.
pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, String> {
    let mut out = MAGIC.to_vec();
    let body = serde_json::to_vec(message).map_err(|e| format!("{e}"))?;
    out.extend_from_slice(&body);
    Ok(out)
}

/// Read a message, or say why it is not one.
pub fn decode<T: serde::de::DeserializeOwned>(datagram: &[u8]) -> Result<T, String> {
    if datagram.len() < MAGIC.len() || datagram[..MAGIC.len()] != MAGIC {
        return Err("not a rendezvous message".into());
    }
    serde_json::from_slice(&datagram[MAGIC.len()..]).map_err(|e| format!("{e}"))
}

/// Wrap a packet for the server to forward, writing into a caller-owned
/// buffer so the relay path never allocates.
pub fn wrap_relay(
    out: &mut [u8],
    room: RoomId,
    from: PeerId,
    to: PeerId,
    payload: &[u8],
) -> Result<usize, String> {
    let total = RELAY_OVERHEAD + payload.len();
    if out.len() < total {
        return Err("relay buffer too small".into());
    }
    out[..4].copy_from_slice(&RELAY_MAGIC);
    out[4..20].copy_from_slice(&room.0);
    out[20..28].copy_from_slice(&from.0);
    out[28..36].copy_from_slice(&to.0);
    out[36..total].copy_from_slice(payload);
    Ok(total)
}

/// Split a forwarded packet back into the room it belongs to and its contents.
pub fn unwrap_relay(datagram: &[u8]) -> Option<(RoomId, PeerId, PeerId, &[u8])> {
    if datagram.len() < RELAY_OVERHEAD || datagram[..4] != RELAY_MAGIC {
        return None;
    }
    let mut id = [0u8; 16];
    id.copy_from_slice(&datagram[4..20]);
    let mut from = [0u8; 8];
    from.copy_from_slice(&datagram[20..28]);
    let mut to = [0u8; 8];
    to.copy_from_slice(&datagram[28..36]);
    Some((
        RoomId(id),
        PeerId(from),
        PeerId(to),
        &datagram[RELAY_OVERHEAD..],
    ))
}

/// Room ids travel as hex rather than as an array of numbers: they end up in
/// logs and in support conversations, and `[12, 255, 3, ...]` is not something
/// anybody can compare by eye.
mod hex_id {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8; 8], s: S) -> Result<S::Ok, S::Error> {
        let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        s.serialize_str(&text)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 8], D::Error> {
        let text = String::deserialize(d)?;
        if text.len() != 16 {
            return Err(serde::de::Error::custom("a peer id is 16 hex characters"));
        }
        let mut out = [0u8; 8];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
                .map_err(|_| serde::de::Error::custom("a peer id is hexadecimal"))?;
        }
        Ok(out)
    }
}

mod hex_bytes {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8; 16], s: S) -> Result<S::Ok, S::Error> {
        let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        s.serialize_str(&text)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 16], D::Error> {
        let text = String::deserialize(d)?;
        if text.len() != 32 {
            return Err(serde::de::Error::custom("a room id is 32 hex characters"));
        }
        let mut out = [0u8; 16];
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16)
                .map_err(|_| serde::de::Error::custom("a room id is hexadecimal"))?;
        }
        Ok(out)
    }
}

#[cfg(test)]
#[path = "rendezvous_tests.rs"]
mod tests;
