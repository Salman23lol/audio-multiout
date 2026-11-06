//! Keeping a room private once it can be reached from outside the building.
//!
//! # Why this exists before hole punching does
//!
//! On a local network the room code was defensible: the threat was somebody
//! already in your house, discovery could not leave the link, and every peer
//! address was checked against private ranges. That address check was doing
//! real work — it was the only thing standing between the audio and the
//! internet, because nothing here was encrypted.
//!
//! Reaching a machine in another building means removing that check. So it has
//! to be replaced by something that actually holds: audio and control both
//! encrypted, both authenticated, and a credential strong enough that being
//! guessable is not a concern.
//!
//! # What the credential is
//!
//! A **room key**: thirty-two random bytes, shown as groups of letters and
//! digits. Not the six-digit code — six digits is fine when an attacker has to
//! be in your house and gets one attempt per connection, and hopeless when the
//! whole internet can try. Knowing the key *is* the authorisation; there is no
//! account, no server that vouches for anybody, and nothing to phone home to.
//!
//! # How it is used
//!
//! The handshake is Noise `NNpsk0`, which is two ephemeral Diffie-Hellman keys
//! mixed with a pre-shared secret. Every session gets fresh keys, so recording
//! today's traffic and learning the room key tomorrow does not decrypt it. The
//! implementation is `snow`'s; nothing here invents cryptography, it only
//! chooses a pattern and carries the messages.
//!
//! Audio uses the stateless half of the same session: the nonce is the packet's
//! own sequence number, because UDP packets arrive out of order and a running
//! nonce would fall apart the first time one overtook another.

use std::fmt;

use snow::{Builder, HandshakeState, StatelessTransportState};

/// The Noise pattern: no static keys on either side, authorised entirely by
/// the shared room key, with ChaCha20-Poly1305 over Curve25519.
const PATTERN: &str = "Noise_NNpsk0_25519_ChaChaPoly_BLAKE2s";

/// Bytes an authentication tag adds to every audio packet.
pub const TAG_LEN: usize = 16;

/// The secret that grants access to a room.
#[derive(Clone, PartialEq, Eq)]
pub struct RoomKey([u8; 32]);

/// Alphabet for writing a key down: Crockford base32, which drops the
/// characters people confuse. There is no I, L, O or U, so a key read out
/// loud or copied by hand cannot become a different key.
const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Length of a short room code.
pub const SHORT_LEN: usize = 6;

impl RoomKey {
    /// A fresh key from the operating system's randomness.
    pub fn generate() -> Result<Self, String> {
        let mut bytes = [0u8; 32];
        // Straight from the operating system. A room key is the whole of the
        // authorisation, so it must not come from anything seeded, reproducible
        // or shared between machines.
        getrandom::fill(&mut bytes).map_err(|e| format!("no randomness available: {e}"))?;
        Ok(Self(bytes))
    }

    /// A short room code (6 characters) and the key it stands for.
    ///
    /// Easy to read out and type. The key is derived from the code, so anyone
    /// with the code can join; it is meant for rooms on a home network.
    pub fn generate_code() -> Result<(String, Self), String> {
        let mut raw = [0u8; SHORT_LEN];
        getrandom::fill(&mut raw).map_err(|e| format!("no randomness available: {e}"))?;
        let code: String = raw.iter().map(|b| ALPHABET[(*b as usize) % 32] as char).collect();
        let key = Self::from_code(&code);
        Ok((code, key))
    }

    /// The key a short code stands for.
    fn from_code(code: &str) -> Self {
        use blake2::{Blake2s256, Digest};
        let mut h = Blake2s256::new();
        h.update(b"audio-chill room code v1:");
        h.update(code.as_bytes());
        Self(h.finalize().into())
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Write the key out for somebody to copy.
    ///
    /// Grouped in fives, because an unbroken run of fifty-two characters is
    /// something people lose their place in.
    pub fn to_text(&self) -> String {
        let mut bits = 0u32;
        let mut have = 0u32;
        let mut out = String::new();
        let mut group = 0;
        for byte in self.0 {
            bits = (bits << 8) | byte as u32;
            have += 8;
            while have >= 5 {
                have -= 5;
                let index = ((bits >> have) & 0x1f) as usize;
                if group == 5 {
                    out.push('-');
                    group = 0;
                }
                out.push(ALPHABET[index] as char);
                group += 1;
            }
        }
        if have > 0 {
            let index = ((bits << (5 - have)) & 0x1f) as usize;
            out.push(ALPHABET[index] as char);
        }
        out
    }

    /// Read a key back, forgiving how it was written down.
    ///
    /// Case, spaces and dashes are ignored, and the letters Crockford base32
    /// leaves out are mapped to the digits they get mistaken for — somebody
    /// typing a capital O where a zero belongs should not be told their key is
    /// wrong.
    pub fn parse(text: &str) -> Result<Self, String> {
        // A short code: normalise it the same way, then derive the key.
        let clean: String = text
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .map(|c| match c.to_ascii_uppercase() {
                'O' => '0',
                'I' | 'L' => '1',
                other => other,
            })
            .collect();
        if clean.len() == SHORT_LEN {
            if let Some(bad) = clean.chars().find(|c| !ALPHABET.contains(&(*c as u8))) {
                return Err(format!("\"{bad}\" is not part of a room key"));
            }
            return Ok(Self::from_code(&clean));
        }
        let mut bits = 0u32;
        let mut have = 0u32;
        let mut bytes = Vec::with_capacity(32);

        for ch in text.chars() {
            if ch.is_whitespace() || ch == '-' {
                continue;
            }
            let upper = ch.to_ascii_uppercase();
            let upper = match upper {
                'O' => '0',
                'I' | 'L' => '1',
                other => other,
            };
            let index = ALPHABET
                .iter()
                .position(|c| *c as char == upper)
                .ok_or_else(|| format!("\"{ch}\" is not part of a room key"))?;
            bits = (bits << 5) | index as u32;
            have += 5;
            if have >= 8 {
                have -= 8;
                bytes.push(((bits >> have) & 0xff) as u8);
            }
        }

        if bytes.len() != 32 {
            return Err(format!(
                "a room key is {SHORT_LEN} characters (or a long 52-character key); that one has {} characters",
                clean.len()
            ));
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&bytes);
        Ok(Self(key))
    }
}

/// Never print the key. A secret that reaches a log file is not a secret, and
/// `Debug` is exactly how that happens.
impl fmt::Debug for RoomKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RoomKey(hidden)")
    }
}

/* ------------------------------------------------------------- handshake -- */

/// One side of a handshake in progress.
pub struct Handshake {
    state: HandshakeState,
}

/// A finished session: what encrypts the audio.
pub struct Session {
    transport: StatelessTransportState,
}

impl Handshake {
    /// The side that speaks first — the receiver, which is the one making
    /// contact.
    pub fn initiator(key: &RoomKey) -> Result<Self, String> {
        Ok(Self {
            state: Builder::new(PATTERN.parse().map_err(bad)?)
                .psk(0, key.as_bytes())
                .map_err(bad)?
                .build_initiator()
                .map_err(bad)?,
        })
    }

    /// The side that answers — the host.
    pub fn responder(key: &RoomKey) -> Result<Self, String> {
        Ok(Self {
            state: Builder::new(PATTERN.parse().map_err(bad)?)
                .psk(0, key.as_bytes())
                .map_err(bad)?
                .build_responder()
                .map_err(bad)?,
        })
    }

    /// Produce the next handshake message to send.
    pub fn write(&mut self) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; 1024];
        let len = self.state.write_message(&[], &mut buf).map_err(bad)?;
        buf.truncate(len);
        Ok(buf)
    }

    /// Take the other side's handshake message.
    ///
    /// A wrong room key fails here, and it fails as an authentication error
    /// rather than as anything more specific: there is nothing to be learned
    /// from the failure except that the key did not match.
    pub fn read(&mut self, message: &[u8]) -> Result<(), String> {
        let mut buf = vec![0u8; 1024];
        self.state
            .read_message(message, &mut buf)
            .map_err(|_| "wrong room key".to_string())?;
        Ok(())
    }

    pub fn is_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    /// Turn the finished handshake into the thing that encrypts audio.
    pub fn into_session(self) -> Result<Session, String> {
        Ok(Session {
            transport: self.state.into_stateless_transport_mode().map_err(bad)?,
        })
    }
}

/// Nonces are drawn from one number space per direction, so audio and control
/// must not be able to pick the same one.
///
/// Reusing a nonce with the same key is the one mistake that breaks
/// ChaCha20-Poly1305 outright — it leaks the plaintext, not merely the
/// integrity. Audio numbers itself by sequence, which is a `u32`; control
/// numbers itself by message count. Putting control above the top bit means
/// the two ranges cannot meet however long a room stays open.
const CONTROL_NONCE_BASE: u64 = 1 << 63;

impl Session {
    /// Encrypt one packet's samples.
    ///
    /// The nonce is the packet's sequence number. Audio arrives out of order
    /// and packets go missing, so a nonce that counted messages as they were
    /// processed would disagree between the two ends the first time either
    /// happened. The sequence number is already unique per packet, already in
    /// the header, and already what everything else about this stream is
    /// ordered by.
    pub fn seal_audio(&self, seq: u32, plain: &[u8], out: &mut [u8]) -> Result<usize, String> {
        self.transport
            .write_message(seq as u64, plain, out)
            .map_err(bad)
    }

    /// Decrypt one packet, or reject it.
    ///
    /// Anything that was tampered with — including a header whose sequence
    /// number was rewritten, since that is the nonce — fails here and is
    /// dropped. That makes forgery impossible and tampering merely a way to
    /// discard a packet, which the network can do anyway.
    pub fn open_audio(&self, seq: u32, sealed: &[u8], out: &mut [u8]) -> Result<usize, String> {
        self.transport
            .read_message(seq as u64, sealed, out)
            .map_err(|_| "packet failed authentication".to_string())
    }

    /// Encrypt one control message, numbered by how many have been sent.
    pub fn seal_control(&self, count: u64, plain: &[u8], out: &mut [u8]) -> Result<usize, String> {
        self.transport
            .write_message(CONTROL_NONCE_BASE | count, plain, out)
            .map_err(bad)
    }

    /// Decrypt one control message, or reject it.
    pub fn open_control(&self, count: u64, sealed: &[u8], out: &mut [u8]) -> Result<usize, String> {
        self.transport
            .read_message(CONTROL_NONCE_BASE | count, sealed, out)
            .map_err(|_| "control message failed authentication".to_string())
    }
}

fn bad(e: impl fmt::Display) -> String {
    format!("{e}")
}

#[cfg(test)]
#[path = "crypto_tests.rs"]
mod tests;
