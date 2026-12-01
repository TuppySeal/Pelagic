//! Persistent browser data: settings, bookmarks and history, kept as JSON in the data folder.
//!
//! The Rust build uses its own folder (%LOCALAPPDATA%\Pelagic, or $XDG_DATA_HOME/Pelagic) so it never writes to the
//! Python app's live profile. On first start it copies bookmarks and a few settings from the Python profile
//! (%LOCALAPPDATA%\AtlasBrowser) if one exists, read-only.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SEARCH_ENGINES: &[(&str, &str, &str)] = &[
    ("duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q=%s"),
    ("google", "Google", "https://www.google.com/search?q=%s"),
    ("bing", "Bing", "https://www.bing.com/search?q=%s"),
    ("brave", "Brave Search", "https://search.brave.com/search?q=%s"),
    ("startpage", "Startpage", "https://www.startpage.com/do/search?q=%s"),
    ("ecosia", "Ecosia", "https://www.ecosia.org/search?q=%s"),
    ("perplexity", "Perplexity", "https://www.perplexity.ai/search?q=%s"),
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visits: u32,
    pub last: f64,
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

pub fn data_dir() -> PathBuf {
    if let Ok(p) = std::env::var("PELAGIC_HOME") {
        return PathBuf::from(p);
    }
    let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("Pelagic")
}

fn python_profile() -> Option<PathBuf> {
    let base = dirs::data_local_dir()?;
    let p = base.join("AtlasBrowser");
    p.join("settings.json").exists().then_some(p)
}

fn read_json(path: &Path) -> Option<Value> {
    fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok())
}

fn write_atomic(path: &Path, text: &str) {
    let tmp = path.with_extension("tmp");
    if fs::write(&tmp, text).is_ok() {
        let _ = fs::rename(&tmp, path);
    }
}

pub struct Store {
    pub root: PathBuf,
    pub settings: Map<String, Value>,
    pub bookmarks: Vec<Bookmark>,
    pub folders: Vec<String>,
    pub history: Vec<HistoryEntry>,
    history_dirty: bool,
}

impl Store {
    pub fn defaults() -> Map<String, Value> {
        let v = json!({
            "search_engine": "duckduckgo",
            "home": "pelagic://start",
            "bookmarks_bar": true,
            "adblock": true,
            "adblock_allow": [],
            "domain_block": true,
            "blocked_domains": [],
            "allowed_domains": [],
            "blocklist_urls": [],
            "download_ask": false,
            "window": {},
        });
        v.as_object().cloned().unwrap_or_default()
    }

    pub fn open(root: PathBuf) -> Store {
        let _ = fs::create_dir_all(&root);
        let first_run = !root.join("settings.json").exists();
        let mut settings = Store::defaults();
        if let Some(Value::Object(saved)) = read_json(&root.join("settings.json")) {
            settings.extend(saved);
        }
        let bookmarks = read_json(&root.join("bookmarks.json"))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let folders = read_json(&root.join("bookmark_folders.json"))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let history = read_json(&root.join("history.json"))
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default();
        let mut store = Store { root, settings, bookmarks, folders, history, history_dirty: false };
        if first_run {
            store.import_python_profile();
            store.save_settings();
        }
        store
    }

    /// First start: bring over bookmarks and look-and-feel settings from the Python Pelagic profile (read only).
    fn import_python_profile(&mut self) {
        let Some(py) = python_profile() else { return };
        if self.bookmarks.is_empty() {
            if let Some(v) = read_json(&py.join("bookmarks.json")) {
                if let Ok(b) = serde_json::from_value::<Vec<Bookmark>>(v) {
                    self.bookmarks = b;
                    self.save_bookmarks();
                }
            }
            if let Some(v) = read_json(&py.join("bookmark_folders.json")) {
                if let Ok(f) = serde_json::from_value::<Vec<String>>(v) {
                    self.folders = f;
                    self.save_folders();
                }
            }
        }
        if let Some(Value::Object(s)) = read_json(&py.join("settings.json")) {
            for (k, v) in s {
                let keep = k.starts_with("home_")
                    || matches!(k.as_str(), "search_engine" | "bookmarks_bar" | "adblock" | "adblock_allow"
                        | "domain_block" | "blocked_domains" | "allowed_domains" | "blocklist_urls");
                if keep {
                    self.settings.insert(k, v);
                }
            }
        }
    }

    pub fn get(&self, key: &str) -> Value {
        self.settings.get(key).cloned().unwrap_or(Value::Null)
    }

    pub fn get_str(&self, key: &str) -> String {
        self.get(key).as_str().unwrap_or("").to_string()
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.get(key).as_bool().unwrap_or(default)
    }

    pub fn set(&mut self, key: &str, value: Value) {
        self.settings.insert(key.to_string(), value);
        self.save_settings();
    }

    pub fn save_settings(&self) {
        write_atomic(&self.root.join("settings.json"),
                     &serde_json::to_string_pretty(&self.settings).unwrap_or_default());
    }

    // ------------------------------------------------------------ bookmarks
    pub fn save_bookmarks(&self) {
        write_atomic(&self.root.join("bookmarks.json"),
                     &serde_json::to_string_pretty(&self.bookmarks).unwrap_or_default());
    }

    pub fn save_folders(&self) {
        write_atomic(&self.root.join("bookmark_folders.json"),
                     &serde_json::to_string_pretty(&self.folders).unwrap_or_default());
    }

    pub fn add_folder(&mut self, name: &str) {
        let n = name.trim();
        if !n.is_empty() && !self.folders.iter().any(|f| f == n) {
            self.folders.push(n.to_string());
            self.save_folders();
        }
    }

    pub fn rename_folder(&mut self, old: &str, new: &str) {
        let new = new.trim();
        if new.is_empty() || self.folders.iter().any(|f| f == new) {
            return;
        }
        for f in self.folders.iter_mut().filter(|f| *f == old) {
            *f = new.to_string();
        }
        for b in self.bookmarks.iter_mut().filter(|b| b.folder.as_deref() == Some(old)) {
            b.folder = Some(new.to_string());
        }
        self.save_folders();
        self.save_bookmarks();
    }

    pub fn delete_folder(&mut self, name: &str, keep_bookmarks: bool) {
        self.folders.retain(|f| f != name);
        if keep_bookmarks {
            for b in self.bookmarks.iter_mut().filter(|b| b.folder.as_deref() == Some(name)) {
                b.folder = None;
            }
        } else {
            self.bookmarks.retain(|b| b.folder.as_deref() != Some(name));
        }
        self.save_folders();
        self.save_bookmarks();
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|b| b.url == url)
    }

    /// Adds or removes; returns true when the page is now bookmarked.
    pub fn toggle_bookmark(&mut self, url: &str, title: &str) -> bool {
        let added = if self.is_bookmarked(url) {
            self.bookmarks.retain(|b| b.url != url);
            false
        } else {
            self.bookmarks.push(Bookmark { url: url.into(), title: if title.is_empty() { url.into() } else { title.into() }, folder: None });
            true
        };
        self.save_bookmarks();
        added
    }

    pub fn remove_bookmark(&mut self, url: &str) {
        self.bookmarks.retain(|b| b.url != url);
        self.save_bookmarks();
    }

    pub fn edit_bookmark(&mut self, url: &str, title: Option<&str>, folder: Option<&str>, new_url: Option<&str>) {
        let taken = new_url.is_some_and(|n| n != url && self.is_bookmarked(n));
        if let Some(b) = self.bookmarks.iter_mut().find(|b| b.url == url) {
            if let Some(n) = new_url.filter(|n| !n.trim().is_empty() && !taken) {
                b.url = n.trim().to_string();
            }
            if let Some(t) = title {
                b.title = if t.trim().is_empty() { b.url.clone() } else { t.trim().to_string() };
            }
            if let Some(f) = folder {
                b.folder = (!f.is_empty()).then(|| f.to_string());
            }
        }
        self.save_bookmarks();
    }

    // ------------------------------------------------------------ history
    pub fn add_history(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) || is_internal(url) {
            return;
        }
        let t = now();
        if let Some(e) = self.history.iter_mut().find(|e| e.url == url) {
            e.visits += 1;
            e.last = t;
            if !title.is_empty() {
                e.title = title.to_string();
            }
        } else {
            self.history.push(HistoryEntry { url: url.into(), title: title.into(), visits: 1, last: t });
        }
        if self.history.len() > 50_000 {
            self.history.sort_by(|a, b| b.last.partial_cmp(&a.last).unwrap_or(std::cmp::Ordering::Equal));
            self.history.truncate(40_000);
        }
        self.history_dirty = true;
    }

    pub fn set_history_title(&mut self, url: &str, title: &str) {
        if let Some(e) = self.history.iter_mut().find(|e| e.url == url) {
            if e.title != title && !title.is_empty() {
                e.title = title.to_string();
                self.history_dirty = true;
            }
        }
    }

    pub fn remove_history(&mut self, url: &str) {
        self.history.retain(|e| e.url != url);
        self.history_dirty = true;
        self.flush();
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.history_dirty = true;
        self.flush();
    }

    pub fn most_visited(&self, n: usize) -> Vec<HistoryEntry> {
        let mut v = self.history.clone();
        v.sort_by(|a, b| b.visits.cmp(&a.visits).then(b.last.partial_cmp(&a.last).unwrap_or(std::cmp::Ordering::Equal)));
        v.truncate(n);
        v
    }

    /// Address bar suggestions: history and bookmarks whose URL or title contains every word typed.
    pub fn suggest(&self, text: &str, n: usize) -> Vec<(String, String)> {
        let words: Vec<String> = text.to_lowercase().split_whitespace().map(String::from).collect();
        if words.is_empty() {
            return vec![];
        }
        let hit = |url: &str, title: &str| {
            let hay = format!("{} {}", url.to_lowercase(), title.to_lowercase());
            words.iter().all(|w| hay.contains(w.as_str()))
        };
        let mut out: Vec<(String, String)> = self.bookmarks.iter().filter(|b| hit(&b.url, &b.title))
            .map(|b| (b.url.clone(), b.title.clone())).collect();
        let mut hist: Vec<&HistoryEntry> = self.history.iter().filter(|e| hit(&e.url, &e.title)).collect();
        hist.sort_by(|a, b| (b.visits as f64 + b.last / 1e9).partial_cmp(&(a.visits as f64 + a.last / 1e9))
            .unwrap_or(std::cmp::Ordering::Equal));
        for e in hist {
            if !out.iter().any(|(u, _)| u == &e.url) {
                out.push((e.url.clone(), e.title.clone()));
            }
        }
        out.truncate(n);
        out
    }

    /// History was changed from outside (sync): save it on the next flush.
    pub fn mark_history_changed(&mut self) {
        self.history_dirty = true;
    }

    pub fn flush(&mut self) {
        if self.history_dirty {
            write_atomic(&self.root.join("history.json"), &serde_json::to_string(&self.history).unwrap_or_default());
            self.history_dirty = false;
        }
    }

    pub fn search_url(&self, query: &str) -> String {
        let key = self.get_str("search_engine");
        let tpl = SEARCH_ENGINES.iter().find(|e| e.0 == key).map(|e| e.2).unwrap_or(SEARCH_ENGINES[0].2);
        tpl.replace("%s", &urlencoding::encode(query))
    }
}

/// Internal pages are served by the app as pelagic://name (on Windows WebView2 maps that to http://pelagic.localhost).
pub const INTERNAL_PREFIX: &str = "http://pelagic.localhost/";

pub fn is_internal(url: &str) -> bool {
    url.starts_with(INTERNAL_PREFIX) || url.starts_with("pelagic://") || url.starts_with("https://pelagic.localhost/")
}

/// What the address bar shows for a URL.
pub fn display_url(url: &str) -> String {
    for p in [INTERNAL_PREFIX, "https://pelagic.localhost/"] {
        if let Some(rest) = url.strip_prefix(p) {
            // the unsafe-site warning stands for the address it stopped
            if let Some(q) = rest.strip_prefix("unsafe?") {
                if let Some(target) = q.split('&').find_map(|kv| kv.strip_prefix("url=")) {
                    return urlencoding::decode(target).map(|c| c.to_string()).unwrap_or_default();
                }
            }
            let name = rest.trim_end_matches('/');
            return if name.is_empty() || name == "start" { String::new() } else { format!("pelagic://{name}") };
        }
    }
    url.to_string()
}

/// Text typed in the address bar -> the URL to open.
pub fn to_url(store: &Store, text: &str) -> String {
    let t = text.trim();
    if t.is_empty() {
        return format!("{INTERNAL_PREFIX}start");
    }
    if let Some(rest) = t.strip_prefix("pelagic://").or_else(|| t.strip_prefix("pelagic:")) {
        return format!("{INTERNAL_PREFIX}{}", rest.trim_start_matches('/'));
    }
    if t.starts_with("atlas:") {
        return format!("{INTERNAL_PREFIX}start");
    }
    let lower = t.to_lowercase();
    if ["http://", "https://", "file://", "about:", "data:", "view-source:"].iter().any(|s| lower.starts_with(s)) {
        return t.to_string();
    }
    let host = t.split(['/', '?', '#']).next().unwrap_or("");
    let looks_local = host.starts_with("localhost") || host.split(':').next().map(|h| h.parse::<std::net::Ipv4Addr>().is_ok()).unwrap_or(false);
    if !t.contains(' ') && (looks_local || (host.contains('.') && !host.ends_with('.') && host.rsplit('.').next().map(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or(false))) {
        return format!("{}{}", if looks_local { "http://" } else { "https://" }, t);
    }
    store.search_url(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store() -> Store {
        let dir = std::env::temp_dir().join(format!("pelagic-test-{}-{}", std::process::id(), now()));
        Store { root: dir, settings: Store::defaults(), bookmarks: vec![], folders: vec![], history: vec![], history_dirty: false }
    }

    #[test]
    fn address_bar_text() {
        let s = temp_store();
        assert_eq!(to_url(&s, "example.com"), "https://example.com");
        assert_eq!(to_url(&s, "localhost:3000/x"), "http://localhost:3000/x");
        assert_eq!(to_url(&s, "10.0.0.1"), "http://10.0.0.1");
        assert_eq!(to_url(&s, "https://a.b/c"), "https://a.b/c");
        assert!(to_url(&s, "rust lang").starts_with("https://duckduckgo.com/?q=rust%20lang"));
        assert!(to_url(&s, "hello").starts_with("https://duckduckgo.com/"));
        assert_eq!(to_url(&s, "pelagic://history"), "http://pelagic.localhost/history");
        assert_eq!(display_url("http://pelagic.localhost/history"), "pelagic://history");
        assert_eq!(display_url("http://pelagic.localhost/start"), "");
    }

    #[test]
    fn history_and_suggestions() {
        let mut s = temp_store();
        s.add_history("https://rust-lang.org/", "Rust Programming Language");
        s.add_history("https://rust-lang.org/", "Rust Programming Language");
        s.add_history("https://example.com/", "Example");
        s.add_history("http://pelagic.localhost/start", "Start");
        assert_eq!(s.history.len(), 2);
        assert_eq!(s.most_visited(1)[0].visits, 2);
        assert_eq!(s.suggest("rust prog", 5)[0].0, "https://rust-lang.org/");
        assert!(s.toggle_bookmark("https://example.com/", "Example"));
        assert!(s.is_bookmarked("https://example.com/"));
        assert!(!s.toggle_bookmark("https://example.com/", "Example"));
    }
}
