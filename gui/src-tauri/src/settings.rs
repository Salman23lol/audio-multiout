//! Remembered configuration, stored as JSON in the app config directory.
//!
//! Devices are recorded by name, never by list position: indices shift the
//! moment a headset is plugged in or unplugged, and a setting that is reloaded
//! days later must survive that.

use std::path::PathBuf;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tauri::Manager;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Device to capture from. `None` means "whatever is default at the time".
    pub source: Option<String>,
    pub targets: Vec<String>,
    pub latency_ms: u32,
    /// Launch the app when Windows starts.
    pub start_with_windows: bool,
    /// Begin mirroring as soon as the app launches.
    pub auto_mirror: bool,
    /// Launch straight to the tray, without showing the window.
    pub start_hidden: bool,
    /// Which look the interface uses.
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Equalisation applied to everything captured.
    #[serde(default)]
    pub eq: multiout_engine::EqSettings,
    /// Saved equaliser setups, by the name somebody gave them.
    ///
    /// The whole chain, not just the ten band gains: a setup that gets the
    /// bass right and then loses its ambience and compression on being
    /// recalled is not the setup that was saved. Ordered by name, because a
    /// list of presets that reshuffles itself every time one is added is
    /// harder to use than an alphabetical one.
    #[serde(default)]
    pub eq_presets: BTreeMap<String, multiout_engine::EqSettings>,
    /// Whether the first-run walkthrough has been finished or skipped. Absent
    /// from an older settings file, which is exactly right: an existing user
    /// gets the walkthrough once, then never again.
    #[serde(default)]
    pub onboarded: bool,
    /// Per-device volume, mute and delay, keyed by device name. Kept separate
    /// from `targets` so older config files still load unchanged.
    #[serde(default)]
    pub target_settings: BTreeMap<String, TargetSetting>,
    /// Rendezvous server for rooms reached over the internet, as "host:port".
    /// Empty means nobody has set one up, which is a state the rooms page has
    /// to say out loud — there is no default server to quietly send traffic
    /// through.
    #[serde(default)]
    pub rendezvous_server: String,
    /// Ask GitHub for the newest release when the app starts.
    ///
    /// On by default, because an app that also ships as a loose exe has no
    /// other way of telling you it is out of date. Turning it off means
    /// nothing here ever touches the network unless a button was pressed.
    #[serde(default = "yes")]
    pub check_updates: bool,
    /// The room this machine hosts: its name, and the key that opens it.
    ///
    /// Kept between runs because an invite is something you give people, and a
    /// key that changed every time the room was reopened would make every
    /// invite ever sent stop working — including on an ordinary restart. The
    /// room being closed is not the room being different.
    ///
    /// It is a secret, and it is on disk in the clear. That is a deliberate
    /// trade: anybody who can read this file can already read the settings of
    /// an app running as you, and the alternative is an invite that expires
    /// every time the app does. **New key** on the rooms page replaces it,
    /// which is the answer if one gets out.
    #[serde(default)]
    pub room_name: String,
    #[serde(default)]
    pub room_key: String,
    /// Where the floating room panel was last left, in logical pixels. Absent
    /// until somebody moves it, which is what leaves "the corner" as the
    /// answer for everybody who never does.
    #[serde(default)]
    pub mini_x: Option<f64>,
    #[serde(default)]
    pub mini_y: Option<f64>,
}

/// What one output remembers between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TargetSetting {
    pub gain: f32,
    pub muted: bool,
    /// Extra delay, for lining a device up against a slower one.
    pub delay_ms: u32,
}

impl Default for TargetSetting {
    fn default() -> Self {
        Self {
            gain: 1.0,
            muted: false,
            delay_ms: 0,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            source: None,
            targets: Vec::new(),
            latency_ms: multiout_engine::DEFAULT_LATENCY_MS,
            start_with_windows: false,
            auto_mirror: false,
            start_hidden: false,
            theme: default_theme(),
            eq: multiout_engine::EqSettings::default(),
            eq_presets: BTreeMap::new(),
            onboarded: false,
            target_settings: BTreeMap::new(),
            rendezvous_server: String::new(),
            check_updates: yes(),
            room_name: String::new(),
            room_key: String::new(),
            mini_x: None,
            mini_y: None,
        }
    }
}

fn default_theme() -> String {
    "midnight".to_string()
}

/// The default for a flag that is on unless somebody turned it off. Named for
/// what it answers rather than what it returns, because that is how it reads
/// at the `serde(default = ...)` that uses it.
fn yes() -> bool {
    true
}

/// Where this copy of the app keeps its settings.
///
/// Normally the roaming profile. `MULTIOUT_CONFIG_DIR` overrides it, which is
/// how a second copy can be run against its own configuration — for testing,
/// or from a stick — without touching the settings of the copy somebody is
/// actually using. Without this a test build silently adopts the real one's
/// devices, hooks and startup entries.
pub fn config_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("MULTIOUT_CONFIG_DIR") {
        let dir = PathBuf::from(dir);
        if !dir.as_os_str().is_empty() {
            return Some(dir);
        }
    }
    app.path().app_config_dir().ok()
}

fn path(app: &tauri::AppHandle) -> Option<PathBuf> {
    let dir = config_dir(app)?;
    Some(dir.join("settings.json"))
}

/// Read saved settings, falling back to defaults on anything unreadable —
/// a corrupt file should never stop the app from starting.
///
/// The byte-order mark is stripped first. JSON has no place for one and
/// `serde_json` refuses a file that begins with it, but plenty of things write
/// one anyway — PowerShell's `Out-File -Encoding utf8` among them — and the
/// fallback below is silent. Without this, one redirect into settings.json
/// quietly resets the theme, the remembered devices, every per-device gain and
/// the first-run flag, and says nothing about having done so.
pub fn load(app: &tauri::AppHandle) -> Settings {
    let Some(p) = path(app) else {
        return Settings::default();
    };
    let Ok(text) = std::fs::read_to_string(&p) else {
        return Settings::default();
    };
    serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default()
}

pub fn save(app: &tauri::AppHandle, s: &Settings) -> Result<(), String> {
    let p = path(app).ok_or("no config directory available")?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    }
    let text = serde_json::to_string_pretty(s).map_err(|e| e.to_string())?;
    write_atomically(&p, &text)
}

/// Replace a file's contents in one step, or leave it exactly as it was.
///
/// Writing in place truncates first and fills afterwards, which leaves a
/// window — small, but hit often enough by an app that saves on every slider
/// and every window move — where settings.json is a half-written file. What
/// [`load`] then does with it is fall back to defaults, silently: the theme,
/// the remembered devices, every per-device gain and the first-run flag all
/// go, for a machine that lost power or was told to shut down at the wrong
/// moment. The same failure the byte-order mark caused, arrived at from the
/// other end.
///
/// Writing beside the file and renaming over it cannot half-succeed. On
/// Windows the rename replaces the destination, so the old file survives
/// until the new one is complete on disk.
fn write_atomically(path: &std::path::Path, text: &str) -> Result<(), String> {
    let temp = path.with_extension("json.new");
    std::fs::write(&temp, text).map_err(|e| format!("writing {}: {e}", temp.display()))?;
    std::fs::rename(&temp, path).map_err(|e| {
        // Nothing was replaced, so the previous settings are still there. The
        // half-written file beside them is not wanted either way.
        let _ = std::fs::remove_file(&temp);
        format!("replacing {}: {e}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::{Settings, default_theme};

    /// The parse `load` does, without the file or the app handle.
    fn parse(text: &str) -> Settings {
        serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap_or_default()
    }

    #[test]
    fn a_byte_order_mark_does_not_silently_reset_every_setting() {
        let json = r#"{"theme":"synthwave","onboarded":true,"latency_ms":120}"#;
        let clean = parse(json);
        let bommed = parse(&format!("\u{feff}{json}"));
        assert_eq!(clean.theme, "synthwave");
        assert_eq!(bommed.theme, clean.theme);
        assert!(bommed.onboarded);
        assert_eq!(bommed.latency_ms, 120);
    }

    #[test]
    fn genuinely_broken_json_still_falls_back_rather_than_panicking() {
        assert_eq!(parse("{not json at all").theme, default_theme());
    }

    #[test]
    fn a_save_replaces_the_file_whole_or_not_at_all() {
        let dir = std::env::temp_dir().join("multiout-settings-atomicity");
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("settings.json");
        std::fs::write(&file, r#"{"theme":"nord"}"#).expect("seed");

        super::write_atomically(&file, r#"{"theme":"synthwave"}"#).expect("save");
        assert_eq!(parse(&std::fs::read_to_string(&file).unwrap()).theme, "synthwave");

        // Nothing is left beside it for the next save to trip over.
        assert!(!file.with_extension("json.new").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A settings file written before rooms remembered anything must still
    /// load. Every field here is `#[serde(default)]` for exactly this reason,
    /// and the cost of getting it wrong is somebody's whole configuration
    /// silently reverting to defaults after an update.
    #[test]
    fn an_older_settings_file_still_loads() {
        let older = r#"{
            "source": "Speakers",
            "targets": ["Headphones"],
            "latency_ms": 80,
            "theme": "midnight"
        }"#;
        let read: Settings = serde_json::from_str(older).expect("it should load");
        assert_eq!(read.source.as_deref(), Some("Speakers"));
        assert_eq!(read.latency_ms, 80);
        // Nothing was remembered, which is how the first room gets a new key.
        assert!(read.room_key.is_empty());
        assert!(read.room_name.is_empty());
    }

    /// The whole point of keeping the key: an invite is something you gave
    /// somebody, and it has to still work tomorrow.
    #[test]
    fn a_rooms_key_survives_being_written_down() {
        let settings = Settings {
            room_name: "Living room".into(),
            room_key: multiout_net::crypto::RoomKey::generate()
                .expect("randomness")
                .to_text(),
            ..Settings::default()
        };

        let text = serde_json::to_string(&settings).expect("it should write");
        let read: Settings = serde_json::from_str(&text).expect("it should load");

        assert_eq!(read.room_name, "Living room");
        assert_eq!(read.room_key, settings.room_key);
        // And it is still a key, not merely a string that came back.
        multiout_net::crypto::RoomKey::parse(&read.room_key).expect("it should still parse");
    }

    /// A key nobody chose is a key nobody can guess, and two machines must
    /// never mint the same one.
    #[test]
    fn a_minted_key_is_not_a_guessable_one() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..50 {
            let key = multiout_net::crypto::RoomKey::generate()
                .expect("randomness")
                .to_text();
            assert!(seen.insert(key), "two rooms minted the same key");
        }
    }
}
