//! Now Playing: Windows' own "what is playing" (the media overlay the volume
//! keys show) read through GlobalSystemMediaTransportControls, and the
//! controls to go with it.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use chill_addon_sdk::{Env, Value, json, serve};

/// Seconds into the track -> 100ns ticks, clamped to the timeline [start, end]
/// (an unknown end, 0, only clamps at the start). NaN/negative become the start.
#[cfg_attr(not(windows), allow(dead_code))]
fn seconds_to_ticks(secs: f64, start: i64, end: i64) -> i64 {
    let t = if secs.is_finite() { (secs * 10_000_000.0).round().clamp(i64::MIN as f64, i64::MAX as f64) as i64 } else { 0 };
    let t = t.max(start);
    if end > start { t.min(end) } else { t }
}

#[cfg(windows)]
mod media {
    use base64::Engine;
    use chill_addon_sdk::{Value, json};
    use windows::Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    };
    use windows::Storage::Streams::{DataReader, IRandomAccessStreamReference};

    pub struct Media {
        manager: Manager,
        /// The artwork of the last track, so the page is not sent the same
        /// picture every second.
        art_key: String,
        art: Option<String>,
    }

    fn wait<T: windows::core::RuntimeType + 'static>(op: windows_future::IAsyncOperation<T>) -> windows::core::Result<T> {
        op.join()
    }

    impl Media {
        pub fn new() -> windows::core::Result<Self> {
            Ok(Self { manager: wait(Manager::RequestAsync()?)?, art_key: String::new(), art: None })
        }

        fn session(&self) -> Option<Session> {
            self.manager.GetCurrentSession().ok()
        }

        fn read_art(r: &IRandomAccessStreamReference) -> windows::core::Result<String> {
            let stream = wait(r.OpenReadAsync()?)?;
            let size = stream.Size()? as u32;
            let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
            reader.LoadAsync(size)?.join()?;
            let mut buf = vec![0u8; size as usize];
            reader.ReadBytes(&mut buf)?;
            let mime = if buf.starts_with(&[0x89, b'P', b'N', b'G']) { "image/png" } else { "image/jpeg" };
            Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(buf)))
        }

        pub fn state(&mut self) -> Value {
            let Some(s) = self.session() else { return json!({ "playing": false, "title": null }) };
            let app = s.SourceAppUserModelId().map(|h| h.to_string()).unwrap_or_default();
            let props = s.TryGetMediaPropertiesAsync().and_then(wait).ok();
            let title = props.as_ref().and_then(|p| p.Title().ok()).map(|h| h.to_string()).unwrap_or_default();
            let artist = props.as_ref().and_then(|p| p.Artist().ok()).map(|h| h.to_string()).unwrap_or_default();
            let album = props.as_ref().and_then(|p| p.AlbumTitle().ok()).map(|h| h.to_string()).unwrap_or_default();
            let key = format!("{app}|{title}|{artist}");
            if key != self.art_key {
                self.art_key = key;
                self.art = props.as_ref().and_then(|p| p.Thumbnail().ok()).and_then(|t| Self::read_art(&t).ok());
            }
            let playing = s.GetPlaybackInfo().and_then(|i| i.PlaybackStatus()).map(|st| st == Status::Playing).unwrap_or(false);
            let tl = s.GetTimelineProperties().ok();
            let ticks = |t: Option<windows::Foundation::TimeSpan>| t.map(|t| t.Duration as f64 / 10_000_000.0).unwrap_or(0.0);
            json!({
                "playing": playing,
                "title": if title.is_empty() { Value::Null } else { Value::String(title) },
                "artist": artist,
                "album": album,
                "app": pretty_app(&app),
                "art": self.art,
                "position": ticks(tl.as_ref().and_then(|t| t.Position().ok())),
                "duration": ticks(tl.as_ref().and_then(|t| t.EndTime().ok())),
                "can_seek": s.GetPlaybackInfo().and_then(|i| i.Controls()).and_then(|c| c.IsPlaybackPositionEnabled()).unwrap_or(false),
            })
        }

        pub fn act(&self, what: &str, position: Option<f64>) -> Result<(), String> {
            let s = self.session().ok_or("nothing is playing")?;
            let op = match what {
                "seek" => {
                    let can = s.GetPlaybackInfo().and_then(|i| i.Controls()).and_then(|c| c.IsPlaybackPositionEnabled()).unwrap_or(false);
                    if !can { return Err("this player does not support seeking".into()); }
                    let secs = position.ok_or("seek needs a position")?;
                    let dur = s.GetTimelineProperties().ok().and_then(|t| t.EndTime().ok()).map(|t| t.Duration).unwrap_or(0);
                    let start = s.GetTimelineProperties().ok().and_then(|t| t.StartTime().ok()).map(|t| t.Duration).unwrap_or(0);
                    let ticks = super::seconds_to_ticks(secs, start, dur);
                    let ok = wait(s.TryChangePlaybackPositionAsync(ticks).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
                    return if ok { Ok(()) } else { Err("the player refused to seek".into()) };
                }
                "toggle" => s.TryTogglePlayPauseAsync(),
                "next" => s.TrySkipNextAsync(),
                "previous" => s.TrySkipPreviousAsync(),
                other => return Err(format!("unknown control {other}")),
            }
            .map_err(|e| e.to_string())?;
            wait(op).map(|_| ()).map_err(|e| e.to_string())
        }
    }

    /// "Spotify.exe" / "SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify" → "Spotify".
    fn pretty_app(id: &str) -> String {
        let last = id.rsplit('!').next().unwrap_or(id);
        let base = last.trim_end_matches(".exe").trim_end_matches(".EXE");
        match base.to_ascii_lowercase().as_str() {
            "msedge" => "Edge".into(),
            "chrome" => "Chrome".into(),
            "firefox" => "Firefox".into(),
            "opera" => "Opera".into(),
            _ => base.to_string(),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::pretty_app;

        #[test]
        fn exe_suffix_and_browsers() {
            assert_eq!(pretty_app("Spotify.exe"), "Spotify");
            assert_eq!(pretty_app("MSEDGE.EXE"), "Edge");
            assert_eq!(pretty_app("chrome.exe"), "Chrome");
            assert_eq!(pretty_app("firefox"), "Firefox");
            assert_eq!(pretty_app("opera.exe"), "Opera");
        }

        #[test]
        fn store_app_ids_use_the_part_after_bang() {
            assert_eq!(pretty_app("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"), "Spotify");
            assert_eq!(pretty_app(""), "");
        }
    }
}

fn main() {
    let env = Env::from_args();
    #[cfg(windows)]
    {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let mut media = media::Media::new().ok();
        serve(&env, |method, params| {
            let m = media.as_mut().ok_or("Windows media controls are not available on this PC")?;
            match method {
                "state" => Ok(m.state()),
                "control" => {
                    let what = params.get("action").and_then(Value::as_str).unwrap_or("");
                    let pos = params.get("position").and_then(Value::as_f64);
                    m.act(what, pos)?;
                    Ok(Value::Null)
                }
                "summary" => {
                    let s = m.state();
                    let text = s.get("title").and_then(Value::as_str).map(|t| t.to_string()).unwrap_or_else(|| "Nothing playing".into());
                    Ok(json!({ "running": true, "text": text }))
                }
                other => Err(format!("unknown method {other}")),
            }
        });
    }
    #[cfg(not(windows))]
    serve(&env, |_, _| Err("Windows only".into()));
}

#[cfg(test)]
mod seek_tests {
    use super::seconds_to_ticks;

    #[test]
    fn converts_and_clamps() {
        assert_eq!(seconds_to_ticks(1.5, 0, 100_000_000), 15_000_000);
        assert_eq!(seconds_to_ticks(-3.0, 0, 100_000_000), 0);
        assert_eq!(seconds_to_ticks(99.0, 0, 100_000_000), 100_000_000);
        assert_eq!(seconds_to_ticks(f64::NAN, 5, 100), 5);
        assert_eq!(seconds_to_ticks(7.0, 0, 0), 70_000_000);
    }
}
