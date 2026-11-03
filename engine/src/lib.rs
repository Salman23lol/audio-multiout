//! Mirror one Windows output device's audio to several others.
//!
//! Windows exposes *loopback capture*: an output device can be opened for
//! reading, handing back exactly what is being mixed to it. That is the
//! source. Each captured block is copied into one lock-free ring buffer per
//! target device, and each target's playback callback drains its own buffer.
//!
//! See [`resample`] for why draining is not just a memcpy: every device runs
//! on its own clock and they drift apart.

pub mod devices;
pub mod dsp;
pub mod engine;
pub mod input;
pub mod playback;
pub mod realtime;
pub mod resample;
pub mod supervisor;
pub mod sync;

pub use devices::{Entry, output_devices};
pub use dsp::{BANDS_HZ, EqSettings, Equalizer};
pub use engine::{Engine, EngineConfig, Health, Snapshot, Tap, TargetHealth, TargetInfo, TargetSnapshot};
pub use playback::{Playback, PlaybackInfo};
pub use realtime::{boost_process, pro_audio};

/// Buffer depth used when a caller doesn't specify one.
pub const DEFAULT_LATENCY_MS: u32 = 80;
