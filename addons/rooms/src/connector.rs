//! The "internet connector": internet rooms ride on Tailscale. This module
//! downloads, installs (elevated, silent), starts and signs it in on a worker
//! thread, and exposes pollable progress. The UI never names the product.

use std::io::{BufRead, BufReader};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chill_addon_sdk::{Value, json};

use crate::{hidden, is_tailscale_ip, tailscale_exe};

pub const MSI_URL: &str = "https://pkgs.tailscale.com/stable/tailscale-setup-latest-amd64.msi";
/// Anything smaller than this is an error page, not an installer.
const MIN_MSI_BYTES: u64 = 1_000_000;
/// How long to wait for the user to sign in before giving up.
const LOGIN_WAIT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage { Idle, Downloading, Installing, Starting, WaitingLogin, Ready, Error }

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::Idle => "idle", Stage::Downloading => "downloading", Stage::Installing => "installing",
            Stage::Starting => "starting", Stage::WaitingLogin => "waiting_login", Stage::Ready => "ready", Stage::Error => "error",
        }
    }
}

#[derive(Default)]
struct Inner {
    stage: Option<Stage>,
    error: Option<String>,
    auth_url: Option<String>,
    working: bool,
}

/// What `tailscale status --json` says, reduced to what we need.
#[derive(Debug, Default, PartialEq)]
pub struct Backend {
    pub state: String,
    pub auth_url: Option<String>,
    pub ip: Option<Ipv4Addr>,
}

impl Backend {
    pub fn running(&self) -> bool { self.state == "Running" && self.ip.is_some() }
    pub fn needs_login(&self) -> bool { matches!(self.state.as_str(), "NeedsLogin" | "NeedsMachineAuth") || self.auth_url.is_some() }
}

/// Parse `tailscale status --json`.
pub fn parse_status(text: &str) -> Option<Backend> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let state = v.get("BackendState")?.as_str()?.to_string();
    let auth_url = v.get("AuthURL").and_then(Value::as_str).filter(|s| s.starts_with("https://")).map(str::to_string);
    let ips = v.get("TailscaleIPs").or_else(|| v.get("Self").and_then(|s| s.get("TailscaleIPs")));
    let ip = ips.and_then(Value::as_array).into_iter().flatten()
        .filter_map(|x| x.as_str()?.parse::<Ipv4Addr>().ok()).find(|ip| is_tailscale_ip(*ip));
    Some(Backend { state, auth_url, ip })
}

/// The sign-in link in CLI output ("To authenticate, visit:\n\n\thttps://login.tailscale.com/a/...").
pub fn find_auth_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|w| w.trim_matches(|c: char| "\"'<>()[],.".contains(c)))
        .find(|w| w.starts_with("https://") && (w.contains("/a/") || w.contains("login")))
        .map(str::to_string)
}

/// Friendly text for an msiexec / ShellExecute failure code.
pub fn install_error(code: u32) -> String {
    match code {
        1223 | 1602 => "Windows permission was declined. Click the button again and choose Yes when Windows asks.".into(),
        1618 => "Another installation is running. Wait for it to finish, then try again.".into(),
        1603 => "The installer failed (error 1603). Restart the PC and try again.".into(),
        c => format!("The installer stopped with error {c}."),
    }
}

/// Run `tailscale status --json`, giving up after a few seconds.
pub fn backend() -> Option<Backend> {
    let exe = tailscale_exe()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let o = hidden(exe).args(["status", "--json"]).stdin(Stdio::null()).output();
        let _ = tx.send(o.ok().and_then(|o| parse_status(&String::from_utf8_lossy(&o.stdout))));
    });
    rx.recv_timeout(Duration::from_secs(5)).ok().flatten()
}

pub fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = hidden("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
    }
}

#[derive(Clone, Default)]
pub struct Connector { inner: Arc<Mutex<Inner>> }

impl Connector {
    fn set(&self, f: impl FnOnce(&mut Inner)) { f(&mut self.inner.lock().unwrap_or_else(|e| e.into_inner())); }

    pub fn auth_url(&self) -> Option<String> { self.inner.lock().ok()?.auth_url.clone() }

    pub fn status(&self) -> (Value, Option<Ipv4Addr>) {
        let installed = tailscale_exe().is_some();
        let b = if installed { backend() } else { None };
        let (stage, error, auth, working) = {
            let i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            (i.stage, i.error.clone(), i.auth_url.clone(), i.working)
        };
        let connected = b.as_ref().is_some_and(Backend::running);
        // Friends can only get in when Windows Firewall lets rooms.exe accept
        // connections, so "ready" also needs the allow rule.
        let firewall = !connected || firewall_rule_exists();
        let running = connected && firewall;
        let ip = b.as_ref().and_then(|b| b.ip).filter(|_| connected);
        let needs_login = installed && !running && b.as_ref().map(Backend::needs_login).unwrap_or(false);
        let stage = if running { Stage::Ready } else { match stage { Some(s) if working || s == Stage::Error => s, _ => Stage::Idle } };
        (json!({
            "stage": stage.name(), "error": if stage == Stage::Error { error } else { None },
            "installed": installed, "running": running, "needs_login": needs_login, "needs_firewall": connected && !firewall,
            "ip": ip.map(|i| i.to_string()), "working": working,
            "has_login_page": auth.or_else(|| b.and_then(|b| b.auth_url)).is_some(),
        }), ip)
    }

    /// Start setup on a worker thread; returns immediately.
    pub fn setup(&self, dir: PathBuf) -> Result<(), String> {
        {
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if i.working { return Ok(()) }
            i.working = true; i.error = None; i.auth_url = None; i.stage = Some(Stage::Starting);
        }
        let me = self.clone();
        std::thread::Builder::new().name("connector-setup".into()).spawn(move || {
            let r = me.run(&dir);
            me.set(|i| {
                i.working = false;
                match r { Ok(()) => { i.stage = Some(Stage::Ready); i.error = None; } Err(e) => { i.stage = Some(Stage::Error); i.error = Some(e); } }
            });
        }).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn run(&self, dir: &Path) -> Result<(), String> {
        if tailscale_exe().is_none() {
            self.set(|i| i.stage = Some(Stage::Downloading));
            let msi = download(dir)?;
            self.set(|i| i.stage = Some(Stage::Installing));
            install(dir, Some(&msi), !firewall_rule_exists())?;
            let t = Instant::now();
            while tailscale_exe().is_none() {
                if t.elapsed() > Duration::from_secs(30) { return Err("The installer finished but the internet connector was not found.".into()) }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        else if !firewall_rule_exists() {
            // Already installed: still let friends in, with one prompt.
            self.set(|i| i.stage = Some(Stage::Installing));
            install(dir, None, true)?;
        }
        self.set(|i| i.stage = Some(Stage::Starting));
        if backend().is_some_and(|b| b.running()) { return Ok(()) }
        let exe = tailscale_exe().ok_or("the internet connector is missing")?;
        // `up --unattended` keeps it running when nobody is signed in to
        // Windows; it prints the sign-in link and waits until sign-in is done.
        let mut child = hidden(&exe).args(["up", "--unattended"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())
            .spawn().map_err(|e| format!("could not start the internet connector: {e}"))?;
        let found: Arc<Mutex<Option<String>>> = Arc::default();
        let last: Arc<Mutex<String>> = Arc::default();
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
            let (found, last) = (found.clone(), last.clone());
            std::thread::spawn(move || for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if let Some(u) = find_auth_url(&line) { *found.lock().unwrap_or_else(|e| e.into_inner()) = Some(u); }
                else if !line.trim().is_empty() { *last.lock().unwrap_or_else(|e| e.into_inner()) = line.trim().to_string(); }
            });
        }
        let t = Instant::now();
        let mut opened: Option<String> = None;
        let result = loop {
            std::thread::sleep(Duration::from_millis(700));
            let b = backend();
            if b.as_ref().is_some_and(Backend::running) { break Ok(()) }
            let url = found.lock().ok().and_then(|f| f.clone()).or_else(|| b.and_then(|b| b.auth_url));
            if let Some(u) = url {
                if opened.as_deref() != Some(&u) {
                    open_url(&u);
                    opened = Some(u.clone());
                    self.set(|i| { i.auth_url = Some(u); i.stage = Some(Stage::WaitingLogin); });
                }
            }
            if let Ok(Some(st)) = child.try_wait() {
                if !st.success() && opened.is_none() {
                    let msg = last.lock().map(|l| l.clone()).unwrap_or_default();
                    break Err(if msg.is_empty() { "The internet connector could not start.".into() } else { format!("The internet connector could not start: {msg}") });
                }
            }
            if t.elapsed() > LOGIN_WAIT { break Err("Sign-in was not finished in time. Click the button to try again.".into()) }
        };
        let _ = child.kill();
        result
    }
}

fn download(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let msi = dir.join("connector-setup.msi");
    let _ = std::fs::remove_file(&msi);
    let o = hidden("curl.exe").args(["-fsSL", "--retry", "2", "-o"]).arg(&msi).arg(MSI_URL)
        .stdin(Stdio::null()).output().map_err(|e| format!("could not start the download: {e}"))?;
    if !o.status.success() {
        return Err(format!("The download failed - check your internet connection. ({})", String::from_utf8_lossy(&o.stderr).trim()));
    }
    let len = std::fs::metadata(&msi).map(|m| m.len()).unwrap_or(0);
    if len < MIN_MSI_BYTES { return Err("The download was incomplete - try again.".into()) }
    Ok(msi)
}

pub const FIREWALL_RULE: &str = "Audio Chill Rooms";

pub fn firewall_rule_exists() -> bool {
    hidden("netsh").args(["advfirewall", "firewall", "show", "rule"]).arg(format!("name={FIREWALL_RULE}"))
        .stdin(Stdio::null()).output().map(|o| o.status.success()).unwrap_or(false)
}

/// Names of inbound BLOCK rules for exactly `exe` in the text of
/// `netsh advfirewall firewall show rule name=all dir=in verbose`.
/// (Windows creates these when the "allow access" prompt is cancelled.)
pub fn parse_block_rules(text: &str, exe: &Path) -> Vec<String> {
    let want = exe.display().to_string().to_lowercase();
    let mut out = Vec::new();
    let mut flush = |name: &mut Option<String>, block: &mut bool, prog: &mut bool| {
        if let Some(n) = name.take() { if *block && *prog && !out.contains(&n) { out.push(n) } }
        *block = false; *prog = false;
    };
    let (mut name, mut block, mut prog) = (None::<String>, false, false);
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let (k, v) = (k.trim().to_lowercase(), v.trim());
        match k.as_str() {
            "rule name" => { flush(&mut name, &mut block, &mut prog); name = Some(v.to_string()); }
            "action" => block = v.eq_ignore_ascii_case("block"),
            "program" => prog = v.to_lowercase() == want,
            _ => {}
        }
    }
    flush(&mut name, &mut block, &mut prog);
    out
}

/// Inbound block rules for this rooms.exe.
pub fn block_rules() -> Vec<String> {
    let Ok(exe) = std::env::current_exe() else { return Vec::new() };
    hidden("netsh").args(["advfirewall", "firewall", "show", "rule", "name=all", "dir=in", "verbose"])
        .stdin(Stdio::null()).output()
        .map(|o| parse_block_rules(&String::from_utf8_lossy(&o.stdout), &exe)).unwrap_or_default()
}

/// "ok" | "missing" | "blocked" for incoming joins to rooms.exe.
pub fn firewall_state() -> (&'static str, Vec<String>) {
    let blocks = block_rules();
    if !blocks.is_empty() { ("blocked", blocks) }
    else if !firewall_rule_exists() { ("missing", blocks) }
    else { ("ok", blocks) }
}

/// Whether a connected (non-Tailscale, non-virtual) network is classed Public,
/// from lines of "alias|category".
pub fn parse_public(text: &str) -> bool {
    text.lines().filter_map(|l| l.trim().split_once('|')).any(|(alias, cat)| {
        let a = alias.to_lowercase();
        cat.trim().eq_ignore_ascii_case("public") && !a.contains("tailscale") && !a.starts_with("vethernet") && !a.contains("virtualbox")
    })
}

pub fn network_public() -> bool {
    hidden("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command",
        "Get-NetConnectionProfile | ForEach-Object { $_.InterfaceAlias + '|' + $_.NetworkCategory }"])
        .stdin(Stdio::null()).output().map(|o| parse_public(&String::from_utf8_lossy(&o.stdout))).unwrap_or(false)
}

/// Elevated: add the allow rules and delete `blocks` (block rules for this exe).
pub fn fix_firewall(dir: &Path, blocks: &[String]) -> Result<(), String> { install_with(dir, None, true, blocks) }

/// The elevated script: install the connector (when `msi` is given) and add
/// inbound allow rules for rooms.exe, under a single permission prompt.
#[cfg(test)]
pub fn setup_script(msi: Option<&Path>, exe: &Path, firewall: bool) -> String { setup_script_with(msi, exe, firewall, &[]) }

pub fn setup_script_with(msi: Option<&Path>, exe: &Path, firewall: bool, blocks: &[String]) -> String {
    let mut s = String::from("@echo off\r\nset RC=0\r\n");
    for b in blocks {
        // Only rules for this exact program, so same-named rules elsewhere stay.
        s += &format!("netsh advfirewall firewall delete rule name=\"{}\" dir=in program=\"{}\" >nul\r\n", b.replace('"', ""), exe.display());
    }
    if let Some(m) = msi {
        s += &format!("msiexec.exe /i \"{}\" /quiet /norestart TS_NOLAUNCH=true\r\nset RC=%ERRORLEVEL%\r\n", m.display());
    }
    if firewall {
        for proto in ["TCP", "UDP"] {
            s += &format!("netsh advfirewall firewall add rule name=\"{FIREWALL_RULE}\" dir=in action=allow program=\"{}\" protocol={proto} profile=private,domain enable=yes >nul\r\n", exe.display());
            // The connector's adapter is often classed as a public network.
            s += &format!("netsh advfirewall firewall add rule name=\"{FIREWALL_RULE}\" dir=in action=allow program=\"{}\" protocol={proto} profile=public remoteip=100.64.0.0/10 enable=yes >nul\r\n", exe.display());
        }
    }
    s += "exit /b %RC%\r\n";
    s
}

#[cfg(windows)]
fn install(dir: &Path, msi: Option<&Path>, firewall: bool) -> Result<(), String> { install_with(dir, msi, firewall, &[]) }

#[cfg(windows)]
fn install_with(dir: &Path, msi: Option<&Path>, firewall: bool, blocks: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let script = dir.join("setup.cmd");
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(&script, setup_script_with(msi, &exe, firewall, blocks)).map_err(|e| e.to_string())?;
    run_elevated("cmd.exe", &format!("/c \"\"{}\"\"", script.display()))
}

#[cfg(windows)]
fn run_elevated(program: &str, args: &str) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
    use windows::core::PCWSTR;
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let verb = w("runas");
    let file = w(program);
    let params = w(args);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: PCWSTR(verb.as_ptr()), lpFile: PCWSTR(file.as_ptr()), lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    // SAFETY: every pointer in `info` outlives the call.
    if let Err(e) = unsafe { ShellExecuteExW(&mut info) } {
        let code = (e.code().0 as u32) & 0xFFFF;
        return Err(install_error(code));
    }
    if info.hProcess.is_invalid() { return Err("The installer did not start.".into()) }
    let mut code = 0u32;
    // SAFETY: hProcess is a valid process handle we own until CloseHandle.
    unsafe {
        let waited = WaitForSingleObject(info.hProcess, INFINITE);
        let ok = waited == WAIT_OBJECT_0 && GetExitCodeProcess(info.hProcess, &mut code).is_ok();
        let _ = CloseHandle(info.hProcess);
        if !ok { return Err("Lost track of the installer.".into()) }
    }
    match code { 0 | 3010 | 1641 => Ok(()), c => Err(install_error(c)) }
}

#[cfg(not(windows))]
fn install(_d: &Path, _m: Option<&Path>, _f: bool) -> Result<(), String> { Err("internet rooms need Windows".into()) }
#[cfg(not(windows))]
fn install_with(_d: &Path, _m: Option<&Path>, _f: bool, _b: &[String]) -> Result<(), String> { Err("needs Windows".into()) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_running() {
        let j = r#"{"Version":"1.76","BackendState":"Running","AuthURL":"","TailscaleIPs":["100.101.2.3","fd7a:115c:a1e0::1"],"Self":{}}"#;
        let b = parse_status(j).unwrap();
        assert!(b.running());
        assert!(!b.needs_login());
        assert_eq!(b.ip, Some("100.101.2.3".parse().unwrap()));
    }

    #[test]
    fn status_needs_login() {
        let j = "\u{feff}{\"BackendState\":\"NeedsLogin\",\"AuthURL\":\"https://login.tailscale.com/a/abc123\",\"TailscaleIPs\":null}";
        let b = parse_status(j).unwrap();
        assert!(!b.running());
        assert!(b.needs_login());
        assert_eq!(b.auth_url.as_deref(), Some("https://login.tailscale.com/a/abc123"));
    }

    #[test]
    fn status_ip_from_self_and_filtered() {
        let j = r#"{"BackendState":"Running","Self":{"TailscaleIPs":["10.0.0.1","100.64.9.9"]}}"#;
        assert_eq!(parse_status(j).unwrap().ip, Some("100.64.9.9".parse().unwrap()));
        let j = r#"{"BackendState":"Running","TailscaleIPs":["100.200.0.1"]}"#;
        assert!(!parse_status(j).unwrap().running());
        assert!(parse_status("failed to connect to local tailscaled").is_none());
        assert_eq!(parse_status(r#"{"BackendState":"Stopped"}"#).unwrap().state, "Stopped");
    }

    #[test]
    fn auth_url_from_cli_text() {
        let t = "\nTo authenticate, visit:\n\n\thttps://login.tailscale.com/a/1a2b3c4d\n\n";
        assert_eq!(find_auth_url(t).as_deref(), Some("https://login.tailscale.com/a/1a2b3c4d"));
        assert_eq!(find_auth_url("Success."), None);
        assert_eq!(find_auth_url("see http://example.com/a/x"), None);
    }

    #[test]
    fn script_installs_and_opens_firewall() {
        let s = setup_script(Some(Path::new("C:\\d\\c.msi")), Path::new("C:\\a\\rooms.exe"), true);
        assert!(s.contains("msiexec.exe /i \"C:\\d\\c.msi\" /quiet /norestart"));
        assert!(s.contains("program=\"C:\\a\\rooms.exe\" protocol=TCP profile=private,domain"));
        assert!(s.contains("protocol=UDP"));
        assert!(s.contains("remoteip=100.64.0.0/10"));
        let s = setup_script(None, Path::new("x.exe"), false);
        assert!(!s.contains("msiexec") && !s.contains("netsh"));
    }

    #[test]
    fn block_rules_for_this_exe_only() {
        let t = "\r\nRule Name:                            rooms.exe\r\n----------\r\nEnabled:   Yes\r\nDirection: In\r\nProfiles:  Public\r\nAction:    Block\r\nProgram:   C:\\A\\Rooms.exe\r\n\r\nRule Name:   Audio Chill Rooms\r\nAction:   Allow\r\nProgram:   C:\\A\\rooms.exe\r\n\r\nRule Name:   other\r\nAction:   Block\r\nProgram:   C:\\B\\rooms.exe\r\nOk.\r\n";
        assert_eq!(parse_block_rules(t, Path::new("C:\\A\\rooms.exe")), vec!["rooms.exe".to_string()]);
        assert!(parse_block_rules("No rules match", Path::new("C:\\A\\rooms.exe")).is_empty());
        let s = setup_script_with(None, Path::new("C:\\A\\rooms.exe"), true, &["rooms.exe".into()]);
        assert!(s.contains("delete rule name=\"rooms.exe\" dir=in program=\"C:\\A\\rooms.exe\""));
        assert!(s.find("delete").unwrap() < s.find("add rule").unwrap());
    }

    #[test]
    fn public_network_detection() {
        assert!(parse_public("Ethernet 2|Public\r\nTailscale|Public\r\n"));
        assert!(!parse_public("Ethernet 2|Private\r\nTailscale|Public\r\nvEthernet (Default Switch)|Public\r\n"));
        assert!(!parse_public(""));
    }

    #[test]
    fn friendly_install_errors() {
        assert!(install_error(1223).contains("declined"));
        assert!(install_error(1602).contains("declined"));
        assert!(install_error(42).contains("42"));
    }
}
