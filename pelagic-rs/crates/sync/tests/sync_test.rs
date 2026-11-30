//! Folder sync between two computers sharing one sync folder (port of tests/sync_test.py, minus the real stores).

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{MemStore, temp_dir};
use serde_json::{Value, json};
use sync::sync::{self as fsync, Collection, FolderSync, SyncConfig, login_key};
use sync::{VaultError, derive_key, seal, unseal};

const DAY: f64 = 86400.0;

struct Computer {
    store: MemStore,
    cfg: SyncConfig,
    fs: FolderSync,
    secrets_on: bool,
    key: Option<sync::VaultKey>,
}

impl Computer {
    fn new(shared: &Path, name: &str) -> Computer {
        let root = temp_dir(&format!("sync_{name}"));
        Computer {
            store: MemStore::default(),
            cfg: SyncConfig {
                sync_folder: Some(shared.to_path_buf()),
                profile_id: "default".into(),
                device_id: fsync::new_device_id(),
                device_name: name.to_uppercase(),
                state_file: root.join(fsync::STATE_FILE),
                vault_key: None,
            },
            fs: FolderSync::new(),
            secrets_on: false,
            key: None,
        }
    }
    fn run(&mut self, now: f64) -> String {
        self.cfg.vault_key = if self.secrets_on { self.key.clone() } else { None };
        self.fs.run_at(&self.cfg, &mut self.store, now).unwrap().text
    }
    fn set_passphrase(&mut self, p: &str) -> String {
        match fsync::set_passphrase(&self.cfg, p) {
            Ok(k) => {
                self.key = Some(k);
                String::new()
            }
            Err(e) => e,
        }
    }
}

fn folder_text(shared: &Path) -> String {
    let dir: PathBuf = shared.join("Pelagic Sync").join("default");
    fs::read_dir(dir).unwrap().filter_map(|e| fs::read_to_string(e.unwrap().path()).ok()).collect()
}

#[test]
fn encryption() {
    let key = derive_key("correct horse", b"0123456789abcdef");
    let data = b"secret stuff".repeat(100);
    let blob = seal(&data, &key);
    assert_eq!(unseal(&blob, &key).unwrap(), data, "sealed data opens with the right key");
    assert!(!blob.contains("secret"), "the sealed data doesn't contain the plain text");
    assert_eq!(unseal(&blob, &derive_key("wrong", b"0123456789abcdef")), Err(VaultError::WrongPassphrase));
    let mut raw = sync::crypto::b64decode(&blob).unwrap();
    *raw.last_mut().unwrap() ^= 1;
    assert!(unseal(&sync::crypto::b64encode(&raw), &key).is_err(), "tampering is detected");
    assert_eq!(unseal("bm90IGEgdmF1bHQ=", &key), Err(VaultError::NotAVault));
}

#[test]
fn two_computers() {
    let shared = temp_dir("drive");
    let mut a = Computer::new(&shared, "a");
    let mut b = Computer::new(&shared, "b");
    let mut t = 1_764_000_000.0;
    a.store.add_bookmark("https://a.example/", "A site", "Work");
    a.store.add_folder("Work");
    a.store.add_reading("https://read.example/", "To read", t - 50.0);
    a.store.add_history("https://visited.example/", "Visited on A", t - 100.0);
    b.store.add_bookmark("https://b.example/", "B site", "");
    a.run(t);
    let report = b.run(t + 1.0);
    assert!(b.store.is_bookmarked("https://a.example/"), "B gets A's bookmarks");
    assert!(sync::SyncData::folders(&b.store).contains(&"Work".to_string()) && b.store.bookmark("https://a.example/").unwrap().folder == "Work");
    assert_eq!(b.store.reading[0].url, "https://read.example/", "and its reading list");
    assert!(b.store.history.contains_key("https://visited.example/"), "and history");
    assert!(report.contains("1 other computer (A)") && report.contains("brought in"), "{report}");
    assert!(report.starts_with("Synced with 1 other computer (A): 3 changes brought in."), "{report}");
    a.run(t + 2.0);
    assert!(a.store.is_bookmarked("https://b.example/"), "A gets B's bookmark");
    let files: Vec<_> = fs::read_dir(shared.join("Pelagic Sync").join("default"))
        .unwrap()
        .filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "json"))
        .collect();
    assert_eq!(files.len(), 2, "each computer writes only its own file");

    // edits and deletions travel; the newest change wins
    t += 10.0;
    b.store.bookmarks.iter_mut().find(|x| x.url == "https://a.example/").unwrap().title = "Renamed on B".into();
    b.store.reading[0].read = true;
    a.store.bookmarks.retain(|x| x.url != "https://b.example/");
    a.store.history.remove("https://visited.example/");
    b.run(t);
    a.run(t + 1.0);
    b.run(t + 2.0);
    assert_eq!(a.store.bookmark("https://a.example/").unwrap().title, "Renamed on B", "a rename on B shows on A");
    assert!(a.store.reading[0].read, "marking read on B shows on A");
    assert!(!a.store.is_bookmarked("https://b.example/") && !b.store.is_bookmarked("https://b.example/"));
    assert!(b.store.history.is_empty(), "deleted history is deleted on both");
    a.run(t + 3.0);
    b.run(t + 4.0);
    assert!(!a.store.is_bookmarked("https://b.example/") && b.store.history.is_empty(), "deleted things don't come back");
    b.store.add_bookmark("https://b.example/", "B again", "");
    b.run(t + 5.0);
    a.run(t + 6.0);
    assert!(a.store.is_bookmarked("https://b.example/"), "re-adding after a delete works");
    let quiet = a.run(t + 7.0);
    assert!(quiet.ends_with(": 0 changes brought in."), "{quiet}");

    // -------- passwords and cards only with the passphrase
    a.store.put_secret(
        Collection::Logins,
        &login_key("https://bank.example", "ada"),
        json!({"origin": "https://bank.example", "username": "ada", "password": "pa55-word-A", "note": ""}),
    );
    a.store.put_secret(
        Collection::Cards,
        "4242424242424242",
        json!({"cc_name": "Ada", "cc_number": "4242424242424242", "cc_month": "7", "cc_year": "2029", "nickname": ""}),
    );
    a.store.put_secret(Collection::Addresses, "addr1", json!({"name": "Ada Lovelace", "street": "12 Analytical St", "city": "Springfield"}));
    t += 10.0;
    a.run(t);
    b.run(t + 1.0);
    assert!(b.store.secrets_of(Collection::Logins).is_empty() && b.store.secrets_of(Collection::Cards).is_empty());
    let text = folder_text(&shared);
    assert!(!text.contains("pa55-word-A") && !text.contains("4242424242424242"), "never appear in the sync folder");
    a.secrets_on = true;
    assert_eq!(a.set_passphrase("our shared phrase"), "", "setting the passphrase on A");
    b.secrets_on = true;
    assert_eq!(b.set_passphrase("something else"), fsync::WRONG_PASSPHRASE, "a different passphrase on B is refused");
    assert!(b.key.is_none());
    assert_eq!(b.set_passphrase("our shared phrase"), "", "the same one is accepted");
    a.run(t + 2.0);
    b.run(t + 3.0);
    let logins = b.store.secrets_of(Collection::Logins);
    assert_eq!(logins.len(), 1);
    assert_eq!(logins.values().next().unwrap()["password"], "pa55-word-A", "then passwords sync");
    assert!(logins.contains_key("https://bank.example\0ada"));
    assert_eq!(b.store.secrets_of(Collection::Cards)["4242424242424242"]["cc_number"], "4242424242424242");
    assert_eq!(b.store.secrets_of(Collection::Addresses)["addr1"]["street"], "12 Analytical St");
    let text = folder_text(&shared);
    assert!(!text.contains("pa55-word-A") && !text.contains("4242424242424242") && !text.contains("Analytical"));
    assert!(!text.contains("our shared phrase"), "the passphrase isn't stored in the folder");
    let key = login_key("https://bank.example", "ada");
    b.store.secrets.get_mut(&Collection::Logins).unwrap()[&key]["password"] = "changed-on-B".into();
    b.run(t + 4.0);
    a.run(t + 5.0);
    assert_eq!(a.store.secrets_of(Collection::Logins)[&key]["password"], "changed-on-B", "a password changed on B updates A");
    a.store.secrets.get_mut(&Collection::Logins).unwrap().remove(&key);
    a.run(t + 6.0);
    b.run(t + 7.0);
    assert!(b.store.secrets_of(Collection::Logins).is_empty(), "a deleted password is deleted on B");
    a.run(t + 8.0);
    b.run(t + 9.0);
    assert_eq!(a.store.bookmarks.len(), b.store.bookmarks.len(), "no duplicates after many rounds");
    assert_eq!(b.store.secrets_of(Collection::Cards).len(), 1);

    // a computer with the wrong key reports it instead of failing
    let mut c = Computer::new(&shared, "c");
    c.secrets_on = true;
    c.key = Some(derive_key("not it", b"salt"));
    let r = c.run(t + 10.0);
    assert!(r.contains("Passwords couldn't be read from ") && r.contains("A: wrong sync passphrase") && r.contains("; ") && r.contains("B: wrong sync passphrase"), "{r}");

    // a half-written file from the cloud drive is skipped, not fatal
    fs::write(shared.join("Pelagic Sync").join("default").join("zzz.json"), "{not json").unwrap();
    a.run(t + 11.0);
    let state: Value = serde_json::from_str(&fs::read_to_string(&a.cfg.state_file).unwrap()).unwrap();
    assert!(state.get("bookmarks").is_some() && state.get("logins").is_some(), "local sync state is kept per profile");
}

#[test]
fn history_out_of_window_is_kept_not_deleted() {
    let shared = temp_dir("drive_hist");
    let mut a = Computer::new(&shared, "a");
    let t = 1_764_000_000.0;
    a.store.add_history("https://old.example/", "Old", t - 10.0);
    a.run(t);
    a.run(t + 100.0 * DAY);
    assert!(a.store.history.contains_key("https://old.example/"), "aged-out history stays");
    let doc: Value =
        serde_json::from_str(&fs::read_to_string(shared.join("Pelagic Sync/default").join(format!("{}.json", a.cfg.device_id))).unwrap())
            .unwrap();
    assert!(doc["open"]["history"].as_object().unwrap().is_empty(), "and isn't exported as a deletion");
    // tombstones expire after 120 days
    a.store.add_bookmark("https://gone.example/", "Gone", "");
    a.run(t + 101.0 * DAY);
    a.store.bookmarks.clear();
    a.run(t + 102.0 * DAY);
    let state: Value = serde_json::from_str(&fs::read_to_string(&a.cfg.state_file).unwrap()).unwrap();
    assert!(state["bookmarks"]["https://gone.example/"][0].is_null(), "deletion remembered");
    a.run(t + 230.0 * DAY);
    let state: Value = serde_json::from_str(&fs::read_to_string(&a.cfg.state_file).unwrap()).unwrap();
    assert!(state["bookmarks"].get("https://gone.example/").is_none(), "and forgotten after 120 days");
}

#[test]
fn sync_off() {
    let mut s = MemStore::default();
    let cfg = SyncConfig {
        sync_folder: None,
        profile_id: "default".into(),
        device_id: "x".into(),
        device_name: "X".into(),
        state_file: temp_dir("off").join("sync_state.json"),
        vault_key: None,
    };
    assert_eq!(FolderSync::new().run(&cfg, &mut s).unwrap().text, "Sync is off.");
    assert_eq!(fsync::set_passphrase(&cfg, "x").unwrap_err(), "Choose a sync folder first.");
}

/// A device file exactly as the Python app writes it (its own vault sealed by Python's sync.seal).
#[test]
fn reads_python_device_files() {
    const PY_BLOB: &str = "UFMxTbjtvvZDqLw5pWNEwFip1X768AD1pzW+F1DFoiD13c3X1mvbO8I6Pvxlxhg5xO+ZxlwAnlgcSXSsJH5LahrO/vEsRDPkQrwzkccgWvQkFKGp1RdWr9oPZRPpPug5gVVKwxVwAY8PyyQ9q/Bm2tPj00/HQ/b7xhOhiKitVKXGD9b2";
    let shared = temp_dir("drive_py");
    let dir = shared.join("Pelagic Sync").join("default");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("vault-salt"), sync::crypto::b64encode(b"0123456789abcdef")).unwrap();
    let py_doc = r#"{"name": "PYBOX", "device": "abcdef123456", "time": 1764000000.5, "version": 1, "open": {"bookmarks": {"https://py.example/": {"t": 1764000000.25, "r": {"title": "From Python", "folder": ""}}}, "folders": {}, "reading": {}, "history": {"https://h.example/": {"t": 1764000000.0, "r": {"title": "H", "visits": 3, "last": 1764000000.0}}}}, "vault": "VAULT"}"#
        .replace("VAULT", PY_BLOB);
    fs::write(dir.join("abcdef123456.json"), py_doc).unwrap();
    let mut b = Computer::new(&shared, "rust");
    b.secrets_on = true;
    assert_eq!(b.set_passphrase("correct horse"), "");
    assert_eq!(b.key.as_ref().unwrap().to_hex(), "d0bba9c87933008803afd503b2b88001ff3bbcc6c26dc6947c3bc53801e4d03d23e450e6eb8dc0d37d5e4e0a170200ad07df75ece3c08b3454371f62b4e92610", "same scrypt key as Python");
    let r = b.run(1_764_000_100.0);
    assert!(r.starts_with("Synced with 1 other computer (PYBOX): 3 changes"), "{r}");
    assert_eq!(b.store.bookmark("https://py.example/").unwrap().title, "From Python");
    assert_eq!(b.store.history["https://h.example/"].1, 3);
    assert_eq!(b.store.secrets_of(Collection::Logins)["https://bank.example\0ada"]["password"], "x");
    // what Rust wrote has Python's layout
    let mine = fs::read_to_string(dir.join(format!("{}.json", b.cfg.device_id))).unwrap();
    assert!(mine.starts_with(&format!("{{\"name\": \"RUST\", \"device\": \"{}\", \"time\": 1764000100.0, \"version\": 1, \"open\": {{", b.cfg.device_id)), "{mine}");
    assert!(mine.contains(r#""https://py.example/": {"t": 1764000000.25, "r": {"title": "From Python", "folder": ""}}"#), "{mine}");
    assert!(mine.contains(r#""https://bank.example\u0000ada""#) == false, "logins stay in the vault");
    let doc: Value = serde_json::from_str(&mine).unwrap();
    let vault = unseal(doc["vault"].as_str().unwrap(), b.key.as_ref().unwrap()).unwrap();
    let vault = String::from_utf8(vault).unwrap();
    assert!(vault == r#"{"logins": {"https://bank.example\u0000ada": {"t": 1.5, "r": {"password": "x"}}}, "addresses": {}, "cards": {}}"#, "{vault}");
}
