//! Deciding what the audio graph should be doing, given what Windows has.
//!
//! The engine knows how to open devices; it does not know what to do when one
//! disappears, comes back under a different name, or quietly stops calling
//! back. That policy lives here, as pure functions over plain data, so every
//! case can be tested without a sound card: the GUI's supervisor thread feeds
//! in the device list and the engine's health, and carries out the
//! [`Action`]s that come back.
//!
//! Devices are identified the way Windows does it — by endpoint ID — with the
//! display name as a fallback. Names are not stable: plug a USB headset into
//! another port and "Speakers (USB Audio Device)" comes back as
//! "Speakers (2- USB Audio Device)". [`resolve`] sees through that.

use std::time::{Duration, Instant};

/// One output endpoint as currently enumerated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Stable endpoint ID, when Windows gave one.
    pub id: Option<String>,
    /// Display name, e.g. "Speakers (USB Audio Device)".
    pub name: String,
}

/// A device somebody chose, as remembered in the settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Want {
    pub id: Option<String>,
    pub name: String,
}

impl Want {
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            id: None,
            name: name.into(),
        }
    }
}

/// A device name with Windows' per-port instance prefix removed and case
/// folded: "Speakers (2- USB Audio Device)" → "speakers (usb audio device)".
pub fn normalize(name: &str) -> String {
    let lower = name.trim().to_lowercase();
    let mut out = String::with_capacity(lower.len());
    let mut rest = lower.as_str();
    while let Some(open) = rest.find('(') {
        out.push_str(&rest[..=open]);
        rest = &rest[open + 1..];
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && rest[digits..].starts_with("- ") {
            rest = &rest[digits + 2..];
        }
    }
    out.push_str(rest);
    out
}

/// Find a remembered device in the current list.
///
/// By endpoint ID first, then by exact name, then by name with the instance
/// prefix ignored — but only when that last match is unambiguous. Two devices
/// that differ only by prefix are two real devices, and guessing between them
/// would route audio somewhere nobody chose.
pub fn resolve(devices: &[Device], want: &Want) -> Option<usize> {
    if let Some(id) = &want.id
        && let Some(i) = devices.iter().position(|d| d.id.as_ref() == Some(id))
    {
        return Some(i);
    }
    if let Some(i) = devices.iter().position(|d| d.name == want.name) {
        return Some(i);
    }
    let key = normalize(&want.name);
    let mut hits = devices
        .iter()
        .enumerate()
        .filter(|(_, d)| normalize(&d.name) == key);
    match (hits.next(), hits.next()) {
        (Some((i, _)), None) => Some(i),
        _ => None,
    }
}

/// What the running engine looks like right now.
#[derive(Clone, Debug, Default)]
pub struct Observed {
    pub running: bool,
    /// Name of the device being captured, when running.
    pub source: Option<String>,
    /// Names of the outputs the engine is currently feeding.
    pub targets: Vec<String>,
    /// The capture stream reported a fatal error.
    pub capture_failed: Option<String>,
    /// Outputs whose stream failed or stopped calling back, with why.
    pub failed_targets: Vec<(String, String)>,
}

/// One step towards the wanted routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing can be done until a device appears.
    Wait(String),
    /// Open the whole graph. Indices are into the device list given to [`plan`].
    Start { source: usize, targets: Vec<usize> },
    /// Tear the graph down and open it again.
    Restart {
        reason: String,
        source: usize,
        targets: Vec<usize>,
    },
    /// Close the graph: there is nothing it can usefully do.
    Stop(String),
    /// Begin feeding one more output, by its current name.
    Add(String),
    /// Stop feeding one output.
    Remove { name: String, reason: String },
}

/// Work out what to do so that `source` is mirrored to `targets`.
///
/// Best effort, like the app always was: missing outputs are skipped and join
/// later, but with no source or no output at all there is nothing to run.
pub fn plan(source: &Want, targets: &[Want], devices: &[Device], now: &Observed) -> Vec<Action> {
    let Some(src) = resolve(devices, source) else {
        let mut out = Vec::new();
        if now.running {
            out.push(Action::Stop(format!("{} is gone", source.name)));
        }
        out.push(Action::Wait(format!("Waiting for {}", source.name)));
        return out;
    };

    let mut wanted: Vec<usize> = Vec::new();
    for t in targets {
        if let Some(i) = resolve(devices, t)
            && i != src
            && !wanted.contains(&i)
        {
            wanted.push(i);
        }
    }
    if wanted.is_empty() {
        let mut out = Vec::new();
        if now.running {
            out.push(Action::Stop("none of the outputs are connected".into()));
        }
        let names: Vec<&str> = targets.iter().map(|t| t.name.as_str()).collect();
        out.push(Action::Wait(if names.is_empty() {
            "No outputs chosen".into()
        } else {
            format!("Waiting for {}", names.join(", "))
        }));
        return out;
    }

    if !now.running {
        return vec![Action::Start {
            source: src,
            targets: wanted,
        }];
    }

    let src_name = &devices[src].name;
    let reason = if let Some(why) = &now.capture_failed {
        Some(format!("capture from {src_name} failed: {why}"))
    } else if now.source.as_deref() != Some(src_name.as_str()) {
        Some(format!("the source is now {src_name}"))
    } else {
        None
    };
    if let Some(reason) = reason {
        return vec![Action::Restart {
            reason,
            source: src,
            targets: wanted,
        }];
    }

    let wanted_names: Vec<&str> = wanted.iter().map(|&i| devices[i].name.as_str()).collect();
    let mut out = Vec::new();
    for (name, why) in &now.failed_targets {
        out.push(Action::Remove {
            name: name.clone(),
            reason: why.clone(),
        });
    }
    for name in &now.targets {
        let failed = now.failed_targets.iter().any(|(n, _)| n == name);
        if !failed && !wanted_names.contains(&name.as_str()) {
            out.push(Action::Remove {
                name: name.clone(),
                reason: "it is no longer connected".into(),
            });
        }
    }
    for name in wanted_names {
        let healthy = now.targets.iter().any(|t| t == name)
            && !now.failed_targets.iter().any(|(n, _)| n == name);
        if !healthy {
            out.push(Action::Add(name.to_string()));
        }
    }
    out
}

/// Retry pacing for one thing that keeps failing: 0.5 s, 1 s, 2 s … 30 s.
///
/// There is no give-up point. A headset that takes five minutes to appear
/// after boot should still be playing when it does.
#[derive(Clone, Debug, Default)]
pub struct Backoff {
    failures: u32,
    next: Option<Instant>,
}

impl Backoff {
    pub const FIRST: Duration = Duration::from_millis(500);
    pub const MAX: Duration = Duration::from_secs(30);

    pub fn ready(&self, now: Instant) -> bool {
        self.next.is_none_or(|t| now >= t)
    }

    /// Record a failure; returns how long until the next attempt.
    pub fn failed(&mut self, now: Instant) -> Duration {
        self.failures = self.failures.saturating_add(1);
        let shift = (self.failures - 1).min(16);
        let delay = Self::FIRST.saturating_mul(1 << shift).min(Self::MAX);
        self.next = Some(now + delay);
        delay
    }

    pub fn succeeded(&mut self) {
        *self = Self::default();
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }
}

#[cfg(test)]
#[path = "supervisor_tests.rs"]
mod tests;
