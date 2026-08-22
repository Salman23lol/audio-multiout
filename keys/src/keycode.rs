//! Key identity: the stable names used in config files and the UI, and their
//! Windows virtual-key codes.
//!
//! Config stores names rather than numbers so a saved profile stays readable
//! and survives edits by hand.

use serde::{Deserialize, Serialize};

/// A physical key, identified by its Windows virtual-key code.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Key(pub u16);

impl Key {
    pub fn code(self) -> u16 {
        self.0
    }

    /// Canonical name, e.g. `CapsLock`. Falls back to `VK_<hex>` for keys the
    /// table doesn't name, so an unusual keyboard can still be configured.
    pub fn name(self) -> String {
        NAMED
            .iter()
            .find(|(_, code)| *code == self.0)
            .map(|(n, _)| (*n).to_string())
            .unwrap_or_else(|| format!("VK_{:02X}", self.0))
    }

    /// Parse a name produced by [`Key::name`]. Case-insensitive.
    pub fn parse(s: &str) -> Option<Key> {
        let s = s.trim();
        if let Some(hex) = s.strip_prefix("VK_").or_else(|| s.strip_prefix("vk_")) {
            return u16::from_str_radix(hex, 16).ok().map(Key);
        }
        NAMED
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(s))
            .map(|(_, c)| Key(*c))
    }

    /// True for the eight modifier keys, which are tracked rather than remapped
    /// into layers.
    pub fn is_modifier(self) -> bool {
        matches!(
            self.0,
            VK_LSHIFT
                | VK_RSHIFT
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_LMENU
                | VK_RMENU
                | VK_LWIN
                | VK_RWIN
        )
    }
}

impl Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.name())
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Key::parse(&s).ok_or_else(|| serde::de::Error::custom(format!("unknown key \"{s}\"")))
    }
}

// Virtual-key codes used directly elsewhere in the crate.
pub const VK_BACK: u16 = 0x08;
pub const VK_TAB: u16 = 0x09;
pub const VK_RETURN: u16 = 0x0D;
pub const VK_CAPITAL: u16 = 0x14;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_SPACE: u16 = 0x20;
pub const VK_LSHIFT: u16 = 0xA0;
pub const VK_RSHIFT: u16 = 0xA1;
pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_RCONTROL: u16 = 0xA3;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_RMENU: u16 = 0xA5;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RWIN: u16 = 0x5C;

/// Every key the UI offers by name, grouped roughly as they sit on a keyboard.
/// Order matters: it is the order shown in the picker.
pub const NAMED: &[(&str, u16)] = &[
    // Row 0
    ("Escape", VK_ESCAPE),
    ("F1", 0x70),
    ("F2", 0x71),
    ("F3", 0x72),
    ("F4", 0x73),
    ("F5", 0x74),
    ("F6", 0x75),
    ("F7", 0x76),
    ("F8", 0x77),
    ("F9", 0x78),
    ("F10", 0x79),
    ("F11", 0x7A),
    ("F12", 0x7B),
    ("F13", 0x7C),
    ("F14", 0x7D),
    ("F15", 0x7E),
    ("F16", 0x7F),
    ("F17", 0x80),
    ("F18", 0x81),
    ("F19", 0x82),
    ("F20", 0x83),
    ("F21", 0x84),
    ("F22", 0x85),
    ("F23", 0x86),
    ("F24", 0x87),
    // Number row
    ("Backtick", 0xC0),
    ("1", 0x31),
    ("2", 0x32),
    ("3", 0x33),
    ("4", 0x34),
    ("5", 0x35),
    ("6", 0x36),
    ("7", 0x37),
    ("8", 0x38),
    ("9", 0x39),
    ("0", 0x30),
    ("Minus", 0xBD),
    ("Equals", 0xBB),
    ("Backspace", VK_BACK),
    // Letters
    ("A", 0x41),
    ("B", 0x42),
    ("C", 0x43),
    ("D", 0x44),
    ("E", 0x45),
    ("F", 0x46),
    ("G", 0x47),
    ("H", 0x48),
    ("I", 0x49),
    ("J", 0x4A),
    ("K", 0x4B),
    ("L", 0x4C),
    ("M", 0x4D),
    ("N", 0x4E),
    ("O", 0x4F),
    ("P", 0x50),
    ("Q", 0x51),
    ("R", 0x52),
    ("S", 0x53),
    ("T", 0x54),
    ("U", 0x55),
    ("V", 0x56),
    ("W", 0x57),
    ("X", 0x58),
    ("Y", 0x59),
    ("Z", 0x5A),
    // Punctuation
    ("LeftBracket", 0xDB),
    ("RightBracket", 0xDD),
    ("Backslash", 0xDC),
    ("Semicolon", 0xBA),
    ("Quote", 0xDE),
    ("Comma", 0xBC),
    ("Period", 0xBE),
    ("Slash", 0xBF),
    // Control keys
    ("Tab", VK_TAB),
    ("CapsLock", VK_CAPITAL),
    ("Enter", VK_RETURN),
    ("Space", VK_SPACE),
    ("LeftShift", VK_LSHIFT),
    ("RightShift", VK_RSHIFT),
    ("LeftCtrl", VK_LCONTROL),
    ("RightCtrl", VK_RCONTROL),
    ("LeftAlt", VK_LMENU),
    ("RightAlt", VK_RMENU),
    ("LeftWin", VK_LWIN),
    ("RightWin", VK_RWIN),
    ("Menu", 0x5D),
    // Navigation
    ("Insert", 0x2D),
    ("Delete", 0x2E),
    ("Home", 0x24),
    ("End", 0x23),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("Up", 0x26),
    ("Down", 0x28),
    ("Left", 0x25),
    ("Right", 0x27),
    // Numpad
    ("Numpad0", 0x60),
    ("Numpad1", 0x61),
    ("Numpad2", 0x62),
    ("Numpad3", 0x63),
    ("Numpad4", 0x64),
    ("Numpad5", 0x65),
    ("Numpad6", 0x66),
    ("Numpad7", 0x67),
    ("Numpad8", 0x68),
    ("Numpad9", 0x69),
    ("NumpadMultiply", 0x6A),
    ("NumpadAdd", 0x6B),
    ("NumpadSubtract", 0x6D),
    ("NumpadDecimal", 0x6E),
    ("NumpadDivide", 0x6F),
    ("NumLock", 0x90),
    // Misc
    ("PrintScreen", 0x2C),
    ("ScrollLock", 0x91),
    ("Pause", 0x13),
    // Media and browser keys, common remap targets
    ("VolumeMute", 0xAD),
    ("VolumeDown", 0xAE),
    ("VolumeUp", 0xAF),
    ("MediaNext", 0xB0),
    ("MediaPrev", 0xB1),
    ("MediaStop", 0xB2),
    ("MediaPlayPause", 0xB3),
    ("BrowserBack", 0xA6),
    ("BrowserForward", 0xA7),
    ("BrowserRefresh", 0xA8),
    ("BrowserHome", 0xAC),
    ("LaunchMail", 0xB4),
    ("LaunchCalculator", 0xB7),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for (name, code) in NAMED {
            let k = Key(*code);
            assert_eq!(
                Key::parse(name),
                Some(k),
                "{name} should parse to {code:#04X}"
            );
            // The name we print must parse back to the same key. It need not be
            // the same string, since a code can have more than one spelling.
            assert_eq!(Key::parse(&k.name()), Some(k), "round trip for {name}");
        }
    }

    #[test]
    fn every_name_is_unique() {
        let mut seen = std::collections::HashSet::new();
        for (name, _) in NAMED {
            assert!(seen.insert(name.to_lowercase()), "duplicate name {name}");
        }
    }

    #[test]
    fn parsing_is_case_insensitive_and_trims() {
        assert_eq!(Key::parse("capslock"), Key::parse("CapsLock"));
        assert_eq!(Key::parse("  F5  "), Key::parse("F5"));
    }

    #[test]
    fn unnamed_keys_survive_as_hex() {
        let odd = Key(0x1234);
        assert_eq!(odd.name(), "VK_1234");
        assert_eq!(Key::parse("VK_1234"), Some(odd));
    }

    #[test]
    fn unknown_names_are_rejected_rather_than_guessed() {
        assert_eq!(Key::parse("NotAKey"), None);
        assert_eq!(Key::parse(""), None);
    }

    #[test]
    fn modifiers_are_recognised() {
        assert!(Key::parse("LeftCtrl").unwrap().is_modifier());
        assert!(Key::parse("RightWin").unwrap().is_modifier());
        assert!(!Key::parse("CapsLock").unwrap().is_modifier());
        assert!(!Key::parse("A").unwrap().is_modifier());
    }
}
