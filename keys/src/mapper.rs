//! The decision engine: given a key event and the current state, what should
//! actually be sent?
//!
//! Deliberately free of any Win32 call so every rule here is unit-testable.
//! The hook module does nothing but feed events in and play `Synth` out.
//!
//! The subtle requirement is symmetry: whatever a key press produced, its
//! release must undo. A layer can be dropped, or the foreground app can change,
//! while a key is still physically held — if the release were re-resolved from
//! current state it would release a different key and strand the first one
//! down. So each press records what it emitted, and the release replays that.

use std::collections::HashMap;

use crate::config::{Action, KeyConfig, Layer, Profile, Remap};
use crate::keycode::Key;

/// A synthetic event for the platform layer to inject.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Synth {
    Down(Key),
    Up(Key),
    /// Type literal text as Unicode.
    Text(String),
}

/// What to do with the key event that was just observed.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Decision {
    /// Hide the original event from the rest of the system.
    pub swallow: bool,
    /// Events to inject in order.
    pub synth: Vec<Synth>,
}

impl Decision {
    /// Let the key through untouched.
    fn passthrough() -> Self {
        Self::default()
    }

    fn swallow() -> Self {
        Self {
            swallow: true,
            synth: Vec::new(),
        }
    }

    fn replace(synth: Vec<Synth>) -> Self {
        Self {
            swallow: true,
            synth,
        }
    }
}

struct ActiveLayer {
    trigger: Key,
    /// Whether any other key was pressed while this layer was held, which
    /// decides tap versus hold on release.
    used: bool,
    /// Captured when the layer activated, so releasing it behaves consistently
    /// even if the profile changed in between.
    tap_sends_original: bool,
    tap_action: Option<Action>,
}

/// A single tap waiting to see whether a second one follows.
struct Pending {
    /// Which key is being held back. Only that key's second tap cancels it,
    /// and only that key's second tap may: another double-tap key pressed in
    /// the meantime has a tap of its own to hold back, and must hand this one
    /// on rather than taking its place.
    key: Key,
    action: Action,
    /// When to give up waiting and fire the single-tap action.
    fire_at: u64,
}

pub struct Mapper {
    config: KeyConfig,
    foreground: Option<String>,
    /// Layer triggers currently held, oldest first.
    layers: Vec<ActiveLayer>,
    /// What each physically-held key emitted when pressed.
    held: HashMap<Key, Action>,
    /// Deferred single tap for a key that also has a double-tap action.
    pending: Option<Pending>,
    /// When each double-tap-capable key was last pressed.
    last_tap: HashMap<Key, u64>,
    /// Advances on every event when the caller does not supply a clock, so
    /// tests and any non-timed use never trip the double-tap window.
    clock: u64,
}

impl Mapper {
    pub fn new(config: KeyConfig) -> Self {
        Self {
            config,
            foreground: None,
            layers: Vec::new(),
            held: HashMap::new(),
            pending: None,
            last_tap: HashMap::new(),
            clock: 0,
        }
    }

    /// Swap the configuration. Keys already held keep their original mapping,
    /// so nothing gets stranded down.
    pub fn set_config(&mut self, config: KeyConfig) {
        self.config = config;
        // Layers are dropped: their trigger may not exist any more. Held keys
        // stay, because `held` already records how to release them.
        self.layers.clear();
    }

    pub fn config(&self) -> &KeyConfig {
        &self.config
    }

    /// Tell the mapper which executable is in the foreground, e.g. `code.exe`.
    pub fn set_foreground(&mut self, exe: Option<String>) {
        self.foreground = exe;
    }

    /// Triggers of the layers currently held, cheapest possible check.
    ///
    /// The hook callback runs on every keystroke and must stay fast: Windows
    /// silently removes a low-level hook whose callback exceeds
    /// `LowLevelHooksTimeout`. So the caller compares these against a cached
    /// copy and only builds display names when they actually change.
    pub fn active_triggers(&self) -> impl ExactSizeIterator<Item = Key> + '_ {
        self.layers.iter().map(|a| a.trigger)
    }

    /// True if the held layers differ from `cached`, without allocating.
    pub fn triggers_differ(&self, cached: &[Key]) -> bool {
        self.layers.len() != cached.len()
            || self.layers.iter().zip(cached).any(|(a, c)| a.trigger != *c)
    }

    /// Names of the layers currently held, for display.
    pub fn active_layer_names(&self) -> Vec<String> {
        let profile = self.profile();
        self.layers
            .iter()
            .map(|a| {
                profile
                    .and_then(|p| p.layers.iter().find(|l| l.trigger == a.trigger))
                    .map(|l| l.name.clone())
                    .unwrap_or_else(|| a.trigger.name())
            })
            .collect()
    }

    fn profile(&self) -> Option<&Profile> {
        self.config.profile_for(self.foreground.as_deref())
    }

    /// The enabled layer triggered by this key in the current profile.
    fn layer_for(&self, key: Key) -> Option<&Layer> {
        self.profile()?
            .layers
            .iter()
            .find(|l| l.enabled && l.trigger == key)
    }

    /// Resolve a key press to the rule that governs it: layers first, most
    /// recently activated one winning, then the profile's base remaps.
    fn resolve_rule(&self, key: Key) -> Option<Remap> {
        let profile = self.profile()?;
        for active in self.layers.iter().rev() {
            let layer = profile
                .layers
                .iter()
                .find(|l| l.enabled && l.trigger == active.trigger);
            if let Some(layer) = layer
                && let Some(r) = layer.remaps.iter().find(|r| r.enabled && r.from == key)
            {
                return Some(r.clone());
            }
        }
        profile
            .remaps
            .iter()
            .find(|r| r.enabled && r.from == key)
            .cloned()
    }

    fn resolve(&self, key: Key) -> Option<Action> {
        self.resolve_rule(key).map(|r| r.to)
    }

    /// Fire a deferred single tap once its window has closed. The platform
    /// layer calls this on a short timer.
    pub fn poll(&mut self, now_ms: u64) -> Vec<Synth> {
        match &self.pending {
            Some(p) if now_ms >= p.fire_at => {
                let synth = tap(&p.action);
                self.pending = None;
                synth
            }
            _ => Vec::new(),
        }
    }

    /// True while a single tap is being held back waiting for a second one.
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Clear the held-back single tap, emitting it unless this key press is
    /// the second half of its own double tap.
    ///
    /// One key's double-tap window closing early because another key was
    /// pressed is the price of a single pending slot. Losing the keystroke is
    /// not: a tap that was swallowed and never replaced is indistinguishable
    /// from a broken keyboard.
    ///
    /// A tap of the same key whose window has already closed is emitted too.
    /// [`Mapper::poll`] would have done it on the next timer tick; doing it
    /// here as well means the tap does not depend on that timer running.
    fn flush_pending(&mut self, key: Key, now_ms: u64) -> Vec<Synth> {
        let Some(p) = self.pending.take() else {
            return Vec::new();
        };
        // Same key, still inside its window: this press is the second tap, and
        // the single-tap action it was holding back is genuinely cancelled.
        // Inclusive, exactly as the double-tap test above is: a press landing
        // on the last millisecond of the window is the second tap.
        if p.key == key && now_ms <= p.fire_at {
            return Vec::new();
        }
        tap(&p.action)
    }

    /// Feed one physical key event in and get back what to do about it.
    ///
    /// Without a real clock, events are treated as far apart, so nothing is
    /// ever mistaken for a double tap.
    pub fn on_key(&mut self, key: Key, down: bool) -> Decision {
        self.clock += 10_000;
        let now = self.clock;
        self.on_key_at(key, down, now)
    }

    /// As [`Mapper::on_key`], with the time the event happened.
    pub fn on_key_at(&mut self, key: Key, down: bool, now_ms: u64) -> Decision {
        if !self.config.enabled {
            // Still clear state, so re-enabling doesn't inherit stale holds.
            self.layers.clear();
            self.held.clear();
            self.pending = None;
            self.last_tap.clear();
            return Decision::passthrough();
        }

        if down {
            self.on_down(key, now_ms)
        } else {
            self.on_up(key)
        }
    }

    fn on_down(&mut self, key: Key, now_ms: u64) -> Decision {
        // A held layer trigger repeating: keep swallowing it.
        if self.layers.iter().any(|a| a.trigger == key) {
            return Decision::swallow();
        }

        // Starting a layer.
        if let Some(layer) = self.layer_for(key) {
            let active = ActiveLayer {
                trigger: key,
                used: false,
                tap_sends_original: layer.tap_sends_original,
                tap_action: layer.tap_action.clone(),
            };
            self.layers.push(active);
            return Decision::swallow();
        }

        // Any other key press means the held layers were used as layers, not
        // tapped — even if the key itself isn't remapped.
        if !key.is_modifier() {
            for a in &mut self.layers {
                a.used = true;
            }
        }

        // A key with a double-tap action can't act until we know whether a
        // second tap is coming, so the first one is held back.
        if let Some(rule) = self.resolve_rule(key)
            && let Some(double) = rule.on_double.clone()
        {
            let window = self.config.double_tap_ms;
            // Windows' tick counter is 32-bit and wraps about every 49 days.
            // Comparing forwards only means a wrap costs one missed double
            // tap rather than firing a spurious one.
            let is_second = self
                .last_tap
                .get(&key)
                .is_some_and(|prev| now_ms >= *prev && now_ms - *prev <= window);

            if is_second {
                self.last_tap.remove(&key);
                // Cancel the held-back single tap — but only if it is this
                // key's. Anybody else's still has to be played out.
                let mut synth = self.flush_pending(key, now_ms);
                synth.extend(tap(&double));
                return Decision::replace(synth);
            }

            self.last_tap.insert(key, now_ms);
            // Whatever was already waiting cannot wait any longer: there is
            // one slot, and this key needs it. Playing it out here rather
            // than dropping it keeps both keystrokes, in the order they were
            // typed.
            let synth = self.flush_pending(key, now_ms);
            self.pending = Some(Pending {
                key,
                action: rule.to.clone(),
                fire_at: now_ms + window,
            });
            return Decision::replace(synth);
        }

        // A repeat of an already-held key: re-emit what it emitted first time,
        // so auto-repeat still works.
        if let Some(action) = self.held.get(&key).cloned() {
            return match press(&action) {
                Some(synth) => Decision::replace(synth),
                None => Decision::swallow(),
            };
        }

        match self.resolve(key) {
            None => Decision::passthrough(),
            Some(action) => {
                self.held.insert(key, action.clone());
                match press(&action) {
                    Some(synth) => Decision::replace(synth),
                    None => Decision::swallow(),
                }
            }
        }
    }

    fn on_up(&mut self, key: Key) -> Decision {
        // Releasing a layer trigger.
        if let Some(pos) = self.layers.iter().position(|a| a.trigger == key) {
            let active = self.layers.remove(pos);
            if !active.used && active.tap_sends_original {
                let action = active
                    .tap_action
                    .clone()
                    .unwrap_or_else(|| Action::key(active.trigger));
                return Decision::replace(tap(&action));
            }
            return Decision::swallow();
        }

        // A double-tap key is emitted as a complete tap, so its physical
        // release has nothing left to do.
        if let Some(rule) = self.resolve_rule(key)
            && rule.on_double.is_some()
        {
            return Decision::swallow();
        }

        // Release whatever this key actually produced when pressed.
        match self.held.remove(&key) {
            None => Decision::passthrough(),
            Some(action) => match release(&action) {
                Some(synth) => Decision::replace(synth),
                None => Decision::swallow(),
            },
        }
    }
}

/// Modifier keys to hold around a remapped key press.
fn modifiers(ctrl: bool, shift: bool, alt: bool, win: bool) -> Vec<Key> {
    use crate::keycode::{VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN};
    let mut v = Vec::new();
    if ctrl {
        v.push(Key(VK_LCONTROL));
    }
    if shift {
        v.push(Key(VK_LSHIFT));
    }
    if alt {
        v.push(Key(VK_LMENU));
    }
    if win {
        v.push(Key(VK_LWIN));
    }
    v
}

/// Events for pressing an action. `None` means emit nothing.
fn press(action: &Action) -> Option<Vec<Synth>> {
    match action {
        Action::Block => None,
        Action::Text { text } => {
            if text.is_empty() {
                None
            } else {
                Some(vec![Synth::Text(text.clone())])
            }
        }
        Action::Key {
            key,
            ctrl,
            shift,
            alt,
            win,
        } => {
            let mods = modifiers(*ctrl, *shift, *alt, *win);
            let mut v: Vec<Synth> = mods.iter().map(|m| Synth::Down(*m)).collect();
            v.push(Synth::Down(*key));
            Some(v)
        }
    }
}

/// Events for releasing an action, mirroring [`press`].
fn release(action: &Action) -> Option<Vec<Synth>> {
    match action {
        // Text is typed once on press; the release has nothing to undo.
        Action::Block | Action::Text { .. } => None,
        Action::Key {
            key,
            ctrl,
            shift,
            alt,
            win,
        } => {
            let mut v = vec![Synth::Up(*key)];
            // Release modifiers in reverse, mirroring the press.
            for m in modifiers(*ctrl, *shift, *alt, *win).into_iter().rev() {
                v.push(Synth::Up(m));
            }
            Some(v)
        }
    }
}

/// A complete press-and-release, used when a layer key is tapped.
fn tap(action: &Action) -> Vec<Synth> {
    let mut v = press(action).unwrap_or_default();
    if let Some(up) = release(action) {
        v.extend(up);
    }
    v
}

#[cfg(test)]
#[path = "mapper_tests.rs"]
mod tests;
