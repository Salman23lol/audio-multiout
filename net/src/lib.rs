//! Network audio rooms: one machine's processed audio, played on others.
//!
//! The split here follows what each part has to survive. [`protocol`] is the
//! wire format and knows nothing about time; [`jitter`] is everything that has
//! to be true about a stream arriving over a real network, and knows nothing
//! about sockets. Both are pure, so loss, reordering, duplication, restarts
//! and clock drift are all testable without two machines and a router.
//!
//! Audio is treated as another output of the existing engine rather than a
//! second pipeline: a room is fed from the same fan-out that feeds a speaker,
//! already equalised, and a receiver drives the same `Player` that drives a
//! local device.

pub mod crypto;
pub mod discovery;
pub mod host;
pub mod ifaces;
pub mod invite;
pub mod jitter;
pub mod lan;
pub mod nat;
pub mod protocol;
pub mod receiver;
pub mod rendezvous;
pub mod wire;

pub use crypto::{RoomKey, Session};
pub use discovery::{Discovery, Found};
pub use host::{RemoteStatus, Room, RoomConfig, RoomStatus};
pub use jitter::{JitterBuffer, Stats as JitterStats};
pub use protocol::{Advert, AudioHeader, Format, PacketError, ReceiverReport, Request, Response};
pub use receiver::{Connection, Joined, Listener, ReceiverStatus};
pub use rendezvous::{Role, RoomId};
