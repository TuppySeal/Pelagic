//! Unsafe-site warnings (port of safebrowsing.py without the Qt parts): free public threat lists (Phishing Army,
//! OpenPhish, abuse.ch URLhaus) downloaded every few hours into a shared folder and checked on this computer only.
//! The warning page itself lives in the pages crate.
//!
//! Settings: "safe_browsing" (on by default) → [`Guard::set_enabled`]. "Visit anyway" lasts until Pelagic closes.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, UNIX_EPOCH};

use url::Url;

use crate::http;
use crate::util;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThreatKind {
    Phishing,
    Malware,
}

impl ThreatKind {
    /// "phishing" / "malware" (the warning page's kind).
    pub fn as_str(self) -> &'static str {
        match self {
            ThreatKind::Phishing => "phishing",
            ThreatKind::Malware => "malware",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListFormat {
    Hosts,
    Urls,
}

/// One threat list: cache file name, download address, format, what it lists.
#[derive(Clone, Copy, Debug)]
pub struct Source {
    pub file: &'static str,
    pub url: &'static str,
    pub format: ListFormat,
    pub kind: ThreatKind,
}

pub const SOURCES: [Source; 3] = [
    Source {
        file: "phishing-army.txt",
        url: "https://phishing.army/download/phishing_army_blocklist.txt",
        format: ListFormat::Hosts,
        kind: ThreatKind::Phishing,
    },
    Source { file: "openphish.txt", url: "https://openphish.com/feed.txt", format: ListFormat::Urls, kind: ThreatKind::Phishing },
    Source {
        file: "urlhaus-hosts.txt",
        url: "https://urlhaus.abuse.ch/downloads/hostfile/",
        format: ListFormat::Hosts,
        kind: ThreatKind::Malware,
    },
];

pub const REFRESH: Duration = Duration::from_secs(6 * 3600);
pub const REFRESH_SECONDS: u64 = 6 * 3600;
const DOWNLOAD_LIMIT: u64 = 256 * 1024 * 1024;

/// Big sites that host other people's pages: only a full listed address can flag a page on these, never the host.
pub const SHARED_HOSTS: [&str; 30] = [
    "google.com", "googleusercontent.com", "github.io", "github.com", "microsoft.com", "live.com", "office.com",
    "sharepoint.com", "dropbox.com", "amazonaws.com", "cloudfront.net", "azurewebsites.net", "blogspot.com",
    "wordpress.com", "weebly.com", "wixsite.com", "firebaseapp.com", "web.app", "pages.dev", "workers.dev",
    "vercel.app", "netlify.app", "notion.site", "forms.office.com", "docs.google.com", "apple.com", "icloud.com",
    "facebook.com", "instagram.com", "youtube.com",
];

/// Lower-case, no surrounding dots, no leading "www.".
pub fn bare(host: &str) -> String {
    let h = host.to_lowercase();
    let h = h.trim_matches('.');
    h.strip_prefix("www.").unwrap_or(h).to_string()
}

fn shared(host: &str) -> bool {
    SHARED_HOSTS.iter().any(|s| host == *s || host.ends_with(&format!(".{s}")))
}

/// Host (IDNA ASCII, lower-case, no IPv6 brackets) and percent-decoded path of an address.
fn host_and_path(u: &Url) -> Option<(String, String)> {
    let host = u.host_str()?.trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return None;
    }
    let path = percent_encoding::percent_decode_str(u.path()).decode_utf8_lossy().into_owned();
    Some((bare(host), if path.is_empty() { "/".into() } else { path }))
}

fn normalize_host(h: &str) -> String {
    match url::Host::parse(h) {
        Ok(url::Host::Domain(d)) => bare(&d),
        _ => bare(h),
    }
}

#[derive(Default, Debug)]
struct Index {
    hosts: HashMap<String, ThreatKind>,
    urls: HashMap<String, Vec<(String, ThreatKind)>>,
}

/// Downloads/caches the lists in a shared folder and keeps an index in memory.
pub struct ThreatLists {
    folder: PathBuf,
    index: RwLock<Index>,
    updated: AtomicU64, // f64 bits: newest list file mtime
    loading: AtomicBool,
}

impl ThreatLists {
    pub fn new(folder: impl Into<PathBuf>) -> Arc<Self> {
        let folder = folder.into();
        let _ = fs::create_dir_all(&folder);
        Arc::new(ThreatLists {
            folder,
            index: RwLock::new(Index::default()),
            updated: AtomicU64::new(0f64.to_bits()),
            loading: AtomicBool::new(false),
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// Newest list file time (seconds since the epoch), 0 when there are none.
    pub fn updated(&self) -> f64 {
        f64::from_bits(self.updated.load(Ordering::Relaxed))
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Relaxed)
    }

    /// Is it time for another download (Guard calls this on every check)?
    pub fn stale(&self) -> bool {
        util::now() - self.updated() > REFRESH_SECONDS as f64
    }

    /// Refresh in the background (stale lists only, unless `force`); None when a refresh is already running.
    pub fn load(self: &Arc<Self>, force: bool) -> Option<JoinHandle<()>> {
        if self.loading.swap(true, Ordering::SeqCst) {
            return None;
        }
        let me = Arc::clone(self);
        Some(std::thread::spawn(move || {
            me.download(force);
            me.index();
            me.loading.store(false, Ordering::SeqCst);
        }))
    }

    /// Downloads every missing or stale (older than 6 hours) list, or all with `force`, then re-indexes.
    /// Blocks; a failed download keeps the cached copy until next time.
    pub fn refresh(&self, force: bool) {
        self.download(force);
        self.index();
    }

    fn download(&self, force: bool) {
        for s in SOURCES {
            let path = self.folder.join(s.file);
            let fresh = fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age <= REFRESH);
            if !force && fresh {
                continue;
            }
            let Ok(data) = http::get(s.url, DOWNLOAD_LIMIT) else { continue };
            if data.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let _ = util::write_replace(&path, &path.with_extension("tmp"), &data);
        }
    }

    /// Re-reads the cached files into memory.
    pub fn index(&self) {
        let mut idx = Index::default();
        for s in SOURCES {
            let Ok(bytes) = fs::read(self.folder.join(s.file)) else { continue };
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
                    continue;
                }
                match s.format {
                    ListFormat::Hosts => {
                        let host = normalize_host(line.split_whitespace().last().unwrap_or(""));
                        if !host.is_empty() && host != "localhost" && host.contains('.') && !shared(&host) {
                            idx.hosts.entry(host).or_insert(s.kind);
                        }
                    }
                    ListFormat::Urls => {
                        let Ok(u) = Url::parse(line) else { continue };
                        let Some((host, path)) = host_and_path(&u) else { continue };
                        let prefix = format!("{host}{path}").trim_end_matches('/').to_string();
                        idx.urls.entry(host).or_default().push((prefix, s.kind));
                    }
                }
            }
        }
        let updated = fs::read_dir(&self.folder)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .filter(|e| e.path().extension().is_some_and(|x| x == "txt"))
                    .filter_map(|e| e.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs_f64())
                    .fold(0f64, f64::max)
            })
            .unwrap_or(0.0);
        *self.index.write().unwrap_or_else(|e| e.into_inner()) = idx;
        self.updated.store(updated.to_bits(), Ordering::Relaxed);
    }

    /// Number of listed hosts and listed addresses.
    pub fn counts(&self) -> (usize, usize) {
        let idx = self.index.read().unwrap_or_else(|e| e.into_inner());
        (idx.hosts.len(), idx.urls.values().map(Vec::len).sum())
    }

    /// Phishing, malware or None for an http(s) address.
    pub fn verdict(&self, url: &str) -> Option<ThreatKind> {
        let u = Url::parse(url).ok()?;
        if !matches!(u.scheme(), "http" | "https") {
            return None;
        }
        let (host, path) = host_and_path(&u)?;
        let idx = self.index.read().unwrap_or_else(|e| e.into_inner());
        if let Some(k) = idx.hosts.get(&host) {
            return Some(*k);
        }
        let here = format!("{host}{path}");
        idx.urls.get(&host)?.iter().find_map(|(prefix, kind)| {
            (here == *prefix || here.starts_with(&format!("{prefix}/")) || here.trim_end_matches('/') == prefix)
                .then_some(*kind)
        })
    }
}

/// One `ThreatLists` per folder for the whole app (every profile shares `<main data>/safebrowsing`); the first
/// call starts a background refresh.
pub fn shared_lists(folder: &Path) -> Arc<ThreatLists> {
    static LISTS: OnceLock<Mutex<HashMap<PathBuf, Arc<ThreatLists>>>> = OnceLock::new();
    let key = fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    let mut map = LISTS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    map.entry(key)
        .or_insert_with(|| {
            let lists = ThreatLists::new(folder);
            lists.index(); // cached lists work straight away
            lists.load(false);
            lists
        })
        .clone()
}

/// Per-profile switch over the shared lists, plus the sites the user chose to visit anyway this session.
pub struct Guard {
    lists: Arc<ThreatLists>,
    enabled: AtomicBool,
    allowed: Mutex<HashSet<String>>,
}

impl Guard {
    pub fn new(lists: Arc<ThreatLists>) -> Self {
        Guard { lists, enabled: AtomicBool::new(true), allowed: Mutex::new(HashSet::new()) }
    }

    pub fn lists(&self) -> &Arc<ThreatLists> {
        &self.lists
    }

    /// Setting "safe_browsing" (anything but an explicit false is on).
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// The threat kind to warn about before opening `url`, or None. Starts a background refresh when stale.
    pub fn check(&self, url: &str) -> Option<ThreatKind> {
        if !self.enabled() {
            return None;
        }
        if let Some(host) = host_of(url) {
            if self.allowed.lock().unwrap_or_else(|e| e.into_inner()).contains(&host) {
                return None;
            }
        }
        if self.lists.stale() && !self.lists.is_loading() {
            self.lists.load(false); // long-running sessions keep the lists fresh
        }
        self.lists.verdict(url)
    }

    /// "Visit this unsafe site anyway": its host is allowed until the app closes.
    pub fn allow(&self, url: &str) {
        if let Some(host) = host_of(url) {
            self.allowed.lock().unwrap_or_else(|e| e.into_inner()).insert(host);
        }
    }

    pub fn is_allowed(&self, url: &str) -> bool {
        host_of(url).is_some_and(|h| self.allowed.lock().unwrap_or_else(|e| e.into_inner()).contains(&h))
    }
}

fn host_of(url: &str) -> Option<String> {
    Url::parse(url).ok().as_ref().and_then(host_and_path).map(|(h, _)| h)
}
