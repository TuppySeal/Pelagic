//! Persistent browser data: settings, bookmarks and history, kept as JSON in the data folder.
//!
//! The Rust build uses its own folder (%LOCALAPPDATA%\Pelagic, or $XDG_DATA_HOME/Pelagic) so it never writes to the
//! Python app's live profile. On first start it copies bookmarks and a few settings from the Python profile
//! (%LOCALAPPDATA%\AtlasBrowser) if one exists, read-only.
//!
//! Nothing is lost quietly:
//! - A change that can't be written stays marked unsaved and is tried again; if it keeps failing the user is told.
//! - Each file is written beside the old one and then swapped in, so a crash can't leave half a file.
//! - A file that can't be understood is copied aside before anything replaces it. One that can't be read (or copied)
//!   is not written to at all while Pelagic runs.
//! - New history is saved every few seconds, not only when Pelagic closes.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How often new history is written while Pelagic runs.
const HISTORY_EVERY: Duration = Duration::from_secs(20);

/// The store's files.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Data {
    Settings,
    Bookmarks,
    Folders,
    History,
}

impl Data {
    const ALL: [Data; 4] = [Data::Settings, Data::Bookmarks, Data::Folders, Data::History];

    pub fn file(self) -> &'static str {
        ["settings.json", "bookmarks.json", "bookmark_folders.json", "history.json"][self as usize]
    }

    fn label(self) -> &'static str {
        ["settings", "bookmarks", "bookmark folders", "history"][self as usize]
    }
}

#[derive(Clone, Copy, Default)]
struct FileState {
    /// Changed since it was last written.
    unsaved: bool,
    /// What is on disk couldn't be read or copied aside: leave it alone.
    keep_off: bool,
    /// Writes that failed in a row.
    failures: u32,
}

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
    if cfg!(test) || crate::test_offscreen() || crate::private::is_private() {
        return None; // tests never read the user's own data, and a private window brings nothing over
    }
    let base = dirs::data_local_dir()?;
    let p = base.join("AtlasBrowser");
    p.join("settings.json").exists().then_some(p)
}

fn read_json(path: &Path) -> Option<Value> {
    fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok())
}

/// Writes the whole new file beside the old one, makes sure it is on the disk, then swaps it in.
fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    let tmp = path.with_extension("tmp");
    let written = fs::File::create(&tmp)
        .and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all()))
        .and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

pub struct Store {
    pub root: PathBuf,
    pub settings: Map<String, Value>,
    pub bookmarks: Vec<Bookmark>,
    pub folders: Vec<String>,
    pub history: Vec<HistoryEntry>,
    files: [FileState; 4],
    /// Things the user should hear about, until [`Store::take_problems`].
    problems: Vec<String>,
    history_saved: Instant,
    /// Some file couldn't be loaded: what is in memory is less than what the user had.
    incomplete: bool,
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
            "tab_sleep": true, // as in the Python Pelagic: unused tabs give their memory back
            "tab_sleep_minutes": 30,
            "window": {},
        });
        v.as_object().cloned().unwrap_or_default()
    }

    /// A store holding only the defaults; nothing is read or written yet.
    fn empty(root: PathBuf) -> Store {
        Store { root, settings: Store::defaults(), bookmarks: vec![], folders: vec![], history: vec![],
                files: Default::default(), problems: vec![], history_saved: Instant::now(), incomplete: false }
    }

    pub fn open(root: PathBuf) -> Store {
        let _ = fs::create_dir_all(&root);
        let first_run = !root.join(Data::Settings.file()).exists();
        let mut store = Store::empty(root);
        if let Some(saved) = store.load::<Map<String, Value>>(Data::Settings) {
            store.settings.extend(saved);
        }
        store.bookmarks = store.load(Data::Bookmarks).unwrap_or_default();
        store.folders = store.load(Data::Folders).unwrap_or_default();
        store.history = store.load(Data::History).unwrap_or_default();
        if store.incomplete {
            // sync remembers what was there last time and would take what didn't load for deleted: forget that, so
            // its next round brings things back instead
            let state = store.root.join(sync::sync::STATE_FILE);
            if state.exists() {
                let _ = fs::rename(&state, state.with_extension("json.set-aside"));
            }
        }
        if first_run {
            store.import_python_profile();
            store.save_settings();
        }
        store
    }

    /// Reads one file; None if there is nothing usable (no file: no problem).
    fn load<T: DeserializeOwned>(&mut self, what: Data) -> Option<T> {
        let path = self.root.join(what.file());
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
            Err(e) => {
                self.leave_alone(what, format!("couldn't be read ({e})"));
                return None;
            }
        };
        match serde_json::from_slice(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes)) {
            Ok(v) => Some(v),
            Err(e) => {
                // named after its contents, so opening the same damaged file again doesn't pile up copies
                let tag: String = Sha256::digest(&bytes).iter().take(4).map(|b| format!("{b:02x}")).collect();
                let kept = format!("{}.damaged-{tag}", what.file());
                match fs::write(self.root.join(&kept), &bytes) {
                    Ok(()) => {
                        self.incomplete = true;
                        self.problems.push(format!(
                            "Your {} file is damaged ({e}), so Pelagic started without it. The damaged file is kept as {kept} \
                             in {}.", what.label(), self.root.display()));
                    }
                    Err(copy) => self.leave_alone(what, format!("is damaged ({e}) and couldn't be copied aside ({copy})")),
                }
                None
            }
        }
    }

    fn leave_alone(&mut self, what: Data, why: String) {
        self.incomplete = true;
        self.files[what as usize].keep_off = true;
        self.problems.push(format!(
            "Your {} file {why}. Pelagic is running without it and won't write over it; changes to your {} won't be \
             saved until it can be read.", what.label(), what.label()));
    }

    /// Whether some file is being left alone, so that changes to it can't be kept this time.
    pub fn some_file_off_limits(&self) -> bool {
        self.files.iter().any(|f| f.keep_off)
    }

    // ------------------------------------------------------------ saving
    fn save(&mut self, what: Data) {
        self.files[what as usize].unsaved = true;
        self.write(what);
    }

    fn write(&mut self, what: Data) {
        let state = self.files[what as usize];
        if !state.unsaved || state.keep_off {
            return;
        }
        let text = match what {
            Data::Settings => serde_json::to_string_pretty(&self.settings),
            Data::Bookmarks => serde_json::to_string_pretty(&self.bookmarks),
            Data::Folders => serde_json::to_string_pretty(&self.folders),
            Data::History => serde_json::to_string(&self.history),
        };
        match text.map_err(io::Error::other).and_then(|t| write_atomic(&self.root.join(what.file()), &t)) {
            Ok(()) => {
                self.files[what as usize] = FileState::default();
                if what == Data::History {
                    self.history_saved = Instant::now();
                }
            }
            Err(e) => {
                let failures = state.failures.saturating_add(1);
                self.files[what as usize].failures = failures;
                if failures == 2 {
                    // (once may be a passing lock by another program)
                    self.problems.push(format!(
                        "Pelagic can't save your {} ({e}). The changes are kept while Pelagic is open, and it keeps trying.",
                        what.label()));
                }
            }
        }
    }

    /// Writes everything that is waiting to be written.
    pub fn flush(&mut self) {
        for what in Data::ALL {
            self.write(what);
        }
    }

    /// Called every couple of seconds: tries again what couldn't be saved, and saves new history now and then.
    pub fn autosave(&mut self) {
        for what in [Data::Settings, Data::Bookmarks, Data::Folders] {
            self.write(what);
        }
        if self.files[Data::History as usize].failures > 0 || self.history_saved.elapsed() >= HISTORY_EVERY {
            self.write(Data::History);
        }
    }

    /// What has changes that aren't on disk.
    pub fn unsaved(&self) -> Vec<&'static str> {
        Data::ALL.into_iter().filter(|d| self.files[*d as usize].unsaved).map(Data::label).collect()
    }

    /// Whether some change is stuck: writing it failed, or its file is being left alone. (New history that is only
    /// waiting for its next save isn't.)
    pub fn stuck(&self) -> bool {
        self.files.iter().any(|f| f.unsaved && (f.keep_off || f.failures > 0))
    }

    pub fn take_problems(&mut self) -> Vec<String> {
        std::mem::take(&mut self.problems)
    }

    /// First start: bring over bookmarks, look-and-feel settings, the reading list, the open tabs and the AI choices from
    /// the Python Pelagic profile (read only).
    fn import_python_profile(&mut self) {
        let Some(py) = python_profile() else { return };
        self.import_from(&py);
    }

    fn import_from(&mut self, py: &Path) {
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
                        | "domain_block" | "blocked_domains" | "allowed_domains" | "blocklist_urls"
                        // the reading list and reader look, the tabs that were open (pinned ones and groups too)
                        | "reading_list" | "reader_theme" | "reader_size" | "reader_font" | "session" | "session_layout"
                        // which AI service and model, the always-on instructions, and the savings switches
                        | "selected" | "custom" | "overrides" | "price_overrides" | "token_saver" | "no_context"
                        | "core_sets" | "core_instructions" | "core_active" | "core_enabled" | "humanize" | "batch");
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

    pub fn save_settings(&mut self) {
        self.save(Data::Settings);
    }

    // ------------------------------------------------------------ bookmarks
    pub fn save_bookmarks(&mut self) {
        self.save(Data::Bookmarks);
    }

    pub fn save_folders(&mut self) {
        self.save(Data::Folders);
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
        self.mark_history_changed();
    }

    pub fn set_history_title(&mut self, url: &str, title: &str) {
        if let Some(e) = self.history.iter_mut().find(|e| e.url == url) {
            if e.title != title && !title.is_empty() {
                e.title = title.to_string();
                self.mark_history_changed();
            }
        }
    }

    pub fn remove_history(&mut self, url: &str) {
        self.history.retain(|e| e.url != url);
        self.save(Data::History);
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.save(Data::History);
    }

    /// Forgets the pages last visited after `since` (Unix seconds), or all of them when it is None.
    pub fn clear_history_since(&mut self, since: Option<f64>) {
        match since {
            Some(t) => self.history.retain(|e| e.last < t),
            None => self.history.clear(),
        }
        self.save(Data::History);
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

    /// History changed (here, or from outside by sync): it is saved with the next checkpoint.
    pub fn mark_history_changed(&mut self) {
        self.files[Data::History as usize].unsaved = true;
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
        Store::empty(dir)
    }

    /// A folder of its own for one test, removed again when the test ends.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let dir = std::env::temp_dir().join(format!("pelagic-store-{name}-{}-{}", std::process::id(), now()));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("settings.json"), "{}").unwrap();
            Folder(dir)
        }

        fn read(&self, file: &str) -> String {
            fs::read_to_string(self.0.join(file)).unwrap_or_default()
        }

        fn names(&self, start: &str) -> Vec<String> {
            fs::read_dir(&self.0).unwrap().filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| n.starts_with(start)).collect()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn read_only(path: &Path, on: bool) {
        let mut p = fs::metadata(path).unwrap().permissions();
        p.set_readonly(on);
        fs::set_permissions(path, p).unwrap();
    }

    #[test]
    fn a_read_only_file_is_reported_and_retried() {
        let f = Folder::new("readonly");
        let mut s = Store::open(f.0.clone());
        s.toggle_bookmark("https://one.example/", "One");
        read_only(&f.0.join("bookmarks.json"), true);
        s.toggle_bookmark("https://two.example/", "Two");
        assert_eq!(s.unsaved(), ["bookmarks"]);
        assert!(s.stuck());
        assert!(s.take_problems().is_empty(), "one failure may be passing");
        s.autosave();
        assert!(s.take_problems()[0].starts_with("Pelagic can't save your bookmarks"));
        s.autosave();
        assert!(s.take_problems().is_empty(), "said once");
        assert!(!f.read("bookmarks.json").contains("two.example"));
        assert!(f.names("bookmarks.tmp").is_empty(), "no half-made file left over");
        read_only(&f.0.join("bookmarks.json"), false);
        s.autosave();
        assert!(s.unsaved().is_empty() && !s.stuck());
        assert!(f.read("bookmarks.json").contains("two.example"));
    }

    #[test]
    fn a_failed_history_write_stays_unsaved() {
        let f = Folder::new("failed");
        let mut s = Store::open(f.0.clone());
        fs::create_dir(f.0.join("history.tmp")).unwrap(); // the new file can't be made
        s.add_history("https://one.example/", "One");
        s.flush();
        assert_eq!(s.unsaved(), ["history"]);
        fs::remove_dir(f.0.join("history.tmp")).unwrap();
        s.autosave(); // a failed write is retried at once, not at the next checkpoint
        assert!(s.unsaved().is_empty());
        assert!(f.read("history.json").contains("one.example"));
    }

    #[test]
    fn the_python_pelagics_tabs_reading_list_and_ai_choices_come_over() {
        let py = Folder::new("python");
        fs::write(py.0.join("settings.json"), r#"{
            "home_bg": "x", "search_engine": "duck", "running": true, "window": "qt-blob",
            "session": ["https://a.example/", "https://b.example/"],
            "session_layout": {"tabs": [{"pinned": true, "group": null}, {"pinned": false, "group": null}], "groups": {}, "split": null},
            "reading_list": [{"url": "https://r.example/", "title": "R", "added": 1.0, "read": false}],
            "selected": "anthropic", "custom": [{"id": "mine", "base_url": "http://localhost:1/v1"}], "core_sets": [], "token_saver": false,
            "api_key_gemini": "SECRET"
        }"#).unwrap();
        let home = Folder::new("manta");
        let mut s = Store::open(home.0.clone());
        s.import_from(&py.0);
        assert_eq!(s.get("session").as_array().map(|a| a.len()), Some(2));
        assert_eq!(s.get("session_layout")["tabs"][0]["pinned"], true);
        assert_eq!(s.get("reading_list")[0]["title"], "R");
        assert_eq!(s.get_str("selected"), "anthropic");
        assert_eq!(s.get_str("search_engine"), "duck");
        assert!(!s.get_bool("token_saver", true));
        assert_eq!(s.get("custom")[0]["id"], "mine");
        // what belongs to the running Python app, or to its window, or is a secret, stays there
        for k in ["running", "api_key_gemini"] {
            assert!(s.get(k).is_null(), "{k} is not imported");
        }
        assert_ne!(s.get("window"), json!("qt-blob"), "the Python Pelagic's window state is not imported");
    }

    #[test]
    fn a_damaged_file_is_kept() {
        let f = Folder::new("damaged");
        fs::write(f.0.join("bookmarks.json"), "[{\"url\": \"https://mine.example/\", ").unwrap();
        fs::write(f.0.join("sync_state.json"), "{}").unwrap();
        let mut s = Store::open(f.0.clone());
        assert!(s.bookmarks.is_empty() && s.incomplete && !s.some_file_off_limits());
        assert!(s.take_problems()[0].starts_with("Your bookmarks file is damaged"));
        assert!(!f.0.join("sync_state.json").exists(), "sync mustn't take the missing bookmarks for deletions");
        s.toggle_bookmark("https://new.example/", "New");
        let kept = f.names("bookmarks.json.damaged-");
        assert_eq!(kept.len(), 1);
        assert!(f.read(&kept[0]).contains("mine.example"));
        assert!(f.read("bookmarks.json").contains("new.example"));
        // opening a file that is still damaged doesn't make another copy
        fs::write(f.0.join("settings.json"), "[1, 2]").unwrap();
        Store::open(f.0.clone());
        Store::open(f.0.clone());
        assert_eq!(f.names("settings.json.damaged-").len(), 1);
        // a byte-order mark, as some editors add, is not damage
        fs::write(f.0.join("settings.json"), "\u{feff}{\"home\": \"https://h.example/\"}").unwrap();
        assert_eq!(Store::open(f.0.clone()).get_str("home"), "https://h.example/");
    }

    #[test]
    fn an_unreadable_file_is_left_alone() {
        let f = Folder::new("unreadable");
        fs::create_dir(f.0.join("bookmarks.json")).unwrap(); // reading it fails, and not with "no such file"
        fs::write(f.0.join("bookmarks.json").join("inside"), "x").unwrap();
        let mut s = Store::open(f.0.clone());
        assert!(s.some_file_off_limits());
        assert!(s.take_problems()[0].contains("won't write over it"));
        s.toggle_bookmark("https://new.example/", "New");
        s.flush();
        assert_eq!(s.unsaved(), ["bookmarks"]);
        assert!(s.stuck());
        assert_eq!(f.read("bookmarks.json/inside"), "x");
    }

    #[test]
    fn history_survives_a_crash_after_a_checkpoint() {
        let f = Folder::new("crash");
        let mut s = Store::open(f.0.clone());
        s.add_history("https://one.example/", "One");
        s.autosave();
        assert_eq!(s.unsaved(), ["history"], "not written on every tick");
        assert!(!s.stuck(), "waiting for its turn is not a failure");
        s.history_saved = Instant::now() - HISTORY_EVERY;
        s.autosave();
        s.add_history("https://two.example/", "Two");
        drop(s); // the program dies without closing properly
        let again = Store::open(f.0.clone());
        assert_eq!(again.history.iter().map(|e| e.url.as_str()).collect::<Vec<_>>(), ["https://one.example/"]);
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
