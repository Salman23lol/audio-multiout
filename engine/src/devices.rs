//! Device enumeration, selection and config negotiation.

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, SampleFormat, SupportedStreamConfig};

pub struct Entry {
    pub device: Device,
    /// Windows' endpoint ID. Survives renames and reboots, unlike the name.
    pub id: Option<String>,
    pub name: String,
    pub is_default: bool,
}

/// All active output (render) endpoints, in a stable order.
pub fn output_devices() -> Result<Vec<Entry>> {
    let host = cpal::default_host();
    let default_id = host.default_output_device().and_then(|d| d.id().ok());

    let mut out = Vec::new();
    for device in host.output_devices().context("enumerating output devices")? {
        let name = device
            .description()
            .map(|d| d.name().to_owned())
            .unwrap_or_else(|_| "<unnamed device>".into());
        let id = device.id().ok();
        let is_default = match (&default_id, &id) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
        out.push(Entry {
            device,
            id: id.map(|i| i.to_string()),
            name,
            is_default,
        });
    }

    if out.is_empty() {
        return Err(anyhow!("no output devices found"));
    }
    Ok(out)
}

/// Pick a playback config for a target device, preferring one that already
/// runs at the source sample rate so no rate conversion is needed at all.
pub fn choose_output_config(device: &Device, want_rate: u32) -> Result<SupportedStreamConfig> {
    let default = device
        .default_output_config()
        .context("querying default output config")?;

    if default.sample_rate() == want_rate {
        return Ok(default);
    }

    // Look for a range that covers the source rate, preferring f32 and the
    // channel count the device already defaults to.
    let mut best: Option<SupportedStreamConfig> = None;
    if let Ok(ranges) = device.supported_output_configs() {
        for range in ranges {
            if want_rate < range.min_sample_rate() || want_rate > range.max_sample_rate() {
                continue;
            }
            let Some(cfg) = range.try_with_sample_rate(want_rate) else {
                continue;
            };
            let better = match &best {
                None => true,
                Some(cur) => score(&cfg, &default) > score(cur, &default),
            };
            if better {
                best = Some(cfg);
            }
        }
    }

    Ok(best.unwrap_or(default))
}

fn score(cfg: &SupportedStreamConfig, default: &SupportedStreamConfig) -> i32 {
    let mut s = 0;
    if cfg.sample_format() == SampleFormat::F32 {
        s += 2;
    }
    if cfg.channels() == default.channels() {
        s += 1;
    }
    s
}

/// Turn a user selector into a device index. Digits are taken as an index into
/// [`output_devices`]; anything else is matched case-insensitively against
/// device names and must identify exactly one device.
///
/// Names matter because indices are not stable: they shift the moment a
/// headset is plugged in or unplugged.
pub fn resolve(entries: &[Entry], sel: &str) -> Result<usize> {
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    resolve_names(&names, sel)
}

/// [`resolve`] over bare names, so the matching rules can be tested without
/// real devices.
pub(crate) fn resolve_names(names: &[&str], sel: &str) -> Result<usize> {
    let sel = sel.trim();
    if sel.is_empty() {
        return Err(anyhow!("empty device selector"));
    }

    if sel.chars().all(|c| c.is_ascii_digit()) {
        let i: usize = sel.parse().context("invalid device index")?;
        if i >= names.len() {
            return Err(anyhow!("index {i} out of range (0..{})", names.len()));
        }
        return Ok(i);
    }

    let needle = sel.to_lowercase();
    let hits: Vec<usize> = names
        .iter()
        .enumerate()
        .filter(|(_, e)| e.to_lowercase().contains(&needle))
        .map(|(i, _)| i)
        .collect();

    match hits.len() {
        1 => Ok(hits[0]),
        0 => Err(anyhow!("no output device matches \"{sel}\" (try --list)")),
        _ => {
            let matched: Vec<&str> = hits.iter().map(|&i| names[i]).collect();
            Err(anyhow!(
                "\"{sel}\" matches {} devices: {}. Be more specific, or use an index.",
                hits.len(),
                matched.join(", ")
            ))
        }
    }
}

impl Entry {
    /// The format Windows currently uses for this endpoint.
    pub fn default_config(&self) -> Result<SupportedStreamConfig> {
        self.device
            .default_output_config()
            .context("querying default output config")
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_names;
    const N: [&str; 3] = ["Speakers (Realtek)", "Headphones (WH-1000XM4)", "Headset (Realtek)"];

    #[test]
    fn index_and_bounds() {
        assert_eq!(resolve_names(&N, " 1 ").unwrap(), 1);
        assert!(resolve_names(&N, "3").is_err());
        assert!(resolve_names(&N, "  ").is_err());
    }
    #[test]
    fn name_match_is_case_insensitive_and_unique() {
        assert_eq!(resolve_names(&N, "wh-1000").unwrap(), 1);
        assert!(resolve_names(&N, "nothing").is_err());
        let e = resolve_names(&N, "realtek").unwrap_err().to_string();
        assert!(e.contains("matches 2 devices") && e.contains("Speakers") && e.contains("Headset"));
    }
}
