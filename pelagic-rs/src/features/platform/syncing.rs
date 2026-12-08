//! Folder sync (sync.py + sync_ui.py): bookmarks, folders, the reading list and history — plus, with a sync
//! passphrase, passwords, addresses and cards — through a folder that OneDrive/Google Drive/Dropbox keeps in step.
//! Same folder format as the Python app. Runs 8 s after start, every 5 minutes and on exit.
//!
//! Settings: "sync_folder" ("" = off), "sync_secrets", "sync_device", "sync_last". The vault key from the
//! passphrase is kept in `<profile>/sync-vault.dat`, encrypted with vault::SecretBox (DPAPI on Windows).

use super::html::{esc, js, page as html_page};
use super::profile_id;
use crate::App;
use crate::pages_glue::Effect;
use crate::store::{Bookmark as StoreBookmark, HistoryEntry as StoreHistory, Store};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use sync::sync::{ADDRESS_FIELDS, CARD_FIELDS, login_key};
use sync::{Bookmark, Collection, FolderSync, HistoryEntry, ReadingItem, SyncConfig, SyncData, VaultKey};
use vault::{AutofillStore, Kind, LoginChanges, PasswordStore, SecretBox};

const KEY_FILE: &str = "sync-vault.dat";

pub struct SyncState {
    engine: Arc<FolderSync>,
    running: Arc<AtomicBool>,
    started: Instant,
    last_round: Option<Instant>,
}

impl Default for SyncState {
    fn default() -> Self {
        SyncState { engine: Arc::new(FolderSync::new()), running: Arc::default(), started: Instant::now(), last_round: None }
    }
}

/// What the sync page shows under "Sync now" (one profile per process, so one status).
static STATUS: Mutex<String> = Mutex::new(String::new());

fn set_status(s: &str) {
    *STATUS.lock().unwrap() = s.to_string();
}

// ---------------------------------------------------------------- the vault key
fn key_path(root: &Path) -> PathBuf {
    root.join(KEY_FILE)
}

pub fn vault_key(root: &Path) -> Option<VaultKey> {
    let text = std::fs::read_to_string(key_path(root)).ok()?;
    let raw = sync::crypto::b64decode(text.trim())?;
    let plain = SecretBox::new(root).unprotect(&raw).ok()?;
    VaultKey::from_hex(std::str::from_utf8(&plain).ok()?)
}

fn save_vault_key(root: &Path, key: &VaultKey) -> Result<(), String> {
    let raw = SecretBox::new(root).protect(key.to_hex().as_bytes()).map_err(|e| e.to_string())?;
    std::fs::write(key_path(root), sync::crypto::b64encode(&raw)).map_err(|e| e.to_string())
}

fn forget_vault_key(root: &Path) {
    let _ = std::fs::remove_file(key_path(root));
}

// ---------------------------------------------------------------- settings -> config
fn config(store: &mut Store) -> SyncConfig {
    let mut device = store.get_str("sync_device");
    if device.is_empty() {
        device = sync::sync::new_device_id();
        store.set("sync_device", json!(device));
    }
    let folder = store.get_str("sync_folder");
    let root = store.root.clone();
    SyncConfig {
        sync_folder: (!folder.trim().is_empty()).then(|| PathBuf::from(folder.trim())),
        profile_id: profile_id(&root),
        device_id: device,
        device_name: sync::sync::default_device_name(),
        state_file: root.join(sync::sync::STATE_FILE),
        vault_key: if store.get_bool("sync_secrets", false) { vault_key(&root) } else { None },
    }
}

// ---------------------------------------------------------------- the app's data
/// The profile's data as sync sees it: the Store (bookmarks, folders, history, reading list setting) and the
/// encrypted password and autofill files.
pub struct AppData {
    store: Arc<Mutex<Store>>,
    passwords: PasswordStore,
    autofill: AutofillStore,
}

impl AppData {
    pub fn new(store: Arc<Mutex<Store>>) -> AppData {
        let root = store.lock().unwrap().root.clone();
        let sb = Arc::new(SecretBox::new(&root));
        AppData { passwords: PasswordStore::new(&root, sb.clone()), autofill: AutofillStore::new(&root, sb), store }
    }
}

fn s(r: &Value, k: &str) -> String {
    match r.get(k) {
        Some(Value::String(v)) => v.clone(),
        _ => String::new(),
    }
}

fn fields_of(r: &Value, keys: &[&str]) -> HashMap<String, String> {
    keys.iter().map(|k| (k.to_string(), s(r, k))).collect()
}

fn reading_items(store: &Store) -> Vec<ReadingItem> {
    store.get("reading_list").as_array().into_iter().flatten().filter_map(|e| {
        let url = e.get("url")?.as_str()?.to_string();
        if url.is_empty() {
            return None;
        }
        Some(ReadingItem {
            title: s(e, "title"),
            added: e.get("added").and_then(Value::as_f64).unwrap_or(0.0),
            read: e.get("read").and_then(Value::as_bool).unwrap_or(false),
            url,
        })
    }).collect()
}

impl SyncData for AppData {
    fn bookmarks(&self) -> Vec<Bookmark> {
        self.store.lock().unwrap().bookmarks.iter()
            .map(|b| Bookmark { url: b.url.clone(), title: b.title.clone(), folder: b.folder.clone().unwrap_or_default() })
            .collect()
    }

    fn folders(&self) -> Vec<String> {
        let st = self.store.lock().unwrap();
        let mut out = st.folders.clone();
        for b in &st.bookmarks {
            if let Some(f) = b.folder.as_ref().filter(|f| !f.is_empty() && !out.contains(f)) {
                out.push(f.clone());
            }
        }
        out
    }

    fn reading_list(&self) -> Vec<ReadingItem> {
        reading_items(&self.store.lock().unwrap())
    }

    fn history_since(&self, since: f64) -> Vec<HistoryEntry> {
        self.store.lock().unwrap().history.iter().filter(|h| h.last >= since)
            .map(|h| HistoryEntry { url: h.url.clone(), title: h.title.clone(), visits: h.visits as i64, last: h.last })
            .collect()
    }

    fn has_history(&self, url: &str) -> bool {
        self.store.lock().unwrap().history.iter().any(|h| h.url == url)
    }

    fn apply_bookmarks(&mut self, upserts: &[Bookmark], removes: &[String]) {
        let mut st = self.store.lock().unwrap();
        st.bookmarks.retain(|b| !removes.contains(&b.url));
        for u in upserts {
            let folder = (!u.folder.is_empty()).then(|| u.folder.clone());
            match st.bookmarks.iter_mut().find(|b| b.url == u.url) {
                Some(b) => {
                    b.title = u.title.clone();
                    b.folder = folder;
                }
                None => st.bookmarks.push(StoreBookmark {
                    url: u.url.clone(),
                    title: if u.title.is_empty() { u.url.clone() } else { u.title.clone() },
                    folder,
                }),
            }
        }
        st.save_bookmarks();
    }

    fn apply_folders(&mut self, added: &[String], removed: &[String]) {
        let mut st = self.store.lock().unwrap();
        for f in added {
            st.add_folder(f);
        }
        for f in removed {
            st.delete_folder(f, true);
        }
    }

    fn apply_reading_list(&mut self, upserts: &[ReadingItem], removes: &[String]) {
        let mut st = self.store.lock().unwrap();
        let mut items = reading_items(&st);
        items.retain(|e| !removes.contains(&e.url));
        for u in upserts {
            items.retain(|e| e.url != u.url);
            items.push(u.clone());
        }
        items.sort_by(|a, b| b.added.partial_cmp(&a.added).unwrap_or(std::cmp::Ordering::Equal));
        let v: Vec<Value> = items.iter()
            .map(|e| json!({"url": e.url, "title": e.title, "added": e.added, "read": e.read})).collect();
        st.set("reading_list", Value::Array(v));
    }

    fn apply_history(&mut self, upserts: &[HistoryEntry], removes: &[String]) {
        let mut st = self.store.lock().unwrap();
        st.history.retain(|h| !removes.contains(&h.url));
        for u in upserts {
            match st.history.iter_mut().find(|h| h.url == u.url) {
                Some(h) => {
                    h.title = u.title.clone();
                    h.visits = h.visits.max(u.visits.clamp(0, u32::MAX as i64) as u32);
                    h.last = h.last.max(u.last);
                }
                None => st.history.push(StoreHistory {
                    url: u.url.clone(), title: u.title.clone(), visits: u.visits.clamp(1, u32::MAX as i64) as u32, last: u.last,
                }),
            }
        }
        st.remove_history("\u{0}");
    }

    fn has_secrets(&self, kind: Collection) -> bool {
        match kind {
            Collection::Logins => self.passwords.unreadable().is_none(),
            Collection::Addresses | Collection::Cards => self.autofill.unreadable().is_none(),
            _ => false,
        }
    }

    fn secrets(&self, kind: Collection) -> Map<String, Value> {
        let mut out = Map::new();
        match kind {
            Collection::Logins => {
                for x in self.passwords.logins() {
                    out.insert(login_key(&x.origin, &x.username),
                               json!({"origin": x.origin, "username": x.username, "password": x.password, "note": x.note}));
                }
            }
            Collection::Addresses => {
                for x in self.autofill.items(Kind::Addresses) {
                    let rec: Map<String, Value> = ADDRESS_FIELDS.iter().map(|k| (k.to_string(), json!(x.field(k)))).collect();
                    out.insert(x.id().to_string(), Value::Object(rec));
                }
            }
            Collection::Cards => {
                for x in self.autofill.items(Kind::Cards) {
                    let rec: Map<String, Value> = CARD_FIELDS.iter().map(|k| (k.to_string(), json!(x.field(k)))).collect();
                    out.insert(x.field("cc_number").to_string(), Value::Object(rec));
                }
            }
            _ => {}
        }
        out
    }

    fn apply_secrets(&mut self, kind: Collection, upserts: &Map<String, Value>, removes: &[String]) {
        match kind {
            Collection::Logins => {
                let by_key: HashMap<String, String> = self.passwords.logins().into_iter()
                    .map(|x| (login_key(&x.origin, &x.username), x.id)).collect();
                for k in removes {
                    if let Some(id) = by_key.get(k) {
                        let _ = self.passwords.delete(id);
                    }
                }
                for (k, r) in upserts {
                    let (origin, username, password, note) = (s(r, "origin"), s(r, "username"), s(r, "password"), s(r, "note"));
                    match by_key.get(k) {
                        Some(id) => {
                            let _ = self.passwords.update(id, LoginChanges {
                                origin: Some(origin), username: Some(username), password: Some(password), note: Some(note) });
                        }
                        None => {
                            let _ = self.passwords.add(&origin, &username, &password, &note);
                        }
                    }
                }
            }
            Collection::Addresses => {
                for k in removes {
                    let _ = self.autofill.delete(Kind::Addresses, k);
                }
                for (k, r) in upserts {
                    let _ = self.autofill.save(Kind::Addresses, &fields_of(r, &ADDRESS_FIELDS), Some(k));
                }
            }
            Collection::Cards => {
                let by_number: HashMap<String, String> = self.autofill.items(Kind::Cards).into_iter()
                    .map(|x| (x.field("cc_number").to_string(), x.id().to_string())).collect();
                for k in removes {
                    if let Some(id) = by_number.get(k) {
                        let _ = self.autofill.delete(Kind::Cards, id);
                    }
                }
                for (k, r) in upserts {
                    let _ = self.autofill.save(Kind::Cards, &fields_of(r, &CARD_FIELDS), by_number.get(k).map(String::as_str));
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- running rounds
/// One round on a worker thread (skipped when sync is off or a round is running).
pub fn sync_now(app: &mut App) {
    let cfg = config(&mut app.store.lock().unwrap());
    if cfg.folder().is_none() || held_back(app) {
        return;
    }
    let st = &mut app.features.platform.sync;
    if st.running.swap(true, Ordering::SeqCst) {
        return;
    }
    st.last_round = Some(Instant::now());
    set_status("Syncing…");
    let (engine, running, store, ui) = (st.engine.clone(), st.running.clone(), app.store.clone(), app.ui());
    std::thread::spawn(move || {
        let mut data = AppData::new(store);
        let result = engine.run(&cfg, &mut data);
        running.store(false, Ordering::SeqCst);
        ui.run(move |app| {
            match result {
                Ok(r) => {
                    set_status(&r.text);
                    if r.time > 0.0 {
                        app.store.lock().unwrap().set("sync_last", json!(r.time));
                    }
                }
                Err(e) => set_status(&format!("Sync failed: {e}")),
            }
            app.render();
            app.refresh_internal("sync");
            app.refresh_internal("bookmarks");
        });
    });
}

pub fn start(app: &mut App) {
    app.features.platform.sync.started = Instant::now();
    app.ui().later(sync::sync::FIRST_SYNC_DELAY.as_millis() as u64, sync_now);
}

pub fn tick(app: &mut App) {
    let st = &app.features.platform.sync;
    let due = match st.last_round {
        Some(t) => t.elapsed() >= sync::sync::INTERVAL,
        None => st.started.elapsed() >= sync::sync::INTERVAL, // the first round is the +8 s one
    };
    if due {
        sync_now(app);
    }
}

/// A file Pelagic couldn't read must not be synced: what arrived for it couldn't be kept, and the next round would
/// take it for deleted here.
fn held_back(app: &App) -> bool {
    let held = app.store.lock().unwrap().some_file_off_limits();
    if held {
        set_status("Sync is paused: some of your data couldn't be read when Pelagic started. Restart Pelagic to try again.");
    }
    held
}

/// The window is closing: one last round (blocking), so the other computers see the latest.
pub fn exit(app: &mut App) {
    let cfg = config(&mut app.store.lock().unwrap());
    if cfg.folder().is_none() || held_back(app) {
        return;
    }
    let engine = app.features.platform.sync.engine.clone();
    let mut data = AppData::new(app.store.clone());
    if let Ok(r) = engine.run(&cfg, &mut data) {
        if r.time > 0.0 {
            app.store.lock().unwrap().set("sync_last", json!(r.time));
        }
    }
}

/// OneDrive if it's set up (it usually is on Windows), else nothing.
fn suggested_folder() -> String {
    ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"].iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|p| Path::new(p).is_dir())
        .unwrap_or_default()
}

fn set_folder(app: &mut App, path: &str) {
    let path = path.trim().trim_matches('"').to_string();
    if path.is_empty() {
        return;
    }
    if !Path::new(&path).is_dir() {
        set_status("That folder doesn't exist. Pick a folder that OneDrive, Google Drive or Dropbox keeps in sync.");
        app.refresh_internal("sync");
        return;
    }
    let root = {
        let mut st = app.store.lock().unwrap();
        if st.get_str("sync_folder") != path {
            st.set("sync_folder", json!(path));
            forget_vault_key(&st.root); // a different folder has its own passphrase
            st.set("sync_secrets", json!(false));
        }
        st.root.clone()
    };
    let _ = root;
    sync_now(app);
    app.refresh_internal("sync");
}

/// A native folder picker without extra crates: Windows' own dialog through PowerShell, on a worker thread.
#[cfg(windows)]
fn browse(app: &mut App) {
    let ui = app.ui();
    let start = {
        let st = app.store.lock().unwrap();
        let f = st.get_str("sync_folder");
        if f.is_empty() { suggested_folder() } else { f }
    };
    std::thread::spawn(move || {
        use std::os::windows::process::CommandExt;
        let script = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; \
            $d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='Sync folder'; \
            $d.SelectedPath=$env:PELAGIC_PICK_START; \
            if($d.ShowDialog() -eq 'OK'){[Console]::Out.Write($d.SelectedPath)}";
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-NonInteractive", "-Command", script])
            .env("PELAGIC_PICK_START", start)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .output();
        if let Ok(o) = out {
            let path = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if !path.is_empty() {
                ui.run(move |app| set_folder(app, &path));
            }
        }
    });
}

#[cfg(not(windows))]
fn browse(_app: &mut App) {}

pub fn command(app: &mut App, cmd: &str, msg: &Value) -> Option<crate::pages_glue::Effect> {
    let text = |k: &str| msg[k].as_str().unwrap_or("").to_string();
    match cmd {
        "sync_folder" => set_folder(app, &text("path")),
        "sync_browse" => browse(app),
        "sync_off" => {
            {
                let mut st = app.store.lock().unwrap();
                st.set("sync_folder", json!(""));
                st.set("sync_secrets", json!(false));
                forget_vault_key(&st.root);
            }
            set_status("Sync is off. What was already synced stays on this computer.");
            app.refresh_internal("sync");
        }
        "sync_secrets" => {
            let on = msg["on"].as_bool().unwrap_or(false);
            let mut st = app.store.lock().unwrap();
            let has_key = vault_key(&st.root).is_some();
            if !on {
                st.set("sync_secrets", json!(false));
            } else if has_key {
                st.set("sync_secrets", json!(true));
            }
        }
        "sync_passphrase" => {
            let phrase = text("passphrase");
            if phrase.chars().count() < 8 {
                set_status("Use a passphrase of at least 8 characters.");
                app.refresh_internal("sync");
                return Some(Effect::None);
            }
            let cfg = config(&mut app.store.lock().unwrap());
            set_status("Checking the passphrase…");
            let ui = app.ui();
            // deriving the key (scrypt) takes a moment: off the UI thread
            std::thread::spawn(move || {
                let result = sync::sync::set_passphrase(&cfg, &phrase);
                ui.run(move |app| {
                    let root = app.store.lock().unwrap().root.clone();
                    match result.and_then(|key| save_vault_key(&root, &key)) {
                        Ok(()) => {
                            app.store.lock().unwrap().set("sync_secrets", json!(true));
                            sync_now(app);
                        }
                        Err(problem) => set_status(&problem),
                    }
                    app.refresh_internal("sync");
                });
            });
        }
        "sync_now" => {
            if app.store.lock().unwrap().get_str("sync_folder").is_empty() {
                set_status(sync::sync::REPORT_OFF);
            }
            sync_now(app);
            app.refresh_internal("sync");
        }
        _ => return None,
    }
    Some(Effect::None)
}

// ---------------------------------------------------------------- pelagic://sync
pub fn page(store: &Store) -> String {
    let folder = store.get_str("sync_folder");
    let on = !folder.is_empty();
    let has_key = vault_key(&store.root).is_some();
    let secrets = store.get_bool("sync_secrets", false) && has_key;
    let status = STATUS.lock().unwrap().clone();
    let data = json!({
        "on": on, "hasKey": has_key, "secrets": secrets, "status": status,
        "last": store.get("sync_last").as_f64().unwrap_or(0.0),
    });
    let body = format!(r#"<h1>Sync</h1>
<p>Keep bookmarks, the reading list and history the same on your computers. Pick a folder that OneDrive, Google Drive
or Dropbox keeps in sync, then pick the same folder in Pelagic on your other computer. Nothing is sent anywhere else.</p>
<div class=row><input id=path class=grow value="{folder}" placeholder="{placeholder}">
<button id=use>Use folder</button><button id=browse>Choose folder…</button><button id=off>Turn off</button></div>
<label><input type=checkbox id=secrets> Also sync passwords, addresses and cards, encrypted with a sync passphrase</label>
<div id=phraseRow style="margin-left:22px"><div class=row><input id=phrase type=password class=grow
placeholder="Sync passphrase (use the same one on each computer)"><button id=usePhrase>Use passphrase</button></div></div>
<div class=muted style="margin-left:22px">The passphrase never leaves this computer, and without it the synced passwords
can't be read. Pelagic can't recover it if it's forgotten.</div>
<div class=row style="margin-top:16px"><button id=now class=primary>Sync now</button><span id=status class=status></span></div>"#,
        folder = esc(&folder),
        placeholder = esc(&{
            let s = suggested_folder();
            if s.is_empty() { "Sync is off: type or choose a folder".to_string() } else { format!("Sync is off (for example {s})") }
        }));
    let script = format!(r#"const D={data};
const $=id=>document.getElementById(id);
$('secrets').checked=D.secrets; $('secrets').disabled=!D.on; $('now').disabled=!D.on; $('off').disabled=!D.on;
const showPhrase=()=>{{$('phraseRow').style.display=(D.on&&$('secrets').checked&&!D.hasKey)?'':'none';}};
showPhrase();
$('status').textContent = D.status || (D.on&&D.last ? 'Last synced '+new Date(D.last*1000).toLocaleString()+'.' : '');
$('use').onclick=()=>send('sync_folder',{{path:$('path').value}});
$('path').onkeydown=e=>{{if(e.key==='Enter')send('sync_folder',{{path:$('path').value}});}};
$('browse').onclick=()=>send('sync_browse');
$('off').onclick=()=>send('sync_off');
$('secrets').onchange=()=>{{send('sync_secrets',{{on:$('secrets').checked}}); showPhrase(); if($('secrets').checked&&!D.hasKey)$('phrase').focus();}};
const usePhrase=()=>{{const p=$('phrase').value; $('phrase').value=''; send('sync_passphrase',{{passphrase:p}});}};
$('usePhrase').onclick=usePhrase;
$('phrase').onkeydown=e=>{{if(e.key==='Enter')usePhrase();}};
$('now').onclick=()=>{{$('status').textContent='Syncing…'; $('now').disabled=true; send('sync_now');}};"#,
        data = js(&data));
    html_page("Sync", &body, &script)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> (Arc<Mutex<Store>>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("pelagic-sync-{name}-{}-{}", std::process::id(), crate::store::now()));
        std::fs::create_dir_all(&dir).unwrap();
        (Arc::new(Mutex::new(Store::open(dir.clone()))), dir)
    }

    #[test]
    fn round_writes_python_format_and_brings_changes_in() {
        let (a, dir_a) = temp_store("a");
        let (b, dir_b) = temp_store("b");
        let folder = std::env::temp_dir().join(format!("pelagic-syncfolder-{}-{}", std::process::id(), crate::store::now()));
        std::fs::create_dir_all(&folder).unwrap();
        for s in [&a, &b] {
            let mut st = s.lock().unwrap();
            st.bookmarks.clear();
            st.folders.clear();
            st.set("sync_folder", json!(folder.to_string_lossy()));
        }
        {
            let mut st = a.lock().unwrap();
            st.toggle_bookmark("https://example.com/", "Example");
            st.add_folder("Work");
            st.add_history("https://rust-lang.org/", "Rust");
        }
        let cfg_a = config(&mut a.lock().unwrap());
        let cfg_b = config(&mut b.lock().unwrap());
        assert_eq!(cfg_a.profile_id, "default");
        let engine = FolderSync::new();
        let r = engine.run(&cfg_a, &mut AppData::new(a.clone())).unwrap();
        assert!(r.text.starts_with("Synced with 0 other computers"), "{}", r.text);
        let file = folder.join("Pelagic Sync").join("default").join(format!("{}.json", cfg_a.device_id));
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(doc["version"], 1);
        assert_eq!(doc["open"]["bookmarks"]["https://example.com/"]["r"]["title"], "Example");
        assert!(doc["open"]["folders"]["Work"]["r"].is_object());
        assert!(doc.get("vault").is_none());
        let r = FolderSync::new().run(&cfg_b, &mut AppData::new(b.clone())).unwrap();
        assert!(r.text.contains("1 other computer"), "{}", r.text);
        let st = b.lock().unwrap();
        assert!(st.is_bookmarked("https://example.com/"));
        assert!(st.folders.contains(&"Work".to_string()));
        assert!(st.history.iter().any(|h| h.url == "https://rust-lang.org/"));
        drop(st);
        for d in [dir_a, dir_b, folder] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[cfg(windows)]
    #[test]
    fn vault_key_is_stored_encrypted() {
        let (_s, dir) = temp_store("key");
        let key = VaultKey([7u8; 64]);
        save_vault_key(&dir, &key).unwrap();
        let raw = std::fs::read_to_string(dir.join(KEY_FILE)).unwrap();
        assert!(!raw.contains(&key.to_hex()));
        assert!(vault_key(&dir) == Some(key));
        forget_vault_key(&dir);
        assert!(vault_key(&dir).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }
}
