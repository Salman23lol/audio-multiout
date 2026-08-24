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

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;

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

/// Control messages are newline-delimited JSON.
///
/// TCP is a stream, not a sequence of messages: two sends can arrive as one
/// read, and one send can arrive as three. A delimiter is what makes messages
/// out of bytes again. JSON never contains a bare newline, so it is a safe one.
pub fn send_json<T: Serialize>(stream: &mut TcpStream, value: &T) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

/// The longest control message we will read.
///
/// Without this a peer could send an unterminated line forever and grow our
/// buffer until the process dies.
pub const MAX_CONTROL_LINE: usize = 16 * 1024;

/// Read one message. `Ok(None)` means the peer closed cleanly.
pub fn read_json<T: DeserializeOwned, R: Read>(
    reader: &mut BufReader<R>,
) -> std::io::Result<Option<T>> {
    let mut line = Vec::new();
    let mut chunk = [0u8; 1];
    loop {
        // Byte at a time, so the length cap is enforced as the line arrives
        // rather than after a peer has already sent a gigabyte.
        match reader.read(&mut chunk)? {
            0 => {
                return if line.is_empty() {
                    Ok(None)
                } else {
                    Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "connection ended mid-message",
                    ))
                };
            }
            _ => {
                if chunk[0] == b'\n' {
                    break;
                }
                line.push(chunk[0]);
                if line.len() > MAX_CONTROL_LINE {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "control message too long",
                    ));
                }
            }
        }
    }
    serde_json::from_slice(&line)
        .map(Some)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Consume any buffered line without parsing it, for draining on error paths.
pub fn skip_line<R: Read>(reader: &mut BufReader<R>) -> std::io::Result<()> {
    let mut sink = Vec::new();
    reader
        .take(MAX_CONTROL_LINE as u64)
        .read_until(b'\n', &mut sink)?;
    Ok(())
}

/// A room code, as typed. Compared with case and spacing ignored, because
/// somebody is going to read it out loud across a room.
pub fn code_matches(expected: &str, given: &str) -> bool {
    fn normalise(s: &str) -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .flat_map(char::to_lowercase)
            .collect()
    }
    let (a, b) = (normalise(expected), normalise(given));
    // An empty expected code means an open room; anything matches.
    if a.is_empty() {
        return true;
    }
    // Length is not secret, and this is a six-character code on a home
    // network, so a constant-time compare would be security theatre. What
    // matters is that the code is never advertised and never logged.
    a == b
}

#[cfg(test)]
#[path = "lan_tests.rs"]
mod tests;
