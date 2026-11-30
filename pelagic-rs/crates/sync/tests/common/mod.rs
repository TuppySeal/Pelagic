//! Test helpers: an in-memory profile store implementing SyncData with the Python Store's semantics, and temp dirs.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use serde_json::{Map, Value};
use sync::{Bookmark, Collection, HistoryEntry, ReadingItem, SyncData};

pub fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pelagic_rs_{tag}_{}", sync::util::random_hex(10)));
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[derive(Default)]
pub struct MemStore {
    pub bookmarks: Vec<Bookmark>,
    pub folders: Vec<String>,
    pub reading: Vec<ReadingItem>,
    pub history: BTreeMap<String, (String, i64, f64)>,
    pub secrets: HashMap<Collection, Map<String, Value>>,
}

impl MemStore {
    pub fn add_bookmark(&mut self, url: &str, title: &str, folder: &str) {
        self.bookmarks.retain(|b| b.url != url);
        self.bookmarks.push(Bookmark { url: url.into(), title: title.into(), folder: folder.into() });
    }
    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.bookmarks.iter().any(|b| b.url == url)
    }
    pub fn bookmark(&self, url: &str) -> Option<&Bookmark> {
        self.bookmarks.iter().find(|b| b.url == url)
    }
    pub fn add_folder(&mut self, f: &str) {
        if !self.folders.iter().any(|x| x == f) {
            self.folders.push(f.into());
        }
    }
    pub fn add_history(&mut self, url: &str, title: &str, at: f64) {
        let e = self.history.entry(url.into()).or_insert((title.into(), 0, at));
        e.1 += 1;
        e.2 = e.2.max(at);
    }
    pub fn add_reading(&mut self, url: &str, title: &str, at: f64) {
        self.reading.insert(0, ReadingItem { url: url.into(), title: title.into(), added: at, read: false });
    }
    pub fn secrets_of(&self, c: Collection) -> Map<String, Value> {
        self.secrets.get(&c).cloned().unwrap_or_default()
    }
    pub fn put_secret(&mut self, c: Collection, key: &str, rec: Value) {
        self.secrets.entry(c).or_default().insert(key.into(), rec);
    }
}

impl SyncData for MemStore {
    fn bookmarks(&self) -> Vec<Bookmark> {
        self.bookmarks.clone()
    }
    fn folders(&self) -> Vec<String> {
        let mut out = self.folders.clone();
        for b in &self.bookmarks {
            if !b.folder.is_empty() && !out.contains(&b.folder) {
                out.push(b.folder.clone());
            }
        }
        out
    }
    fn reading_list(&self) -> Vec<ReadingItem> {
        self.reading.clone()
    }
    fn history_since(&self, since: f64) -> Vec<HistoryEntry> {
        self.history
            .iter()
            .filter(|(_, (_, _, last))| *last >= since)
            .map(|(u, (t, v, l))| HistoryEntry { url: u.clone(), title: t.clone(), visits: *v, last: *l })
            .collect()
    }
    fn has_history(&self, url: &str) -> bool {
        self.history.contains_key(url)
    }
    fn apply_bookmarks(&mut self, upserts: &[Bookmark], removes: &[String]) {
        self.bookmarks.retain(|b| !removes.contains(&b.url));
        for u in upserts {
            if let Some(b) = self.bookmarks.iter_mut().find(|b| b.url == u.url) {
                b.title = u.title.clone();
                b.folder = u.folder.clone();
            } else {
                let title = if u.title.is_empty() { u.url.clone() } else { u.title.clone() };
                self.bookmarks.push(Bookmark { url: u.url.clone(), title, folder: u.folder.clone() });
            }
        }
    }
    fn apply_folders(&mut self, added: &[String], removed: &[String]) {
        for f in added {
            self.add_folder(f);
        }
        self.folders.retain(|f| !removed.contains(f));
        for b in &mut self.bookmarks {
            if removed.contains(&b.folder) {
                b.folder.clear();
            }
        }
    }
    fn apply_reading_list(&mut self, upserts: &[ReadingItem], removes: &[String]) {
        self.reading.retain(|e| !removes.contains(&e.url) && !upserts.iter().any(|u| u.url == e.url));
        self.reading.extend(upserts.iter().cloned());
        self.reading.sort_by(|a, b| b.added.total_cmp(&a.added));
    }
    fn apply_history(&mut self, upserts: &[HistoryEntry], removes: &[String]) {
        for u in removes {
            self.history.remove(u);
        }
        for h in upserts {
            let e = self.history.entry(h.url.clone()).or_insert((h.title.clone(), h.visits, h.last));
            e.0 = h.title.clone();
            e.1 = e.1.max(h.visits);
            e.2 = e.2.max(h.last);
        }
    }
    fn secrets(&self, kind: Collection) -> Map<String, Value> {
        self.secrets_of(kind)
    }
    fn apply_secrets(&mut self, kind: Collection, upserts: &Map<String, Value>, removes: &[String]) {
        let m = self.secrets.entry(kind).or_default();
        for k in removes {
            m.remove(k);
        }
        for (k, v) in upserts {
            m.insert(k.clone(), v.clone());
        }
    }
}
