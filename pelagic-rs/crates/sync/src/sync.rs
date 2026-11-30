//! Sync between computers through a folder that OneDrive, Google Drive, Dropbox (or a USB stick) keeps in step —
//! a port of sync.py that reads and writes the same folder format, so the Python and Rust apps sync together.
//!
//! Each computer writes `<sync folder>/Pelagic Sync/<profile id>/<device id>.json` and reads the others':
//!
//! ```text
//! {"name": "<host name>", "device": "<device id>", "time": <float>, "version": 1,
//!  "open": {"bookmarks": {key: {"t": <float>, "r": <record or null>}}, "folders": …, "reading": …, "history": …},
//!  "vault": "<base64 sealed JSON {"logins": {…}, "addresses": {…}, "cards": {…}}>"}     (only with a passphrase)
//! ```
//!
//! `r: null` is a deletion (kept for [`TOMBSTONE_DAYS`]); the entry with the newest `t` wins. The passphrase folder
//! files are `vault-salt` (base64 of 16 bytes) and `vault-check` (`pelagic-sync` sealed with the key). Local state
//! (what was last synced: `{collection: {key: [digest or null, t]}}`) is `<profile>/sync_state.json`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::crypto::{self, VaultKey};
use crate::pyjson::{self, float, py_eq, truthy};
use crate::util;

pub const HISTORY_DAYS: u64 = 90;
pub const TOMBSTONE_DAYS: u64 = 120;
/// How often the app runs a sync round (Python: `INTERVAL_MS`).
pub const INTERVAL: Duration = Duration::from_secs(5 * 60);
pub const INTERVAL_MS: u64 = 5 * 60 * 1000;
/// The app's first round after start (Python: `QTimer.singleShot(8000, …)`).
pub const FIRST_SYNC_DELAY: Duration = Duration::from_secs(8);
pub const SYNC_DIR: &str = "Pelagic Sync";
pub const STATE_FILE: &str = "sync_state.json";
const CHECK_TEXT: &[u8] = b"pelagic-sync";

/// Report when no sync folder is set.
pub const REPORT_OFF: &str = "Sync is off.";
/// Folder problem text for [`set_passphrase`].
pub const NO_FOLDER: &str = "Choose a sync folder first.";
pub const WRONG_PASSPHRASE: &str = "That isn't the sync passphrase used on your other computer.";

/// The synced collections, in the order a round processes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Collection {
    Bookmarks,
    Folders,
    Reading,
    History,
    Logins,
    Addresses,
    Cards,
}

impl Collection {
    pub const OPEN: [Collection; 4] = [Collection::Bookmarks, Collection::Folders, Collection::Reading, Collection::History];
    pub const SECRET: [Collection; 3] = [Collection::Logins, Collection::Addresses, Collection::Cards];

    /// The name used in the folder files and sync_state.json.
    pub fn name(self) -> &'static str {
        match self {
            Collection::Bookmarks => "bookmarks",
            Collection::Folders => "folders",
            Collection::Reading => "reading",
            Collection::History => "history",
            Collection::Logins => "logins",
            Collection::Addresses => "addresses",
            Collection::Cards => "cards",
        }
    }

    pub fn is_secret(self) -> bool {
        Self::SECRET.contains(&self)
    }
}

/// Field names of the secret records, as Python writes them (autofill.ADDRESS_FIELDS / CARD_FIELDS).
pub const LOGIN_FIELDS: [&str; 4] = ["origin", "username", "password", "note"];
pub const ADDRESS_FIELDS: [&str; 10] =
    ["name", "organization", "street", "street2", "city", "state", "postal", "country", "tel", "email"];
pub const CARD_FIELDS: [&str; 5] = ["cc_name", "cc_number", "cc_month", "cc_year", "nickname"];

/// Key of a login record: `origin + "\0" + username`. (Addresses are keyed by their id, cards by `cc_number`.)
pub fn login_key(origin: &str, username: &str) -> String {
    format!("{origin}\0{username}")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    /// "" = no folder.
    pub folder: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReadingItem {
    pub url: String,
    pub title: String,
    /// Time added (seconds since the epoch).
    pub added: f64,
    pub read: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visits: i64,
    /// Last visit (seconds since the epoch).
    pub last: f64,
}

/// The app's data, as sync reads and changes it (Python: `Collections`). One per profile.
///
/// Secret records are opaque JSON objects keyed as Python keys them, so both apps agree:
/// logins `login_key(origin, username)` → `{"origin","username","password","note"}`;
/// addresses `<id>` → the [`ADDRESS_FIELDS`]; cards `<cc_number>` → the [`CARD_FIELDS`] (missing fields = "").
pub trait SyncData {
    fn bookmarks(&self) -> Vec<Bookmark>;
    /// Every bookmark folder name (including empty folders).
    fn folders(&self) -> Vec<String>;
    fn reading_list(&self) -> Vec<ReadingItem>;
    /// History entries whose last visit is at or after `since`.
    fn history_since(&self, since: f64) -> Vec<HistoryEntry>;
    /// Is `url` in history at all (also outside the 90-day window)?
    fn has_history(&self, url: &str) -> bool;

    /// Remove `removes`, then add each upsert, or edit its title/folder when the url is already bookmarked.
    fn apply_bookmarks(&mut self, upserts: &[Bookmark], removes: &[String]);
    /// Create `added` folders, then delete `removed` ones keeping their bookmarks.
    fn apply_folders(&mut self, added: &[String], removed: &[String]);
    /// Remove `removes`, replace/insert `upserts` by url; Python keeps the list sorted newest `added` first.
    fn apply_reading_list(&mut self, upserts: &[ReadingItem], removes: &[String]);
    /// Delete `removes`; insert upserts, or for an existing url set the title and take the max of visits and last.
    fn apply_history(&mut self, upserts: &[HistoryEntry], removes: &[String]);

    /// Does this profile have a store for `kind` (Python skips logins without a password store, etc.)?
    fn has_secrets(&self, _kind: Collection) -> bool {
        true
    }
    /// All records of a secret collection (`Logins`, `Addresses`, `Cards`), keyed as described above.
    fn secrets(&self, kind: Collection) -> Map<String, Value>;
    /// Delete `removes` keys, then create or update each upsert (Python: a new login gets a fresh id and
    /// created time; an existing one keeps its id and gets `updated` = now; cards are matched by number).
    fn apply_secrets(&mut self, kind: Collection, upserts: &Map<String, Value>, removes: &[String]);
}

// ---------------------------------------------------------------- places and settings
/// `<sync folder>/Pelagic Sync/<profile id>`.
pub fn profile_folder(sync_folder: &Path, profile_id: &str) -> PathBuf {
    sync_folder.join(SYNC_DIR).join(profile_id)
}

/// Name of the stored vault key ("API keys" store in Python): `sync-vault-<profile id>`.
pub fn vault_key_name(profile_id: &str) -> String {
    format!("sync-vault-{profile_id}")
}

/// A new device id (setting "sync_device"): 12 hex digits.
pub fn new_device_id() -> String {
    util::random_hex(12)
}

/// The name other computers see in their report (Python: `socket.gethostname()`).
pub fn default_device_name() -> String {
    util::host_name()
}

/// What one round needs from the app's settings.
#[derive(Clone, Debug)]
pub struct SyncConfig {
    /// Setting "sync_folder"; None (or '') = sync off.
    pub sync_folder: Option<PathBuf>,
    pub profile_id: String,
    /// Setting "sync_device" (create it once with [`new_device_id`]).
    pub device_id: String,
    pub device_name: String,
    /// `<profile folder>/sync_state.json`.
    pub state_file: PathBuf,
    /// The stored vault key, only when setting "sync_secrets" is on.
    pub vault_key: Option<VaultKey>,
}

impl SyncConfig {
    pub fn folder(&self) -> Option<PathBuf> {
        self.sync_folder
            .as_ref()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|f| profile_folder(f, &self.profile_id))
    }
}

/// Checks the passphrase against the folder's (or sets it for a new folder). Ok(key) to store under
/// [`vault_key_name`] (as `key.to_hex()`), or the problem to show.
pub fn set_passphrase(cfg: &SyncConfig, passphrase: &str) -> Result<VaultKey, String> {
    let folder = cfg.folder().ok_or_else(|| NO_FOLDER.to_string())?;
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let (salt_file, check_file) = (folder.join("vault-salt"), folder.join("vault-check"));
    if !salt_file.exists() {
        fs::write(&salt_file, crypto::b64encode(&util::random_bytes(16))).map_err(|e| e.to_string())?;
    }
    let salt_text = fs::read_to_string(&salt_file).map_err(|e| e.to_string())?;
    let salt = crypto::b64decode(&salt_text).ok_or_else(|| "The sync folder's vault-salt is damaged.".to_string())?;
    let key = crypto::derive_key(passphrase, &salt);
    if check_file.exists() {
        let text = fs::read_to_string(&check_file).map_err(|e| e.to_string())?;
        if crypto::unseal(&text, &key).ok().as_deref() != Some(CHECK_TEXT) {
            return Err(WRONG_PASSPHRASE.into());
        }
    } else {
        fs::write(&check_file, crypto::seal(CHECK_TEXT, &key)).map_err(|e| e.to_string())?;
    }
    Ok(key)
}

/// `sha256(json.dumps(rec, sort_keys=True))[:20]`.
pub fn digest(rec: &Value) -> String {
    let h = Sha256::digest(pyjson::dumps(rec, true).as_bytes());
    util::hex(&h)[..20].to_string()
}

/// Python's `round(x, 3)` (correctly rounded through the decimal string).
fn round3(x: f64) -> f64 {
    format!("{x:.3}").parse().unwrap_or(x)
}

// ---------------------------------------------------------------- records <-> JSON
fn str_of(r: &Map<String, Value>, k: &str) -> String {
    match r.get(k) {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

fn num_of(r: &Map<String, Value>, k: &str) -> Option<f64> {
    match r.get(k)? {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as u8 as f64),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn local_items(c: Collection, data: &dyn SyncData, now: f64) -> IndexMap<String, Value> {
    let mut out = IndexMap::new();
    match c {
        Collection::Bookmarks => {
            for b in data.bookmarks() {
                out.insert(b.url, obj(vec![("title", b.title.into()), ("folder", b.folder.into())]));
            }
        }
        Collection::Folders => {
            for f in data.folders() {
                out.insert(f, Value::Object(Map::new()));
            }
        }
        Collection::Reading => {
            for e in data.reading_list() {
                out.insert(e.url, obj(vec![("title", e.title.into()), ("added", float(e.added)), ("read", e.read.into())]));
            }
        }
        Collection::History => {
            for h in data.history_since(now - (HISTORY_DAYS * 86400) as f64) {
                out.insert(
                    h.url,
                    obj(vec![("title", h.title.into()), ("visits", h.visits.into()), ("last", float(round3(h.last)))]),
                );
            }
        }
        _ => {
            for (k, v) in data.secrets(c) {
                out.insert(k, v);
            }
        }
    }
    out
}

fn apply(c: Collection, data: &mut dyn SyncData, upserts: &IndexMap<String, Map<String, Value>>, removes: &[String]) {
    match c {
        Collection::Bookmarks => {
            let ups: Vec<Bookmark> = upserts
                .iter()
                .map(|(u, r)| Bookmark { url: u.clone(), title: str_of(r, "title"), folder: str_of(r, "folder") })
                .collect();
            data.apply_bookmarks(&ups, removes);
        }
        Collection::Folders => {
            let added: Vec<String> = upserts.keys().cloned().collect();
            data.apply_folders(&added, removes);
        }
        Collection::Reading => {
            let ups: Vec<ReadingItem> = upserts
                .iter()
                .map(|(u, r)| ReadingItem {
                    url: u.clone(),
                    title: Some(str_of(r, "title")).filter(|t| !t.is_empty()).unwrap_or_else(|| u.clone()),
                    added: num_of(r, "added").unwrap_or(0.0),
                    read: truthy(r.get("read")),
                })
                .collect();
            data.apply_reading_list(&ups, removes);
        }
        Collection::History => {
            let ups: Vec<HistoryEntry> = upserts
                .iter()
                .map(|(u, r)| HistoryEntry {
                    url: u.clone(),
                    title: Some(str_of(r, "title")).filter(|t| !t.is_empty()).unwrap_or_else(|| u.clone()),
                    visits: num_of(r, "visits").filter(|v| *v != 0.0).map(|v| v as i64).unwrap_or(1),
                    last: num_of(r, "last").unwrap_or(0.0),
                })
                .collect();
            data.apply_history(&ups, removes);
        }
        _ => {
            let ups: Map<String, Value> = upserts.iter().map(|(k, r)| (k.clone(), Value::Object(r.clone()))).collect();
            data.apply_secrets(c, &ups, removes);
        }
    }
}

/// Record field order as Python builds each collection's records.
fn field_order(c: Collection) -> &'static [&'static str] {
    match c {
        Collection::Bookmarks => &["title", "folder"],
        Collection::Folders => &[],
        Collection::Reading => &["title", "added", "read"],
        Collection::History => &["title", "visits", "last"],
        Collection::Logins => &LOGIN_FIELDS,
        Collection::Addresses => &ADDRESS_FIELDS,
        Collection::Cards => &CARD_FIELDS,
    }
}

// ---------------------------------------------------------------- the round
#[derive(Clone, Debug)]
enum Rec {
    Data(Value), // a dict, or any other non-null value another device wrote
    Deleted,
    Keep, // aged out of the local history window: not written, not deleted
}

#[derive(Clone, Debug)]
struct Entry {
    t: f64,
    r: Rec,
}

/// The result of one round.
#[derive(Clone, Debug, Default)]
pub struct SyncReport {
    /// The text shown to the user, e.g. "Synced with 1 other computer (LAPTOP): 3 changes brought in."
    pub text: String,
    /// When the round ran (store as setting "sync_last"); 0 when sync is off.
    pub time: f64,
    pub changed: usize,
    pub devices: Vec<String>,
    pub problems: Vec<String>,
}

/// One per profile: serialises rounds and keeps the last report (Python: `FolderSync`).
#[derive(Default)]
pub struct FolderSync {
    lock: Mutex<()>,
    last_report: Mutex<String>,
}

impl FolderSync {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last_report(&self) -> String {
        self.last_report.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// One sync round (any thread). Errors are I/O failures writing the folder or state ("Sync failed: …").
    pub fn run(&self, cfg: &SyncConfig, data: &mut dyn SyncData) -> io::Result<SyncReport> {
        self.run_at(cfg, data, util::now())
    }

    /// [`run`](Self::run) at a given time (for tests).
    pub fn run_at(&self, cfg: &SyncConfig, data: &mut dyn SyncData, now: f64) -> io::Result<SyncReport> {
        let Some(folder) = cfg.folder() else {
            return Ok(SyncReport { text: REPORT_OFF.into(), ..Default::default() });
        };
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let report = run_round(cfg, &folder, data, now)?;
        *self.last_report.lock().unwrap_or_else(|e| e.into_inner()) = report.text.clone();
        Ok(report)
    }
}

fn read_others(folder: &Path, me: &str, key: Option<&VaultKey>) -> (Vec<Map<String, Value>>, Vec<String>, Vec<String>) {
    let mut files: Vec<PathBuf> = fs::read_dir(folder)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let (mut others, mut devices, mut problems) = (Vec::new(), Vec::new(), Vec::new());
    for f in files {
        let stem = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if stem == me {
            continue;
        }
        // half-synced by the cloud drive: next round
        let Some(Value::Object(doc)) = util::load_json(&f) else { continue };
        let name = match doc.get("name") {
            Some(v) if truthy(Some(v)) => v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()),
            _ => stem.clone(),
        };
        devices.push(name.clone());
        let mut data = match doc.get("open") {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        if let (Some(key), Some(vault)) = (key, doc.get("vault").filter(|v| truthy(Some(v)))) {
            let opened = vault
                .as_str()
                .ok_or_else(|| crypto::VaultError::NotAVault.to_string())
                .and_then(|b| crypto::unseal(b, key).map_err(|e| e.to_string()))
                .and_then(|plain| serde_json::from_slice::<Value>(&plain).map_err(|e| e.to_string()));
            match opened {
                Ok(Value::Object(m)) => data.extend(m),
                Ok(_) => problems.push(format!("{name}: not a Pelagic vault")),
                Err(e) => problems.push(format!("{name}: {e}")),
            }
        }
        others.push(data);
    }
    (others, devices, problems)
}

fn run_round(cfg: &SyncConfig, folder: &Path, data: &mut dyn SyncData, now: f64) -> io::Result<SyncReport> {
    fs::create_dir_all(folder)?;
    let me = cfg.device_id.as_str();
    let key = cfg.vault_key.as_ref();
    let names: Vec<Collection> = Collection::OPEN
        .into_iter()
        .chain(Collection::SECRET.into_iter().filter(|c| key.is_some() && data.has_secrets(*c)))
        .collect();
    let mut state = match util::load_json(&cfg.state_file) {
        Some(Value::Object(m)) => m,
        _ => Map::new(),
    };
    let (others, devices, problems) = read_others(folder, me, key);
    let cutoff = now - (TOMBSTONE_DAYS * 86400) as f64;
    let mut changed = 0usize;
    let mut merged_all: Vec<(Collection, IndexMap<String, Entry>)> = Vec::new();

    for &c in &names {
        let name = c.name();
        let local = local_items(c, data, now);
        let prev = match state.get(name) {
            Some(Value::Object(m)) => m.clone(),
            _ => Map::new(),
        };
        let prev_of = |k: &str| -> Option<(Option<String>, f64)> {
            let arr = prev.get(k)?.as_array()?;
            let d = match arr.first()? {
                Value::String(s) => Some(s.clone()),
                Value::Null => None,
                other => Some(other.to_string()),
            };
            Some((d, arr.get(1).and_then(Value::as_f64).unwrap_or(0.0)))
        };
        let mut merged: IndexMap<String, Entry> = IndexMap::new();
        for (k, rec) in &local {
            let d = digest(rec);
            let stamp = if c == Collection::History { rec.get("last").and_then(Value::as_f64).filter(|t| *t != 0.0) } else { None };
            let t = stamp.unwrap_or_else(|| match prev_of(k) {
                Some((Some(pd), pt)) if pd == d => pt,
                _ => now,
            });
            merged.insert(k.clone(), Entry { t, r: Rec::Data(rec.clone()) });
        }
        for k in prev.keys() {
            if merged.contains_key(k) {
                continue;
            }
            let Some((pd, pt)) = prev_of(k) else { continue };
            let gone = c != Collection::History || !data.has_history(k);
            if pd.is_none() || gone {
                merged.insert(k.clone(), Entry { t: if pd.is_none() { pt } else { now }, r: Rec::Deleted }); // deleted here
            } else {
                merged.insert(k.clone(), Entry { t: pt, r: Rec::Keep }); // just aged out locally
            }
        }
        for other in &others {
            let Some(Value::Object(entries)) = other.get(name) else { continue };
            for (k, e) in entries {
                let Value::Object(e) = e else { continue };
                let t = num_of(e, "t").unwrap_or(0.0);
                if merged.get(k).is_none_or(|m| t > m.t) {
                    let r = match e.get("r") {
                        None | Some(Value::Null) => Rec::Deleted,
                        Some(Value::String(s)) if s == "keep" => Rec::Keep,
                        Some(v) => Rec::Data(v.clone()),
                    };
                    merged.insert(k.clone(), Entry { t, r });
                }
            }
        }
        let mut upserts: IndexMap<String, Map<String, Value>> = IndexMap::new();
        let mut removes: Vec<String> = Vec::new();
        for (k, e) in &merged {
            match &e.r {
                Rec::Data(Value::Object(r)) => {
                    let v = Value::Object(r.clone());
                    if !local.get(k).is_some_and(|l| py_eq(l, &v)) {
                        upserts.insert(k.clone(), r.clone());
                    }
                }
                // (history outside the 90-day window isn't in `local` but is still deleted)
                Rec::Deleted if local.contains_key(k) || c == Collection::History => removes.push(k.clone()),
                _ => {}
            }
        }
        if !upserts.is_empty() || !removes.is_empty() {
            apply(c, data, &upserts, &removes);
            changed += upserts.len() + removes.iter().filter(|k| local.contains_key(*k)).count();
        }
        merged.retain(|_, e| match e.r {
            Rec::Keep => false,
            Rec::Deleted => e.t > cutoff,
            Rec::Data(_) => true,
        });
        let st: Map<String, Value> = merged
            .iter()
            .map(|(k, e)| {
                let d = match &e.r {
                    Rec::Data(r) => Value::String(digest(r)),
                    _ => Value::Null,
                };
                (k.clone(), Value::Array(vec![d, float(e.t)]))
            })
            .collect();
        state.insert(name.to_string(), Value::Object(st));
        merged_all.push((c, merged));
    }

    // Written by hand so keys keep Python's order ({"t", "r"}, record fields as Python builds them).
    let section = |secret: bool| -> String {
        let parts: Vec<String> = merged_all
            .iter()
            .filter(|(c, _)| c.is_secret() == secret)
            .map(|(c, m)| {
                let entries: Vec<String> = m
                    .iter()
                    .map(|(k, e)| {
                        let r = match &e.r {
                            Rec::Data(Value::Object(rec)) => pyjson::dumps_keyed(rec, field_order(*c)),
                            Rec::Data(v) => pyjson::dumps(v, false),
                            _ => "null".into(),
                        };
                        format!("{}: {{\"t\": {}, \"r\": {r}}}", pyjson::dumps_str(k), pyjson::float_repr(e.t))
                    })
                    .collect();
                format!("{}: {{{}}}", pyjson::dumps_str(c.name()), entries.join(", "))
            })
            .collect();
        format!("{{{}}}", parts.join(", "))
    };
    let mut doc = format!(
        "{{\"name\": {}, \"device\": {}, \"time\": {}, \"version\": 1, \"open\": {}",
        pyjson::dumps_str(&cfg.device_name),
        pyjson::dumps_str(me),
        pyjson::float_repr(now),
        section(false)
    );
    if let Some(key) = key {
        doc += &format!(", \"vault\": {}", pyjson::dumps_str(&crypto::seal(section(true).as_bytes(), key)));
    }
    doc.push('}');
    util::write_replace(
        &folder.join(format!("{me}.json")),
        &folder.join(format!("{me}.json.tmp")),
        doc.as_bytes(),
    )?;
    if let Some(dir) = cfg.state_file.parent() {
        fs::create_dir_all(dir)?;
    }
    util::write_replace(
        &cfg.state_file,
        &cfg.state_file.with_extension("tmp"),
        pyjson::dumps(&Value::Object(state), false).as_bytes(),
    )?;

    let mut text = format!("Synced with {} other computer{}", devices.len(), if devices.len() != 1 { "s" } else { "" });
    if !devices.is_empty() {
        text += &format!(" ({})", devices.join(", "));
    }
    text += &format!(": {changed} change{} brought in.", if changed != 1 { "s" } else { "" });
    if !problems.is_empty() {
        text += &format!(" Passwords couldn't be read from {}.", problems.join("; "));
    }
    Ok(SyncReport { text, time: now, changed, devices, problems })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_matches_python() {
        // python: hashlib.sha256(json.dumps({"title": "A site", "folder": "Work"}, sort_keys=True).encode()).hexdigest()[:20]
        let rec = serde_json::json!({"title": "A site", "folder": "Work"});
        assert_eq!(pyjson::dumps(&rec, true), r#"{"folder": "Work", "title": "A site"}"#);
        assert_eq!(digest(&rec).len(), 20);
    }

    #[test]
    fn round3_like_python() {
        assert_eq!(round3(1764500000.12345), 1764500000.123);
        assert_eq!(round3(2.0), 2.0);
    }
}
