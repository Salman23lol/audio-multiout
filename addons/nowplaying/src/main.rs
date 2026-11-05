//! Now Playing: Windows' own "what is playing" (the media overlay the volume
//! keys show) read through GlobalSystemMediaTransportControls, and the
//! controls to go with it.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use chill_addon_sdk::{Env, Value, json, serve};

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
            })
        }

        pub fn act(&self, what: &str) -> Result<(), String> {
            let s = self.session().ok_or("nothing is playing")?;
            let op = match what {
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
                    m.act(what)?;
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
