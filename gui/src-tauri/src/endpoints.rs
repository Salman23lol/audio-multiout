//! Where the app talks to on the network: one place, so nothing else carries
//! an address.
//!
//! Everything goes to **our website** first. It serves the update API
//! (`/api/update`), the add-on catalog, and proxies every release download
//! (with its own mirror failover), so the app never needs to know where the
//! release files are actually stored.
//!
//! The site's base URL is chosen, in order, from:
//! 1. the `AUDIO_CHILL_API` environment variable at run time (testing only),
//! 2. `AUDIO_CHILL_SITE_URL` at **build** time (`option_env!`),
//! 3. [`DEFAULT_SITE`].
//!
//! [`LEGACY_FALLBACKS`] are older hosts that are still tried for *reads* after
//! the site fails. Delete entries from it once they are no longer needed.

/// Placeholder default for our website. It MUST be overridden at build time
/// by setting `AUDIO_CHILL_SITE_URL` to the deployed site's public URL.
pub const DEFAULT_SITE: &str = "https://audiochill.app";

/// Older release hosts, tried after the site, for reads only. Easy to delete:
/// empty this list when the old host is gone for good.
pub const LEGACY_FALLBACKS: &[&str] = &["https://prod-cloud.vercel.app"];

/// The publisher whose releases this app and its add-ons come from.
pub const PUBLISHER: &str = "salman";

fn clean(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('/');
    (s.starts_with("https://") || s.starts_with("http://")).then(|| s.to_string())
}

/// Our website's base URL, without a trailing slash.
pub fn site() -> String {
    std::env::var("AUDIO_CHILL_API")
        .ok()
        .and_then(|v| clean(&v))
        .or_else(|| option_env!("AUDIO_CHILL_SITE_URL").and_then(clean))
        .unwrap_or_else(|| DEFAULT_SITE.to_string())
}

/// Every base to read from, in the order to try them: the site, then the
/// legacy fallbacks.
pub fn read_bases() -> Vec<String> {
    let mut v = vec![site()];
    for f in LEGACY_FALLBACKS {
        if let Some(f) = clean(f) {
            if !v.contains(&f) {
                v.push(f);
            }
        }
    }
    v
}

/// `{base}/api/apps/get/{publisher}` — the Prod-Cloud-style feed root, which
/// our site serves too (back-compat route).
pub fn feed_root(base: &str) -> String {
    format!("{base}/api/apps/get/{PUBLISHER}")
}

/// Scheme and host (with port) of a URL, lowercased: `https://host:port`.
pub fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?;
    if host.is_empty() || host.contains(['@', '\\']) {
        return None;
    }
    Some(format!("{scheme}://{}", host.to_ascii_lowercase()))
}

fn is_local(origin: &str) -> bool {
    let h = origin.trim_start_matches("http://");
    let h = h.rsplit_once(':').map(|(a, _)| a).unwrap_or(h);
    h == "127.0.0.1" || h == "localhost"
}

/// Whether `url` is on one of `bases`' hosts and uses https (plain http is
/// only accepted for a local test server). Returns the path after the host.
pub fn path_on<'a>(url: &'a str, bases: &[String]) -> Option<&'a str> {
    let o = origin(url)?;
    if o.starts_with("http://") && !is_local(&o) {
        return None;
    }
    let ok = bases.iter().filter_map(|b| origin(b)).any(|b| b == o);
    if !ok {
        return None;
    }
    let after = &url[url.find("://")? + 3..];
    Some(after.find('/').map(|i| &after[i..]).unwrap_or(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_compared_exactly() {
        assert_eq!(origin("https://Example.com/a").as_deref(), Some("https://example.com"));
        assert_eq!(origin("https://a.example:7443/x").as_deref(), Some("https://a.example:7443"));
        assert_eq!(origin("file:///C:/x"), None);
        assert_eq!(origin("https://user@evil.test/"), None);
    }

    #[test]
    fn path_on_requires_a_known_host_and_https() {
        let b = vec!["https://site.example".to_string()];
        assert_eq!(path_on("https://site.example/api/x", &b), Some("/api/x"));
        assert_eq!(path_on("http://site.example/api/x", &b), None);
        assert_eq!(path_on("https://site.example.evil.test/api/x", &b), None);
        let l = vec!["http://127.0.0.1:9000".to_string()];
        assert_eq!(path_on("http://127.0.0.1:9000/a", &l), Some("/a"));
    }

    #[test]
    fn the_site_comes_first() {
        let b = read_bases();
        assert_eq!(b[0], site());
        assert!(b.len() >= 1);
    }
}
