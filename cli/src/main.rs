//! Command-line front end for the mirror engine.

use std::io::{IsTerminal, Write};

use anyhow::{Context, Result, anyhow, bail};
use multiout_engine::devices::{self, Entry};
use multiout_engine::{DEFAULT_LATENCY_MS, Engine, EngineConfig};

/// A chosen device, still unresolved: `sel` is either an index from --list or
/// a piece of the device name.
struct Target {
    sel: String,
    gain: f32,
}

struct Args {
    list: bool,
    source: Option<String>,
    targets: Vec<Target>,
    latency_ms: u32,
    gain: f32,
}

fn main() {
    if let Err(e) = run() {
        eprintln!("\nerror: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args = parse_args()?;
    let entries = devices::output_devices()?;

    if args.list {
        print_devices(&entries);
        return Ok(());
    }

    let (source_sel, targets) = match (args.source, args.targets.is_empty()) {
        (Some(s), false) => (s, args.targets),
        _ => {
            print_devices(&entries);
            interactive_select(&entries, args.gain)?
        }
    };

    if targets.is_empty() {
        bail!("no target devices selected");
    }

    let source = devices::resolve(&entries, &source_sel).context("resolving source device")?;
    let mut resolved = Vec::new();
    for t in &targets {
        let index = devices::resolve(&entries, &t.sel).context("resolving target device")?;
        resolved.push((index, t.gain));
    }

    let engine = Engine::start(EngineConfig {
        // The CLI has no EQ controls; it mirrors the audio untouched.
        eq: Default::default(),
        source,
        targets: resolved,
        latency_ms: args.latency_ms,
    })?;

    println!(
        "\nsource (loopback): {}\n  {} Hz, {} ch",
        engine.source_name(),
        engine.source_rate(),
        engine.source_channels()
    );
    println!("\ntargets:");
    for t in engine.targets() {
        println!(
            "  {}\n       {} Hz, {} ch, {}, gain {:.2}{}",
            t.name,
            t.sample_rate,
            t.channels,
            t.sample_format,
            t.gain,
            if t.rate_converted {
                "  (rate converted)"
            } else {
                ""
            }
        );
    }

    if let Some(fault) = engine.fault() {
        eprintln!("\nwarning: {fault}");
    }
    println!(
        "\nrunning at ~{} ms buffer. play something on the source device.\npress Ctrl+C to stop.\n",
        args.latency_ms
    );

    monitor(&engine)
}

/// Print a live level meter, plus a status line whenever a counter moves.
fn monitor(engine: &Engine) -> ! {
    let on_terminal = std::io::stdout().is_terminal();
    let (mut prev_dropped, mut prev_gaps) = (0u64, 0u64);
    let mut prev_underruns: Vec<u64> = Vec::new();
    let mut prev_bar_line = String::new();
    let mut ticks_since_status = 0u32;

    loop {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        let snap = engine.snapshot();
        prev_underruns.resize(snap.targets.len(), 0);

        let bars: Vec<String> = snap
            .targets
            .iter()
            .map(|t| format!("{} {}", short_name(&t.name), meter(t.peak)))
            .collect();
        let bar_line = bars.join("  |  ");

        if on_terminal {
            // Redraw one line in place, so hours of monitoring do not scroll.
            print!("\r[audio] {bar_line}");
            let _ = std::io::stdout().flush();
        } else if bar_line != prev_bar_line {
            println!("[audio] {bar_line}");
            prev_bar_line = bar_line;
        }

        if let Some(fault) = engine.fault() {
            if on_terminal {
                println!();
            }
            eprintln!("[fault] {fault}");
        }

        ticks_since_status += 1;
        if ticks_since_status < 5 {
            continue;
        }
        ticks_since_status = 0;

        let mut line = String::new();
        let mut changed = snap.dropped != prev_dropped || snap.gaps != prev_gaps;
        for (i, t) in snap.targets.iter().enumerate() {
            if t.underruns != prev_underruns[i] {
                changed = true;
                prev_underruns[i] = t.underruns;
            }
            if t.underruns > 0 {
                line.push_str(&format!("  {}: {} rebuffers", t.name, t.underruns));
            }
        }
        if changed {
            if on_terminal {
                println!();
            }
            println!(
                "[status] {} frames dropped, {} source gaps{line}",
                snap.dropped, snap.gaps
            );
        }
        prev_dropped = snap.dropped;
        prev_gaps = snap.gaps;
    }
}

/// Device names are long and repetitive; keep the meter readable.
fn short_name(name: &str) -> String {
    let n: String = name.chars().take(20).collect();
    format!("{n:<20}")
}

/// A ten-cell bar plus dBFS, so silence is obvious at a glance.
fn meter(peak: f32) -> String {
    if peak <= 0.0 {
        return format!("{:10} silent", "");
    }
    let db = 20.0 * peak.log10();
    // -60 dB .. 0 dB across ten cells.
    let filled = (((db + 60.0) / 60.0) * 10.0).round().clamp(0.0, 10.0) as usize;
    let bar: String = "#".repeat(filled) + &".".repeat(10 - filled);
    format!("{bar} {db:>5.1} dB")
}

fn print_devices(entries: &[Entry]) {
    println!("output devices:");
    for (i, e) in entries.iter().enumerate() {
        let rate = e
            .default_config()
            .map(|c| format!("{} Hz, {} ch", c.sample_rate(), c.channels()))
            .unwrap_or_else(|_| "unavailable".into());
        println!(
            "  [{i}] {}{}\n       {rate}",
            e.name,
            if e.is_default { "  (default)" } else { "" }
        );
    }
}

fn interactive_select(entries: &[Entry], gain: f32) -> Result<(String, Vec<Target>)> {
    let default_idx = entries.iter().position(|e| e.is_default).unwrap_or(0);

    let source = prompt(&format!(
        "\nsource device to capture (Enter for [{default_idx}] default): "
    ))?;
    let source = source.trim();
    let source = if source.is_empty() {
        default_idx.to_string()
    } else {
        source.to_string()
    };

    let targets = prompt("target devices, comma separated (e.g. 1,2,3): ")?;
    let targets = parse_targets(targets.trim(), gain)?;
    Ok((source, targets))
}

fn prompt(msg: &str) -> Result<String> {
    use std::io::BufRead;
    print!("{msg}");
    std::io::stdout().flush().ok();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line)
}

/// Accepts indices or name fragments (`1,realtek`) with optional per-device
/// gain after a colon (`1,realtek:0.5`). Split on the last colon so a device
/// name that itself contains one still works.
fn parse_targets(s: &str, default_gain: f32) -> Result<Vec<Target>> {
    let mut out = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (sel, gain) = match part.rsplit_once(':') {
            Some((sel, g)) if g.trim().parse::<f32>().is_ok() => {
                (sel.trim(), g.trim().parse().unwrap())
            }
            _ => (part, default_gain),
        };
        if sel.is_empty() {
            bail!("empty device selector in \"{part}\"");
        }
        out.push(Target {
            sel: sel.to_string(),
            gain,
        });
    }
    Ok(out)
}

fn parse_args() -> Result<Args> {
    let mut args = Args {
        list: false,
        source: None,
        targets: Vec::new(),
        latency_ms: DEFAULT_LATENCY_MS,
        gain: 1.0,
    };
    let mut raw = std::env::args().skip(1);
    let mut targets_raw: Option<String> = None;

    while let Some(a) = raw.next() {
        match a.as_str() {
            "--list" | "-l" => args.list = true,
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }
            "--source" | "-s" => {
                args.source = Some(raw.next().ok_or_else(|| anyhow!("--source needs a value"))?);
            }
            "--targets" | "-t" => {
                targets_raw = Some(raw.next().ok_or_else(|| anyhow!("--targets needs a value"))?);
            }
            "--latency" => {
                let v = raw.next().ok_or_else(|| anyhow!("--latency needs a value"))?;
                args.latency_ms = v.parse().context("invalid --latency")?;
            }
            "--gain" | "-g" => {
                let v = raw.next().ok_or_else(|| anyhow!("--gain needs a value"))?;
                args.gain = v.parse().context("invalid --gain")?;
            }
            other => bail!("unknown argument \"{other}\" (try --help)"),
        }
    }

    if args.latency_ms < 10 || args.latency_ms > 2000 {
        bail!("--latency must be between 10 and 2000 ms");
    }
    if let Some(t) = targets_raw {
        args.targets = parse_targets(&t, args.gain)?;
    }
    Ok(args)
}

fn print_help() {
    println!(
        "audio-multiout - play Windows audio through several output devices at once

USAGE:
  audio-multiout                       interactive device picker
  audio-multiout --list                list output devices with their index
  audio-multiout -s 0 -t 1,2,3,4       capture device 0, mirror to 1,2,3,4
  audio-multiout -s fxsound -t usb,realtek     select devices by name

A device is either an index from --list or part of its name. Names are safer
in a saved shortcut: indices shift when a headset is plugged in or unplugged.

OPTIONS:
  -l, --list             list output devices and exit
  -s, --source <d>       device to capture from (normally your default output)
  -t, --targets <list>   comma separated devices; per-device gain as \"usb:0.5\"
  -g, --gain <f>         default gain for all targets (1.0 = unchanged)
      --latency <ms>     buffer depth, 10-2000 (default {DEFAULT_LATENCY_MS})
  -h, --help             show this help

NOTE: the source device keeps playing normally on its own - it is the audio
being mirrored. Pick it as a target and it will be skipped."
    );
}
