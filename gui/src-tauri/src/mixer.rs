//! Two sources, one room.
//!
//! A room carries what this machine is playing, taken as a share of the
//! engine's fan-out. Talking into that room means adding a second source — and
//! a room can only be fed from one. This is that one: a thread that reads the
//! machine's audio and, when a microphone is open, the microphone too, and
//! writes their sum.
//!
//! # Which source keeps time
//!
//! The captured audio does. It arrives from the engine at exactly the rate the
//! room must send, so the mixer takes a block from it and asks the microphone
//! for the same amount. A microphone runs on its own clock, so over minutes it
//! will drift out of step: too little, and the difference is made up with
//! silence, which in a voice is inaudible; too much, and the oldest is dropped.
//! Doing it the other way round — letting the microphone set the pace — would
//! put every listener's music at the mercy of a headset's crystal.
//!
//! # Why the sum is clamped
//!
//! Music at full scale plus a voice at full scale is louder than full scale,
//! and what happens past that is not loudness but distortion. The captured
//! audio is left as it is and the voice is mixed in beneath it, so speaking
//! cannot make the music itself break up.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

/// How loud the voice sits under the music.
///
/// Speech is easier to follow when it is not fighting a full-scale mix, and
/// backing off here leaves room for the sum without clipping. Deliberately not
/// a setting: one more control on a page that already has too many, for a
/// difference somebody can make with their own microphone slider.
const VOICE_GAIN: f32 = 0.85;

/// How much microphone audio may pile up before the oldest is dropped.
///
/// Small on purpose. This is a voice going out live: audio that arrived a
/// third of a second ago is not worth playing late, and the drift that puts it
/// there is better absorbed by dropping a few milliseconds nobody can hear
/// than by letting a delay accumulate all evening.
const MIC_BACKLOG_MS: u32 = 120;

/// Frames handled per pass. One packet's worth at the room's rate, so the
/// mixer works in the same units as the thing it feeds.
const BLOCK_FRAMES: usize = 240;

/// What the mixer is currently being told to do with a microphone.
enum Change {
    /// Take this microphone's audio from now on.
    Use(HeapCons<f32>),
    /// Stop mixing a microphone in.
    Silence,
}

/// The machine's audio and its microphone, summed into one stream.
pub struct Mixer {
    changes: mpsc::Sender<Change>,
    /// Set when the engine has been restarted and the room must follow.
    system: mpsc::Sender<HeapCons<f32>>,
    /// Loudest microphone sample of the last block, as `f32` bits, so the page
    /// can show a level without taking a lock on the audio path.
    level: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Mixer {
    /// Start mixing, and hand back the stream a room should be opened on.
    ///
    /// `system` is the engine tap. `rate` and `channels` describe it, and the
    /// microphone is expected to deliver the same — converting it is the
    /// capture side's job, where the device's real format is known.
    pub fn start(
        system: HeapCons<f32>,
        rate: u32,
        channels: u16,
        buffer_ms: u32,
    ) -> (Self, HeapCons<f32>) {
        let channels = channels.max(1) as usize;
        let capacity = (rate as usize * channels * buffer_ms.max(20) as usize) / 1000;
        let (prod, cons) = HeapRb::<f32>::new(capacity.max(BLOCK_FRAMES * channels * 2)).split();

        let (changes_tx, changes_rx) = mpsc::channel();
        let (system_tx, system_rx) = mpsc::channel();
        let level = Arc::new(AtomicU32::new(0));
        let running = Arc::new(AtomicBool::new(true));

        let thread = std::thread::Builder::new()
            .name("room-mixer".into())
            .spawn({
                let level = Arc::clone(&level);
                let running = Arc::clone(&running);
                move || {
                    // This thread feeds a room's ring buffer on the capture's
                    // clock, so it is an audio thread in everything but name:
                    // starve it and the far end hears the gap.
                    multiout_engine::pro_audio();
                    mix(
                        system, system_rx, changes_rx, prod, rate, channels, level, running,
                    )
                }
            })
            .ok();

        (
            Self {
                changes: changes_tx,
                system: system_tx,
                level,
                running,
                thread,
            },
            cons,
        )
    }

    /// Mix this microphone in, or stop mixing one when given `None`.
    pub fn set_microphone(&self, mic: Option<HeapCons<f32>>) {
        let message = match mic {
            Some(cons) => Change::Use(cons),
            None => Change::Silence,
        };
        // A closed channel means the mixer thread has gone, which only happens
        // when the room is being torn down: there is nothing to report.
        let _ = self.changes.send(message);
    }

    /// Follow the engine being restarted, exactly as a room does.
    pub fn replace_system(&self, system: HeapCons<f32>) {
        let _ = self.system.send(system);
    }

    /// Loudest microphone sample of the last block, 0.0..=1.0.
    pub fn mic_level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The mixing thread.
///
/// Paced by the captured audio: a block is taken when one is there, and the
/// microphone is asked for the same amount. Nothing here blocks on a device,
/// so a microphone that stops delivering costs silence rather than the room.
#[allow(clippy::too_many_arguments)]
fn mix(
    mut system: HeapCons<f32>,
    system_changes: mpsc::Receiver<HeapCons<f32>>,
    mic_changes: mpsc::Receiver<Change>,
    mut out: HeapProd<f32>,
    rate: u32,
    channels: usize,
    level: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
) {
    let block = BLOCK_FRAMES * channels;
    let mut captured = vec![0.0f32; block];
    let mut voice = vec![0.0f32; block];
    let mut mic: Option<HeapCons<f32>> = None;
    let backlog = (rate as usize * channels * MIC_BACKLOG_MS as usize) / 1000;

    while running.load(Ordering::Relaxed) {
        // A restarted engine, and a microphone switched on or off. Both are
        // rare, so they are checked here rather than costing anything on the
        // path a block actually takes.
        while let Ok(fresh) = system_changes.try_recv() {
            system = fresh;
            system.clear();
        }
        while let Ok(change) = mic_changes.try_recv() {
            match change {
                Change::Use(cons) => mic = Some(cons),
                Change::Silence => {
                    mic = None;
                    level.store(0f32.to_bits(), Ordering::Relaxed);
                }
            }
        }

        if system.occupied_len() < block {
            std::thread::sleep(Duration::from_millis(1));
            continue;
        }
        let got = system.pop_slice(&mut captured);
        if got < block {
            captured[got..].fill(0.0);
        }

        if let Some(source) = mic.as_mut() {
            // Audio the microphone delivered while nobody was taking it. The
            // newest is what a listener wants; the rest is a delay nobody
            // asked for.
            while source.occupied_len() > backlog {
                let excess = source.occupied_len() - backlog;
                source.skip(excess.min(block));
            }
            let heard = source.pop_slice(&mut voice);
            // Short is normal: the microphone's clock is not this one's, and
            // the difference is a handful of samples that nobody can hear as
            // anything at all.
            if heard < block {
                voice[heard..].fill(0.0);
            }

            let mut peak = 0.0f32;
            for (mixed, spoken) in captured.iter_mut().zip(voice.iter()) {
                peak = peak.max(spoken.abs());
                // Clamped rather than allowed to wrap: past full scale is not
                // loudness, it is a click.
                *mixed = (*mixed + spoken * VOICE_GAIN).clamp(-1.0, 1.0);
            }
            level.store(peak.to_bits(), Ordering::Relaxed);
        }

        // A room that is not draining must not back up into the engine. The
        // newest block is what gets dropped rather than the oldest, because a
        // ring's producer cannot take from the far end — and the room itself
        // starts from the present whenever it finds a backlog, so what is left
        // behind here is discarded there a moment later anyway.
        if out.vacant_len() >= block {
            out.push_slice(&captured);
        }
    }
}

#[cfg(test)]
#[path = "mixer_tests.rs"]
mod tests;
