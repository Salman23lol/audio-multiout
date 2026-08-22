//! What the user configured: profiles, layers and the actions keys map to.

use serde::{Deserialize, Serialize};

use crate::keycode::Key;

/// What a remapped key should do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    /// Press another key, optionally with modifiers held.
    Key {
        key: Key,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        shift: bool,
        #[serde(default)]
        alt: bool,
        #[serde(default)]
        win: bool,
    },
    /// Type literal text. Sent as Unicode, so it does not depend on the
    /// user's keyboard layout.
    Text { text: String },
    /// Swallow the key and do nothing. Useful for disabling a key you keep
    /// hitting by accident.
    Block,
}

impl Action {
    /// A plain key press with no modifiers.
    pub fn key(key: Key) -> Self {
        Action::Key {
            key,
            ctrl: false,
            shift: false,
            alt: false,
            win: false,
        }
    }
}

/// One key's mapping within a profile or layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remap {
    pub from: Key,
    pub to: Action,
    /// Fired instead of `to` when the key is tapped twice quickly.
    ///
    /// Setting this delays the single-tap action by the double-tap window,
    /// because until that window closes there is no way to know which one the
    /// user meant. Keys without it stay instant.
    #[serde(default)]
    pub on_double: Option<Action>,
    /// Lets a mapping be parked without losing how it was configured.
    #[serde(default = "yes")]
    pub enabled: bool,
}

/// A hold-to-activate layer: while `trigger` is held, `remaps` apply on top of
/// the profile's base remaps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layer {
    pub name: String,
    pub trigger: Key,
    /// If true, tapping the trigger without pressing anything else sends the
    /// trigger's original key. Lets CapsLock be both a layer key and Escape.
    #[serde(default)]
    pub tap_sends_original: bool,
    /// What the trigger sends on a tap, when `tap_sends_original` is set and
    /// you want something other than the trigger itself.
    #[serde(default)]
    pub tap_action: Option<Action>,
    #[serde(default)]
    pub remaps: Vec<Remap>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

/// A set of mappings, optionally scoped to particular applications.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    /// Executable names this profile applies to, e.g. `code.exe`. Matched
    /// case-insensitively against the foreground window's process. Empty means
    /// this is the fallback profile, used when nothing else matches.
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default)]
    pub remaps: Vec<Remap>,
    #[serde(default)]
    pub layers: Vec<Layer>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

impl Profile {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            apps: Vec::new(),
            remaps: Vec::new(),
            layers: Vec::new(),
            enabled: true,
        }
    }

    /// True when this profile applies to everything not claimed by another.
    pub fn is_fallback(&self) -> bool {
        self.apps.is_empty()
    }

    fn matches(&self, exe: &str) -> bool {
        self.apps
            .iter()
            .any(|a| a.trim().eq_ignore_ascii_case(exe.trim()))
    }
}

/// The whole keyboard configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub profiles: Vec<Profile>,
    /// How close two taps must be to count as a double tap. Zero means
    /// "whatever Windows is set to", which is what most fingers expect.
    #[serde(default = "default_double_tap_ms")]
    pub double_tap_ms: u64,
}

fn default_double_tap_ms() -> u64 {
    250
}

impl Default for KeyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            profiles: Vec::new(),
            double_tap_ms: default_double_tap_ms(),
        }
    }
}

impl KeyConfig {
    /// The profile that applies to the given foreground executable.
    ///
    /// App-specific profiles win over the fallback, and the first match wins so
    /// that ordering in the UI is meaningful. Disabled profiles are skipped
    /// entirely, including as a fallback.
    pub fn profile_for(&self, exe: Option<&str>) -> Option<&Profile> {
        if let Some(exe) = exe
            && let Some(p) = self
                .profiles
                .iter()
                .find(|p| p.enabled && !p.is_fallback() && p.matches(exe))
        {
            return Some(p);
        }
        self.profiles.iter().find(|p| p.enabled && p.is_fallback())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, apps: &[&str]) -> Profile {
        Profile {
            apps: apps.iter().map(|a| a.to_string()).collect(),
            ..Profile::new(name)
        }
    }

    #[test]
    fn app_specific_profile_beats_the_fallback() {
        let cfg = KeyConfig {
            double_tap_ms: 250,
            enabled: true,
            profiles: vec![profile("Default", &[]), profile("Editor", &["code.exe"])],
        };
        assert_eq!(cfg.profile_for(Some("code.exe")).unwrap().name, "Editor");
        assert_eq!(cfg.profile_for(Some("chrome.exe")).unwrap().name, "Default");
    }

    #[test]
    fn app_matching_ignores_case() {
        let cfg = KeyConfig {
            double_tap_ms: 250,
            enabled: true,
            profiles: vec![profile("Editor", &["Code.exe"])],
        };
        assert_eq!(cfg.profile_for(Some("CODE.EXE")).unwrap().name, "Editor");
    }

    #[test]
    fn unknown_app_with_no_fallback_maps_nothing() {
        let cfg = KeyConfig {
            double_tap_ms: 250,
            enabled: true,
            profiles: vec![profile("Editor", &["code.exe"])],
        };
        assert!(cfg.profile_for(Some("chrome.exe")).is_none());
        assert!(cfg.profile_for(None).is_none());
    }

    #[test]
    fn disabled_profiles_are_skipped_entirely() {
        let mut editor = profile("Editor", &["code.exe"]);
        editor.enabled = false;
        let cfg = KeyConfig {
            double_tap_ms: 250,
            enabled: true,
            profiles: vec![editor, profile("Default", &[])],
        };
        // Falls through to the fallback rather than using the disabled one.
        assert_eq!(cfg.profile_for(Some("code.exe")).unwrap().name, "Default");

        let mut only = profile("Default", &[]);
        only.enabled = false;
        let cfg = KeyConfig {
            double_tap_ms: 250,
            enabled: true,
            profiles: vec![only],
        };
        assert!(cfg.profile_for(Some("anything.exe")).is_none());
    }

    #[test]
    fn first_matching_profile_wins_so_ui_order_means_something() {
        let cfg = KeyConfig {
            double_tap_ms: 250,
            enabled: true,
            profiles: vec![profile("First", &["app.exe"]), profile("Second", &["app.exe"])],
        };
        assert_eq!(cfg.profile_for(Some("app.exe")).unwrap().name, "First");
    }

    #[test]
    fn config_survives_a_json_round_trip() {
        let cfg = KeyConfig {
            double_tap_ms: 250,
            enabled: true,
            profiles: vec![Profile {
                apps: vec!["code.exe".into()],
                remaps: vec![Remap {
                    on_double: None,
                    enabled: true,
                    from: crate::keycode::Key::parse("CapsLock").unwrap(),
                    to: Action::key(crate::keycode::Key::parse("LeftCtrl").unwrap()),
                }],
                layers: vec![Layer {
                    name: "Nav".into(),
                    trigger: crate::keycode::Key::parse("CapsLock").unwrap(),
                    tap_sends_original: true,
                    tap_action: Some(Action::Text {
                        text: "hello".into(),
                    }),
                    remaps: vec![Remap {
                        on_double: None,
                        enabled: true,
                        from: crate::keycode::Key::parse("H").unwrap(),
                        to: Action::key(crate::keycode::Key::parse("Left").unwrap()),
                    }],
                    enabled: true,
                }],
                ..Profile::new("Editor")
            }],
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert_eq!(serde_json::from_str::<KeyConfig>(&json).unwrap(), cfg);
        // Keys are stored by name, so the file stays readable and hand-editable.
        assert!(json.contains("CapsLock"), "{json}");
    }
}
