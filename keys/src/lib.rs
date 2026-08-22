//! Keyboard remapping: layers, per-app profiles, macros and text expansion.
//!
//! The interesting logic lives in [`mapper`], which is pure and fully tested.
//! [`hook`] is a thin Win32 shell around it.

pub mod config;
#[cfg(windows)]
pub mod hook;
pub mod keycode;
pub mod mapper;

pub use config::{Action, KeyConfig, Layer, Profile, Remap};
pub use keycode::{Key, NAMED};
pub use mapper::{Decision, Mapper, Synth};
#[cfg(windows)]
pub use hook::{KeyEngine, Stats, system_double_tap_ms};
