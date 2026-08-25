//! Staying on the local network, and talking over the control channel.
//!
//! # Why the address checks are here rather than in a firewall rule
//!
//! A room is meant for the machines in your house. Two things keep it there:
//!
//! * **Discovery goes to the limited broadcast address**, `255.255.255.255`,
//!   which routers do not forward. It cannot leave the link it was sent on,
//!   by construction rather than by configuration.
//! * **Every peer is checked** before it is talked to or listened to. A
//!   listening socket accepts whatever reaches it, so the address is checked
//!   after the connection arrives and before anything is done with it.
//!
//! That is belt and braces on purpose: if the machine is exposed to a hostile
//! network, an unauthenticated audio stream should not be the thing that
//! notices.

use std::io::{BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::crypto::{self, Session};

/// True for addresses that can only belong to a local network.
///
/// Deliberately strict: anything not obviously local is refused, so a new
/// address range appearing in future is refused rather than quietly allowed.
pub fn is_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || // 100.64/10, carrier-grade NAT: common on mesh VPNs
                (v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1]))
        }
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link-local
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // unique local
        }
    }
}

/// The limited broadcast address. Never forwarded off the local link.
pub const BROADCAST: Ipv4Addr = Ipv4Addr::new(255, 255, 255, 255);

/// Where rooms announce themselves.
pub const DISCOVERY_PORT: u16 = 45_777;

/// Default control port. A host that finds it taken moves up until one is
/// free, and advertises whichever it got.
pub const DEFAULT_CONTROL_PORT: u16 = 45_778;

/// How long to wait on a control read before deciding the peer is gone.
pub const CONTROL_TIMEOUT: Duration = Duration::from_secs(12);

/* ------------------------------------------------------ framed messages -- */

/// The longest single message the control channel will read.
///
/// Without this a peer could claim a four-gigabyte message and have us try to
/// allocate it. Control messages are small; anything near this is a mistake or
/// an attack, and either way the answer is the same.
pub const MAX_CONTROL_MESSAGE: usize = 16 * 1024;

/// Write a length-prefixed frame.
///
/// TCP is a stream, not a sequence of messages: two sends can arrive as one
/// read and one send as three. A length prefix is what makes messages out of
/// bytes again — and unlike a delimiter, it works for encrypted payloads,
/// which can contain any byte at all.
pub fn write_frame(stream: &mut TcpStream, body: &[u8]) -> std::io::Result<()> {
    if body.len() > MAX_CONTROL_MESSAGE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "control message too long to send",
        ));
    }
    let len = (body.len() as u32).to_le_bytes();
    stream.write_all(&len)?;
    stream.write_all(body)?;
    stream.flush()
}

/// Read one length-prefixed frame. `Ok(None)` means the peer closed cleanly.
pub fn read_frame<R: Read>(reader: &mut BufReader<R>) -> std::io::Result<Option<Vec<u8>>> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(header) as usize;
    // Checked before allocating, never after: the length is the peer's claim,
    // not a fact.
    if len > MAX_CONTROL_MESSAGE {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("peer announced a {len}-byte control message"),
        ));
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

/* ----------------------------------------------------- encrypted control -- */

/// Counts messages in one direction, which is what numbers their nonces.
#[derive(Default)]
pub struct Counter(u64);

impl Counter {
    /// Deliberately not `Iterator::next`: this never ends, and calling it
    /// twice for one message would reuse a nonce.
    pub fn take(&mut self) -> u64 {
        let n = self.0;
        self.0 = self.0.wrapping_add(1);
        n
    }
}

/// Encrypt a control message and send it.
pub fn send_sealed<T: Serialize>(
    stream: &mut TcpStream,
    session: &Session,
    count: &mut Counter,
    value: &T,
) -> std::io::Result<()> {
    let plain = serde_json::to_vec(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let mut sealed = vec![0u8; plain.len() + crypto::TAG_LEN];
    let n = session
        .seal_control(count.take(), &plain, &mut sealed)
        .map_err(std::io::Error::other)?;
    sealed.truncate(n);
    write_frame(stream, &sealed)
}

/// Receive and decrypt a control message. `Ok(None)` means a clean close.
pub fn read_sealed<T: DeserializeOwned, R: Read>(
    reader: &mut BufReader<R>,
    session: &Session,
    count: &mut Counter,
) -> std::io::Result<Option<T>> {
    let Some(sealed) = read_frame(reader)? else {
        return Ok(None);
    };
    let mut plain = vec![0u8; sealed.len()];
    let n = session
        .open_control(count.take(), &sealed, &mut plain)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    serde_json::from_slice(&plain[..n])
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

#[cfg(test)]
#[path = "lan_tests.rs"]
mod tests;
