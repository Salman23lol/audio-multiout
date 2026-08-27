//! The jitter buffer: turns packets that arrive whenever the network feels
//! like it into a steady stream of frames.
//!
//! A network hands audio over in clumps, out of order, sometimes twice, and
//! sometimes not at all. A speaker wants one frame every 1/48000th of a second
//! for as long as the room is open. Everything between those two facts lives
//! here.
//!
//! The rules it works to:
//!
//! * **Order by sequence number, never by arrival.** Two packets can overtake
//!   each other on the way; playing them in the order they turned up would be
//!   audible.
//! * **A gap is silence, not the last packet again.** Repeating audio to fill
//!   a hole sounds worse than the hole and is much harder to diagnose. The
//!   brief asks for concealment over invalid audio, and silence is the honest
//!   concealment.
//! * **Late is lost.** A packet whose slot has already played cannot be
//!   inserted into the past; it is counted and dropped.
//! * **Bounded, always.** A receiver that stops draining must not grow this
//!   buffer without limit. Past the cap the oldest audio is discarded, which
//!   is also what recovers a receiver that has fallen behind.
//!
//! This type does no I/O and knows nothing about sockets, so all of the above
//! is testable without a network.

use std::collections::VecDeque;

/// A packet waiting for its turn.
struct Slot {
    seq: u32,
    samples: Vec<f32>,
}

/// How the buffer is doing. Kept as plain counters so the UI can show why
/// something sounds wrong rather than just that it does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Packets that never arrived, counted when their slot came and went.
    pub lost: u64,
    /// Packets that arrived after their slot had already played.
    pub late: u64,
    /// Packets that arrived more than once.
    pub duplicates: u64,
    /// Packets thrown away because the buffer was full.
    pub overflows: u64,
    /// Times a frame was wanted and nothing was ready.
    pub starved: u64,
    /// Times the stream restarted: a new session, or a sequence so far from
    /// what we expected that the sender must have restarted.
    pub resyncs: u64,
}

pub struct JitterBuffer {
    channels: usize,
    /// Frames each packet is expected to carry, for turning a packet count
    /// into a duration.
    frames_per_packet: usize,
    sample_rate: u32,
    /// How much audio to hold before starting to play, in packets.
    target_packets: usize,
    /// Hard ceiling, in packets.
    max_packets: usize,

    queue: VecDeque<Slot>,
    /// Sequence number we will play next. `None` until the first packet.
    next_seq: Option<u32>,
    /// Which session we are following; audio from any other is ignored.
    session: u64,
    /// True while filling up to `target_packets` before the first frame.
    priming: bool,
    stats: Stats,
}

/// A sequence number further than this from what we expect means the sender
/// restarted rather than the network reordering something.
const RESYNC_DISTANCE: u32 = 512;

impl JitterBuffer {
    /// `target_ms` is how much audio to hold as a cushion: bigger survives a
    /// worse network, smaller is more responsive.
    pub fn new(
        session: u64,
        sample_rate: u32,
        channels: usize,
        frames_per_packet: usize,
        target_ms: u32,
        max_ms: u32,
    ) -> Self {
        let packet_ms = (frames_per_packet as f64 / sample_rate as f64) * 1000.0;
        let per = |ms: u32| ((ms as f64 / packet_ms).ceil() as usize).max(1);
        let target_packets = per(target_ms);
        Self {
            channels,
            frames_per_packet,
            sample_rate,
            target_packets,
            // Never smaller than the cushion, or the buffer would discard the
            // very audio it is waiting for.
            max_packets: per(max_ms).max(target_packets + 1),
            queue: VecDeque::new(),
            next_seq: None,
            session,
            priming: true,
            stats: Stats::default(),
        }
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    pub fn session(&self) -> u64 {
        self.session
    }

    /// Audio held, in milliseconds.
    pub fn buffered_ms(&self) -> u32 {
        let frames = self.queue.len() * self.frames_per_packet;
        ((frames as f64 / self.sample_rate as f64) * 1000.0) as u32
    }

    /// True once enough has arrived to start playing.
    pub fn ready(&self) -> bool {
        !self.priming
    }

    /// True when there is more here than the cushion, so a packet can be
    /// released without eating into it.
    ///
    /// This is what makes the cushion mean anything. A caller that drained
    /// everything the moment it arrived would hold its audio somewhere further
    /// downstream instead — and a packet that overtook another would then
    /// always arrive after its slot had gone, making the reorder window zero
    /// however large the buffer was configured to be.
    pub fn over_target(&self) -> bool {
        !self.priming && self.queue.len() > self.target_packets
    }

    /// How much audio the cushion is meant to hold, in packets.
    pub fn target_packets(&self) -> usize {
        self.target_packets
    }

    /// Offer a packet. Returns false if it was not usable, having counted why.
    pub fn push(&mut self, session: u64, seq: u32, samples: &[f32]) -> bool {
        // Audio from another session is not ours. This is what stops a stray
        // sender putting sound in somebody's headphones.
        if session != self.session {
            return false;
        }

        let Some(next) = self.next_seq else {
            // First packet sets the clock.
            self.next_seq = Some(seq);
            self.insert(seq, samples);
            self.check_primed();
            return true;
        };

        if self.queue.iter().any(|s| s.seq == seq) {
            self.stats.duplicates += 1;
            return false;
        }

        // Sequence numbers wrap, so "before" and "after" are both distances
        // measured the short way round. Exactly one of these is small for any
        // packet that belongs to this stream at all.
        let ahead = seq.wrapping_sub(next);
        let behind = next.wrapping_sub(seq);

        if ahead > RESYNC_DISTANCE && behind > RESYNC_DISTANCE {
            // Too far from the stream in either direction to be reordering:
            // the sender restarted. Following it beats counting a billion
            // packets as lost.
            self.stats.resyncs += 1;
            self.queue.clear();
            self.next_seq = Some(seq);
            self.priming = true;
            self.insert(seq, samples);
            self.check_primed();
            return true;
        }

        if behind > 0 && behind <= RESYNC_DISTANCE {
            // It belongs before the next thing we mean to play.
            if self.priming {
                // Nothing has played yet, so there is no past to be late for.
                // The first packet to arrive is not necessarily the earliest —
                // the network reorders — so the start moves back to meet it.
                self.next_seq = Some(seq);
            } else {
                self.stats.late += 1;
                return false;
            }
        }

        self.insert(seq, samples);
        self.enforce_cap();
        self.check_primed();
        true
    }

    /// Insert in sequence order. The queue is short — a cushion is tens of
    /// packets — so walking it from the back is cheaper than anything cleverer,
    /// and in the ordinary case the packet belongs at the end.
    fn insert(&mut self, seq: u32, samples: &[f32]) {
        let slot = Slot {
            seq,
            samples: samples.to_vec(),
        };
        let at = self
            .queue
            .iter()
            .rposition(|s| s.seq.wrapping_sub(seq) > u32::MAX / 2)
            .map_or(0, |i| i + 1);
        self.queue.insert(at, slot);
    }

    /// A receiver that has fallen behind is brought back to the present by
    /// dropping the oldest audio: the alternative is a buffer that grows until
    /// the delay is unusable, or until it runs out of memory.
    fn enforce_cap(&mut self) {
        while self.queue.len() > self.max_packets {
            if let Some(dropped) = self.queue.pop_front() {
                self.stats.overflows += 1;
                self.next_seq = Some(dropped.seq.wrapping_add(1));
            }
        }
    }

    fn check_primed(&mut self) {
        if self.priming && self.queue.len() >= self.target_packets {
            self.priming = false;
        }
    }

    /// Take the next packet's worth of audio.
    ///
    /// Returns `None` while priming or when nothing is ready — the caller
    /// should emit silence, which is what a gap is supposed to sound like.
    pub fn pop(&mut self) -> Option<Vec<f32>> {
        if self.priming {
            return None;
        }
        let next = self.next_seq?;

        match self.queue.front() {
            // The one we were waiting for.
            Some(front) if front.seq == next => {
                let slot = self.queue.pop_front().expect("checked above");
                self.next_seq = Some(next.wrapping_add(1));
                Some(slot.samples)
            }
            // Something later is here, so the one we wanted is not coming.
            Some(_) => {
                self.stats.lost += 1;
                self.next_seq = Some(next.wrapping_add(1));
                None
            }
            // Nothing at all: the sender has stopped, or the network has.
            None => {
                self.stats.starved += 1;
                // Wait rather than skipping ahead: a pause is not loss, and
                // counting it as loss would make a paused room look broken.
                self.priming = true;
                // Let go of the sequence number as well, so whatever arrives
                // next sets the clock again the way the very first packet did.
                //
                // Holding on to it only works when the sender stopped too,
                // and then the numbering resumes where it left off. A network
                // that dropped out is the other case: the host kept sending
                // throughout, so the stream comes back hundreds of packets
                // further on. Keeping the old number would make the buffer
                // walk the whole gap one silent packet at a time before it
                // played anything — a two-second dropout costing four seconds
                // of silence, and reported as hundreds of lost packets that
                // were never ours to play.
                self.next_seq = None;
                None
            }
        }
    }

    /// How many silent frames to emit when `pop` gives nothing.
    pub fn gap_frames(&self) -> usize {
        self.frames_per_packet
    }

    pub fn channels(&self) -> usize {
        self.channels
    }
}

#[cfg(test)]
#[path = "jitter_tests.rs"]
mod tests;
