//! Site logos (favicons) for bookmarks, the bookmarks bar, homepage shortcuts and history.
//!
//! Logos are fetched from the sites themselves (never through a third-party favicon service) and cached in
//! `<profile>/favicons/<host>.<ext>`. Order tried: the icon the open page declares (when a tab finishes loading), then
//! the `<link rel=icon|apple-touch-icon>` tags on the site's home page, then `/favicon.ico`. Pages load them from
//! `pelagic://favicon/<host>`; an uncached host answers 404 (the page shows the site's first letter) and is fetched in
//! the background for next time.

use base64::Engine;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const MAX_PAGE: u64 = 600 * 1024;
const MAX_ICON: u64 = 512 * 1024;
const EXTS: [&str; 6] = ["png", "ico", "svg", "jpg", "gif", "webp"];

static IN_FLIGHT: Mutex<Option<HashSet<String>>> = Mutex::new(None);

pub fn folder(root: &Path) -> PathBuf {
    root.join("favicons")
}

/// Only plain host names (letters, digits, dots, dashes, an optional port) are used as file names.
pub fn clean_host(host: &str) -> Option<String> {
    let lower = host.trim().to_ascii_lowercase();
    let h = lower.trim_start_matches("www.").to_string();
    let ok = !h.is_empty() && h.len() < 200 && !h.starts_with('.') && !h.contains("..")
        && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == ':');
    ok.then_some(h.replace(':', "_"))
}

pub fn host_of(url: &str) -> Option<String> {
    // Pelagic's own pages have an address too, but there is no site to ask for a logo
    if !(url.starts_with("http://") || url.starts_with("https://")) || crate::store::is_internal(url) {
        return None;
    }
    clean_host(&crate::intercept::host_of(url))
}

/// The cached logo for a host: (bytes, mime).
pub fn cached(root: &Path, host: &str) -> Option<(Vec<u8>, &'static str)> {
    let h = clean_host(host)?;
    for ext in EXTS {
        let p = folder(root).join(format!("{h}.{ext}"));
        if let Ok(b) = std::fs::read(&p) {
            if let Some(m) = mime_of(&b) {
                return Some((b, m));
            }
        }
    }
    None
}

/// What the pages put in <img src>: served by pelagic://favicon/<host>.
pub fn url_for(page_url: &str) -> Option<String> {
    host_of(page_url).map(|h| format!("{}favicon/{h}", crate::store::INTERNAL_PREFIX))
}

/// A data: URI of the cached logo (for the toolbar's bookmarks bar).
pub fn data_uri(root: &Path, page_url: &str) -> Option<String> {
    let (b, mime) = cached(root, &host_of(page_url)?)?;
    Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(b)))
}

fn mime_of(b: &[u8]) -> Option<&'static str> {
    let head = String::from_utf8_lossy(&b[..b.len().min(512)]).to_ascii_lowercase();
    Some(if b.starts_with(b"\x89PNG") {
        "image/png"
    } else if b.starts_with(&[0, 0, 1, 0]) {
        "image/x-icon"
    } else if b.starts_with(&[0xFF, 0xD8]) {
        "image/jpeg"
    } else if b.starts_with(b"GIF8") {
        "image/gif"
    } else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        "image/webp"
    } else if head.contains("<svg") && !head.contains("<script") {
        "image/svg+xml"
    } else {
        return None;
    })
}

fn ext_of(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/x-icon" => "ico",
        "image/svg+xml" => "svg",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        _ => "webp",
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Pelagic/0.1")
        .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls)
            .root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
        .build()
        .into()
}

fn get(agent: &ureq::Agent, url: &str, limit: u64) -> Option<Vec<u8>> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let mut resp = agent.get(url).call().ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    resp.body_mut().with_config().limit(limit).read_to_vec().ok()
}

/// Icon links on a page, best first (apple-touch-icon and larger sizes win), made absolute.
pub fn icon_links(html: &str, base: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut found: Vec<(i32, String)> = vec![];
    let mut pos = 0;
    while let Some(i) = lower[pos..].find("<link") {
        let start = pos + i;
        let end = lower[start..].find('>').map(|e| start + e).unwrap_or(lower.len());
        let tag = &html[start..end];
        let tag_l = &lower[start..end];
        pos = end;
        let attr = |name: &str| -> Option<String> {
            let k = tag_l.find(&format!("{name}="))? + name.len() + 1;
            let rest = &tag[k..];
            let (q, rest) = match rest.chars().next()? {
                '"' => ('"', &rest[1..]),
                '\'' => ('\'', &rest[1..]),
                _ => (' ', rest),
            };
            Some(rest.split(q).next()?.trim().to_string())
        };
        let rel = attr("rel").unwrap_or_default().to_ascii_lowercase();
        if !rel.split_whitespace().any(|r| r == "icon" || r == "apple-touch-icon" || r == "apple-touch-icon-precomposed") {
            continue;
        }
        let Some(href) = attr("href").filter(|h| !h.is_empty() && !h.starts_with("data:")) else { continue };
        let size: i32 = attr("sizes").and_then(|s| s.split(['x', 'X']).next()?.parse().ok()).unwrap_or(16);
        let score = if rel.contains("apple-touch") { 180 } else { size } + if href.ends_with(".svg") { 100 } else { 0 };
        if let Some(abs) = absolute(base, &href) {
            found.push((score.min(400), abs));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.into_iter().map(|(_, u)| u).collect()
}

fn absolute(base: &str, href: &str) -> Option<String> {
    if href.starts_with("http://") || href.starts_with("https://") {
        return Some(href.to_string());
    }
    let scheme = base.split("://").next()?;
    if let Some(rest) = href.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    let origin_end = base.find("://")? + 3;
    let host_end = base[origin_end..].find('/').map(|i| origin_end + i).unwrap_or(base.len());
    let origin = &base[..host_end];
    if href.starts_with('/') {
        return Some(format!("{origin}{href}"));
    }
    let dir = &base[..base.rfind('/').filter(|&i| i >= host_end).map(|i| i + 1).unwrap_or(base.len())];
    Some(if dir.ends_with('/') { format!("{dir}{href}") } else { format!("{dir}/{href}") })
}

/// Fetches and caches a host's logo on a background thread (once at a time per host). `hint` is an icon address the
/// open page declared. `done` runs (on that thread) only when a new logo was saved.
pub fn fetch(root: PathBuf, host: String, hint: Vec<String>, done: impl FnOnce() + Send + 'static) {
    let Some(h) = clean_host(&host) else { return };
    {
        let mut set = IN_FLIGHT.lock().unwrap();
        let set = set.get_or_insert_with(HashSet::new);
        if !set.insert(h.clone()) {
            return;
        }
    }
    std::thread::spawn(move || {
        let saved = fetch_now(&root, &host, &hint);
        if let Ok(mut set) = IN_FLIGHT.lock() {
            if let Some(s) = set.as_mut() {
                s.remove(&h);
            }
        }
        if saved {
            done();
        }
    });
}

fn fetch_now(root: &Path, host: &str, hint: &[String]) -> bool {
    let Some(h) = clean_host(host) else { return false };
    let agent = agent();
    let home = format!("https://{}/", host.trim().to_ascii_lowercase());
    let mut candidates: Vec<String> = hint.iter().filter(|u| u.starts_with("http")).cloned().collect();
    if candidates.is_empty() {
        if let Some(page) = get(&agent, &home, MAX_PAGE) {
            candidates.extend(icon_links(&String::from_utf8_lossy(&page), &home));
        }
    }
    candidates.push(format!("{home}favicon.ico"));
    // sites behind a sign-in (classroom.google.com) often only serve a logo on their parent domain (google.com)
    let labels: Vec<&str> = host.trim().split('.').collect();
    if labels.len() >= 3 && !labels.iter().all(|l| l.chars().all(|c| c.is_ascii_digit())) {
        candidates.push(format!("https://{}/favicon.ico", labels[labels.len() - 2..].join(".")));
    }
    for url in candidates.into_iter().take(6) {
        let Some(bytes) = get(&agent, &url, MAX_ICON) else { continue };
        let Some(mime) = mime_of(&bytes) else { continue };
        let dir = folder(root);
        let _ = std::fs::create_dir_all(&dir);
        for ext in EXTS {
            let _ = std::fs::remove_file(dir.join(format!("{h}.{ext}")));
        }
        return std::fs::write(dir.join(format!("{h}.{}", ext_of(mime))), &bytes).is_ok();
    }
    // remember the miss for a day so pages don't keep asking
    let _ = std::fs::create_dir_all(folder(root));
    let _ = std::fs::write(folder(root).join(format!("{h}.none")), b"");
    false
}

/// True if the host was tried recently and has no logo.
pub fn known_missing(root: &Path, host: &str) -> bool {
    let Some(h) = clean_host(host) else { return true };
    std::fs::metadata(folder(root).join(format!("{h}.none"))).and_then(|m| m.modified()).ok()
        .and_then(|t| t.elapsed().ok()).is_some_and(|age| age < Duration::from_secs(24 * 3600))
}

/// The JS a tab runs after loading: the icon addresses the page declares (absolute), as JSON.
pub const PAGE_ICONS_JS: &str = "JSON.stringify(Array.from(document.querySelectorAll('link[rel~=\"icon\" i],link[rel*=\"apple-touch-icon\" i]'))\
.map(function(l){return [l.href, (l.getAttribute('sizes')||'').split('x')[0]|0, /apple/i.test(l.rel)?1:0];})\
.filter(function(x){return /^https?:/.test(x[0]);}).sort(function(a,b){return (b[2]*180+b[1])-(a[2]*180+a[1]);}).map(function(x){return x[0];}))";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_icon_links_and_makes_them_absolute() {
        let html = r#"<head><link rel="icon" href="/fav-16.png" sizes="16x16"><LINK REL='apple-touch-icon' HREF='img/touch.png'>
            <link rel="stylesheet" href="x.css"><link rel="shortcut icon" href="//cdn.example.com/f.ico"></head>"#;
        let l = icon_links(html, "https://example.com/a/b");
        assert_eq!(l[0], "https://example.com/a/img/touch.png");
        assert!(l.contains(&"https://example.com/fav-16.png".to_string()));
        assert!(l.contains(&"https://cdn.example.com/f.ico".to_string()));
        assert!(!l.iter().any(|u| u.ends_with("x.css")));
    }

    #[test]
    fn hosts_are_safe_file_names() {
        assert_eq!(clean_host("WWW.Example.com"), Some("example.com".into()));
        assert_eq!(clean_host("localhost:8080"), Some("localhost_8080".into()));
        assert_eq!(host_of("http://pelagic.localhost/start"), None);
        assert!(host_of("http://localhost:8080/x").is_some());
        assert_eq!(clean_host("../etc"), None);
        assert_eq!(clean_host("a/b"), None);
        assert!(mime_of(b"\x89PNG....").is_some() && mime_of(b"<html>").is_none());
        assert!(mime_of(b"<svg onload=x><script>").is_none());
    }
}
