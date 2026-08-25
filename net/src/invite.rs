//! One string to send somebody, instead of two things to keep together.
//!
//! # Why an invite exists
//!
//! Joining a room across the internet needs two facts: the rendezvous server
//! that will introduce the two machines, and the room key that opens the room
//! once they are talking. Neither is any use without the other, they are
//! always sent at the same moment to the same person, and they end up in the
//! same message regardless. Asking a host to send two strings — and asking a
//! guest to put each one in the right box — invents a way to get it wrong that
//! need not exist.
//!
//! So an invite is one string: the key, then `@`, then the server.
//!
//! ```text
//! 7K3QM-9XF2P-...-4WTZ8@rooms.example.org
//! ```
//!
//! The port is left off when it is the usual one, because the difference
//! between something a person can read down the telephone and something they
//! cannot is largely how much of it is numbers. [`parse`] puts it back.
//!
//! A room that never leaves the building has no server to name, so its invite
//! is the key by itself and the caller pairs it with a room the user picked
//! from the discovered list.
//!
//! # Why parsing forgives so much
//!
//! This string is read aloud over the telephone, wrapped by a mail client at
//! column seventy-two, and pasted with the quotation marks of the message
//! still around it. Everybody doing those things is holding a perfectly good
//! invite, so none of them is an error. What is refused is only what cannot be
//! acted upon — and when something is refused, the message names the part of
//! the string that was the problem, because "invalid invite" leaves a person
//! with nothing to do next.

use std::net::IpAddr;

use crate::crypto::RoomKey;
use crate::lan;
use crate::rendezvous::DEFAULT_PORT;

/// An invitation to a room: the key, and where the room can be found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invite {
    /// The secret that opens the room. Knowing it is the whole of the
    /// authorisation, which is why an invite is not something to post
    /// publicly.
    pub key: RoomKey,
    /// Where to go looking for the room.
    pub target: Target,
}

/// Where an invite says the room is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Reachable through a rendezvous server: "rooms.example.org:45780".
    ///
    /// Always carries a port, so the string can be handed straight to
    /// something that resolves and connects: an invite that left the usual
    /// port off has had it filled in.
    Server(String),
    /// A host on this network, typed or picked from discovery: "192.168.1.20".
    ///
    /// Carries a port only if one was written down. On the local network a
    /// host that finds its control port taken moves up and advertises the one
    /// it got, so inventing a number here would be inventing the wrong one.
    Address(String),
    /// Just a key. The caller decides what to do with it — usually pair it
    /// with a room the user picked from the discovered list.
    Unspecified,
}

/// Punctuation that collects around an invite when it is quoted in a message
/// or linkified by a mail client, and that never appears inside one.
const WRAPPING: &[char] = &[
    '"', '\'', '`', '<', '>', '(', ')', '\u{201c}', '\u{201d}', '\u{2018}', '\u{2019}', '\u{00ab}',
    '\u{00bb}',
];

/// Read an invite that somebody sent, however it reached them.
///
/// Whitespace, newlines and the quotes or angle brackets a message may have
/// wrapped around it are ignored. A string with no `@` in it is taken as a
/// bare key and comes back as [`Target::Unspecified`].
///
/// The error is a sentence naming the part that was wrong, because it is shown
/// to whoever pasted the string and they are the only one who can fix it.
pub fn parse(text: &str) -> Result<Invite, String> {
    let text = strip_wrapping(text);
    if text.is_empty() {
        return Err(
            "an invite is a room key, optionally followed by \"@\" and the server \
                    that hosts the room; this one is empty"
                .into(),
        );
    }

    // Counted rather than split from the right: two servers in one string is
    // somebody having pasted two invites over each other, and quietly taking
    // the second would join the wrong room.
    let ats = text.matches('@').count();
    if ats > 1 {
        return Err(format!(
            "an invite has one \"@\" in it, in front of the server; this one has {ats}"
        ));
    }

    let Some((key_text, host_text)) = text.split_once('@') else {
        return Ok(Invite {
            key: RoomKey::parse(text)?,
            target: Target::Unspecified,
        });
    };

    // Spaces either side of the `@` are how a key gets read out and typed
    // back; only whitespace *inside* the host means something went wrong.
    let host_text = host_text.trim();
    if host_text.is_empty() {
        return Err("there is a \"@\" here but nothing after it to connect to".into());
    }
    if key_text.trim().is_empty() {
        return Err(format!(
            "there is a server here, \"{host_text}\", but no room key in front of it"
        ));
    }

    Ok(Invite {
        key: RoomKey::parse(key_text)?,
        target: target_of(host_text)?,
    })
}

/// The string a host shows for people to copy. `server` is None for a room
/// that is only on the local network.
///
/// The usual rendezvous port is left off, since it is what [`parse`] assumes
/// and fifty-two characters is already as much as anybody wants to retype.
pub fn to_text(key: &RoomKey, server: Option<&str>) -> String {
    let key = key.to_text();
    match server.map(str::trim).filter(|s| !s.is_empty()) {
        None => key,
        Some(server) => format!("{key}@{}", without_default_port(server)),
    }
}

/// Decide what the part after the `@` actually names.
fn target_of(text: &str) -> Result<Target, String> {
    if text.chars().any(char::is_whitespace) {
        return Err(format!(
            "\"{text}\" cannot be a server: there is a space in the middle of it"
        ));
    }
    if text.chars().any(char::is_control) {
        return Err(format!(
            "\"{text}\" cannot be a server: there are characters in it that no address has"
        ));
    }
    // Quotes and brackets are what an invite gets wrapped in, so one that
    // turns up in the middle of a host is a paste that took in part of the
    // message around it — and a hostname has never contained one.
    if let Some(stray) = text.chars().find(|c| WRAPPING.contains(c)) {
        return Err(format!(
            "\"{text}\" cannot be a server: \"{stray}\" is punctuation from around the \
             invite rather than part of it"
        ));
    }

    // Hostnames do not care about case, and neither do the letters in an IPv6
    // literal, so the same server typed two ways is one string here.
    let text = text.to_lowercase();
    let (host, port) = split_port(&text)?;
    if host.is_empty() {
        return Err(format!(
            "\"{text}\" has a port on it but no server in front of the colon"
        ));
    }

    // The judgement worth making: a private address is somebody's neighbour's
    // machine, typed out or copied off the discovery list. Nobody runs a
    // public rendezvous server on 192.168.1.20, so calling one a server would
    // send a guest through an introduction it does not need, and past the
    // local path that would have worked.
    let on_this_network = host.parse::<IpAddr>().map(lan::is_lan).unwrap_or(false)
        || host.ends_with(".local")
        || host == "localhost";
    if on_this_network {
        return Ok(Target::Address(text));
    }

    // Bracketed again on the way out: without the brackets the colon before
    // the port is one more colon in the address.
    let shown = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Ok(Target::Server(format!(
        "{shown}:{}",
        port.unwrap_or(DEFAULT_PORT)
    )))
}

/// Separate a trailing `:port` from the host it belongs to.
///
/// An IPv6 literal is full of colons, so the last one is a port only when the
/// address is bracketed or there is exactly one colon in the whole string.
fn split_port(text: &str) -> Result<(&str, Option<u16>), String> {
    if let Some(rest) = text.strip_prefix('[') {
        let Some(end) = rest.find(']') else {
            return Err(format!("\"{text}\" opens a bracket that is never closed"));
        };
        // Both brackets are ASCII, so these indices land on character
        // boundaries whatever else is in the string.
        let host = &rest[..end];
        let after = &rest[end + 1..];
        return match after.strip_prefix(':') {
            Some(port) => Ok((host, Some(port_of(port)?))),
            None if after.is_empty() => Ok((host, None)),
            None => Err(format!(
                "\"{text}\" has \"{after}\" after the address, which is not a port"
            )),
        };
    }
    if text.matches(':').count() > 1 {
        return Ok((text, None));
    }
    match text.split_once(':') {
        Some((host, port)) => Ok((host, Some(port_of(port)?))),
        None => Ok((text, None)),
    }
}

/// Read a port, refusing the two ways one can be written and still be no use.
fn port_of(text: &str) -> Result<u16, String> {
    match text.parse::<u16>() {
        // Zero means "any free port" to the operating system, which is not
        // somewhere anybody can be waiting.
        Ok(0) | Err(_) => Err(format!("\"{text}\" is not a port number")),
        Ok(port) => Ok(port),
    }
}

/// Drop the usual port from a server about to be written down.
///
/// Anything this cannot make sense of is passed through untouched: `to_text`
/// is showing the caller their own server back, and mangling it would be worse
/// than printing something odd.
fn without_default_port(server: &str) -> String {
    if let Ok((host, Some(port))) = split_port(server)
        && port == DEFAULT_PORT
    {
        return if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
    }
    server.to_string()
}

/// Peel off whatever the invite arrived wrapped in.
///
/// Done repeatedly because the layers alternate: a quoted invite inside angle
/// brackets with a newline after it is three separate things to take off, in
/// no fixed order.
fn strip_wrapping(text: &str) -> &str {
    let mut text = text;
    loop {
        let trimmed = text.trim().trim_matches(|c: char| WRAPPING.contains(&c));
        if trimmed.len() == text.len() {
            return trimmed;
        }
        text = trimmed;
    }
}

#[cfg(test)]
#[path = "invite_tests.rs"]
mod tests;
