//! Installing from Greasy Fork / OpenUserJS and checking for updates (extensions.py network part and the install
//! prompt / "Check for updates" logic of extensions_ui.py). Network access goes through [`Fetch`], so the logic can
//! be tested offline; [`HttpFetcher`] is the real one (ureq, native TLS). All calls block: run them off the UI thread.

use std::time::Duration;

use crate::meta::{has_header, is_newer, parse_meta};
use crate::store::{Extension, Extensions, Requires};

pub const GREASY_FORK: &str = "https://greasyfork.org/en/scripts";
pub const USER_AGENT: &str = "Pelagic/1.0";

pub trait Fetch {
    /// The text at `url` (UTF-8, invalid bytes replaced), or an error message.
    fn fetch(&self, url: &str) -> Result<String, String>;
}

/// Script addresses often hold spaces and other characters as typed (Greasy Fork puts the script's name in them:
/// "…/All-in-One Video Downloader – HD.user.js"); they are sent percent-encoded, keeping existing %XX.
pub fn encode_url(url: &str) -> String {
    url::Url::parse(url.trim()).map(|u| u.to_string()).unwrap_or_else(|_| url.trim().to_string())
}

pub struct HttpFetcher {
    pub timeout: Duration,
    /// Largest response accepted, in bytes.
    pub limit: u64,
}

impl Default for HttpFetcher {
    fn default() -> Self {
        HttpFetcher { timeout: Duration::from_secs(30), limit: 20 * 1024 * 1024 }
    }
}

impl Fetch for HttpFetcher {
    fn fetch(&self, url: &str) -> Result<String, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(self.timeout))
            .user_agent(USER_AGENT)
            .tls_config(ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::NativeTls).root_certs(ureq::tls::RootCerts::PlatformVerifier).build())
            .build()
            .into();
        let mut resp = agent.get(&encode_url(url)).call().map_err(|e| e.to_string())?;
        let bytes = resp.body_mut().with_config().limit(self.limit).read_to_vec().map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// Downloads a userscript and its https `@require`s.
pub fn fetch_with_requires(f: &dyn Fetch, url: &str) -> Result<(String, Requires), String> {
    let code = f.fetch(url)?;
    if !has_header(&code) {
        return Err("That address doesn't contain a userscript.".into());
    }
    let mut reqs = vec![];
    for r in parse_meta(&code).list("require") {
        if r.starts_with("https://") && !reqs.iter().any(|(u, _): &(String, String)| u == r) {
            reqs.push((r.clone(), f.fetch(r)?));
        }
    }
    Ok((code, reqs))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Update {
    pub code: String,
    pub requires: Requires,
}

/// A newer version of `ext` (from its @updateURL, @downloadURL or install address), or None.
pub fn check_update(f: &dyn Fetch, exts: &Extensions, ext: &Extension) -> Result<Option<Update>, String> {
    let meta = parse_meta(&exts.code(ext));
    let url = [meta.str("updateurl"), meta.str("downloadurl"), ext.source.as_str()]
        .into_iter()
        .find(|u| !u.is_empty())
        .unwrap_or("");
    if !url.starts_with("https://") {
        return Ok(None);
    }
    let code = f.fetch(url)?;
    let new = parse_meta(&code);
    if !is_newer(new.version(), meta.version()) {
        return Ok(None);
    }
    if url.ends_with(".meta.js") {
        let full = if meta.str("downloadurl").is_empty() { ext.source.as_str() } else { meta.str("downloadurl") };
        let (code, requires) = fetch_with_requires(f, full)?;
        return Ok(Some(Update { code, requires }));
    }
    let mut requires = vec![];
    for r in new.list("require") {
        if r.starts_with("https://") {
            requires.push((r.clone(), f.fetch(r)?));
        }
    }
    Ok(Some(Update { code, requires }))
}

/// "Check for updates": every extension installed from a website. One broken script doesn't stop the rest.
/// Returns `(extension id, update)` for each newer version; nothing is installed yet (see [`apply_update`]).
pub fn check_all(f: &dyn Fetch, exts: &Extensions) -> Vec<(String, Update)> {
    exts.items
        .iter()
        .filter(|e| !e.source.is_empty())
        .filter_map(|e| check_update(f, exts, e).ok().flatten().map(|u| (e.id.clone(), u)))
        .collect()
}

/// Installs an update over the extension, keeping its id, source and kind.
pub fn apply_update(exts: &mut Extensions, id: &str, update: &Update) -> std::io::Result<Option<Extension>> {
    let Some(e) = exts.get(id).cloned() else { return Ok(None) };
    exts.install(&update.code, &e.source, &e.kind, Some(&update.requires), Some(id)).map(Some)
}

/// A finished load of an https `.user.js` address (Greasy Fork's Install button) offers to install it.
pub fn is_userscript_url(url: &str) -> bool {
    match url::Url::parse(url) {
        Ok(u) => u.scheme() == "https" && u.path().ends_with(".user.js"),
        Err(_) => false,
    }
}

/// What the install prompt shows.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallSummary {
    /// Already installed from this address: the prompt says "Update".
    pub existing: Option<String>,
    pub name: String,
    pub version: String,
    pub description: String,
    /// "Runs on: …": the first six patterns, then " …"; "every site" when there are none.
    pub runs_on: String,
}

pub fn install_summary(exts: &Extensions, code: &str, source: &str) -> InstallSummary {
    let meta = parse_meta(code);
    let mut sites = meta.sites();
    if sites.is_empty() {
        sites.push("every site".into());
    }
    let more = if sites.len() > 6 { " …" } else { "" };
    InstallSummary {
        existing: exts.by_source(source).map(|e| e.id.clone()),
        name: meta.get("name").unwrap_or("Untitled").into(),
        version: meta.version().into(),
        description: meta.description().into(),
        runs_on: sites.iter().take(6).cloned().collect::<Vec<_>>().join(", ") + more,
    }
}

/// The registrable part of a host, roughly: `www.bbc.co.uk` -> `bbc.co.uk`, `m.youtube.com` -> `youtube.com`.
pub fn base_domain(host: &str) -> String {
    let parts: Vec<&str> = host.split('.').collect();
    let n = parts.len();
    if n >= 3 && parts[n - 2].chars().count() <= 3 && parts[n - 1].chars().count() == 2 {
        return parts[n - 3..].join(".");
    }
    parts[n.saturating_sub(2)..].join(".")
}

/// Puzzle menu "Find scripts for <site>…".
pub fn greasy_fork_for(host: &str) -> String {
    format!("https://greasyfork.org/en/scripts/by-site/{}", base_domain(host))
}
