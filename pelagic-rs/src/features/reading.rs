//! The reading list (Alt+Shift+R, `pelagic://reading-list`) and reader view (F9), from the Python Pelagic
//! (`library.py`, `store.py`, `tools.py`).
//!
//! - The reading list lives in the settings under `reading_list`, the same shape the Python Pelagic keeps:
//!   `[{url, title, added, read}]`, newest first. Opening a page from the list marks it read.
//! - Reader view: `READER_JS` runs in the page and returns the article; it is shown on `pelagic://reader?t=<token>`
//!   (one of Pelagic's own pages, so its buttons can reach the app). F9 or "Exit reader" goes back to the article's
//!   own address. "Summarize with AI" opens the AI panel and asks it about the article.

use crate::App;
use crate::pages_glue::{Effect, parse_query};
use crate::store::{INTERNAL_PREFIX, Store};
use serde_json::{Value, json};
use std::sync::Mutex;

const KEY: &str = "reading_list";
/// The list is kept to this many pages (the oldest go first).
const MAX_ITEMS: usize = 2000;
/// Articles shown in reader tabs at the same time (the oldest are forgotten: their tab shows a note on reload).
const MAX_ARTICLES: usize = 24;

/// Articles on show: token -> article. The page is built when its tab asks for it, so a new look (theme, size)
/// shows at the next load.
static ARTICLES: Mutex<Vec<(String, pages::ReaderArticle)>> = Mutex::new(Vec::new());

// ---------------------------------------------------------------------------------------------- the list

/// The saved pages, newest first.
pub fn list(store: &Store) -> Vec<pages::ReadingItem> {
    store.settings.get(KEY).and_then(|v| v.as_array()).map(|a| {
        a.iter().filter_map(|v| serde_json::from_value::<pages::ReadingItem>(v.clone()).ok()).filter(|i| !i.url.is_empty()).collect()
    }).unwrap_or_default()
}

fn save(store: &mut Store, items: &[pages::ReadingItem]) {
    let rows: Vec<Value> = items.iter().take(MAX_ITEMS)
        .map(|i| json!({"url": i.url, "title": i.title, "added": i.added, "read": i.read})).collect();
    store.set(KEY, Value::Array(rows));
}

/// Adds a page at the top. False if it was on the list already.
pub fn add(store: &mut Store, url: &str, title: &str) -> bool {
    let mut items = list(store);
    if items.iter().any(|i| i.url == url) {
        return false;
    }
    let title = if title.trim().is_empty() { url } else { title.trim() };
    items.insert(0, pages::ReadingItem { url: url.into(), title: title.into(), added: crate::store::now(), read: false, icon: None });
    save(store, &items);
    true
}

/// Marks a page read or unread, or takes it off the list.
pub fn update(store: &mut Store, url: &str, read: Option<bool>, remove: bool) {
    let mut items = list(store);
    if remove {
        items.retain(|i| i.url != url);
    } else if let Some(r) = read {
        for i in items.iter_mut().filter(|i| i.url == url) {
            i.read = r;
        }
    }
    save(store, &items);
}

fn toggle(store: &mut Store, url: &str) {
    let now_read = list(store).iter().find(|i| i.url == url).map(|i| i.read);
    if let Some(r) = now_read {
        update(store, url, Some(!r), false);
    }
}

// ---------------------------------------------------------------------------------------------- reader pages

fn remember_article(art: pages::ReaderArticle) -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let token = format!("{:x}{:x}", std::process::id(), COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    if let Ok(mut all) = ARTICLES.lock() {
        all.push((token.clone(), art));
        let extra = all.len().saturating_sub(MAX_ARTICLES);
        all.drain(..extra);
    }
    token
}

fn article(token: &str) -> Option<pages::ReaderArticle> {
    ARTICLES.lock().ok()?.iter().find(|(t, _)| t == token).map(|(_, a)| a.clone())
}

fn token_of(url: &str) -> Option<String> {
    let rest = url.strip_prefix(INTERNAL_PREFIX)?.strip_prefix("reader")?;
    parse_query(rest.strip_prefix('?').unwrap_or("")).get("t").cloned()
}

/// Is this tab address a reader page?
pub fn is_reader(url: &str) -> bool {
    url.strip_prefix(INTERNAL_PREFIX).is_some_and(|r| r == "reader" || r.starts_with("reader?") || r.starts_with("reader/"))
}

/// Where a reader page's article came from.
fn source_of(url: &str) -> Option<String> {
    article(&token_of(url)?).map(|a| a.url)
}

/// Only addresses a page can safely be sent back to.
fn is_web(url: &str) -> bool {
    ["http://", "https://", "file://"].iter().any(|p| url.starts_with(p))
}

/// What the app serves for `pelagic://reading-list` and `pelagic://reader`.
pub fn serve(store: &Store, name: &str, query: &str) -> Option<String> {
    match name {
        "reading-list" => {
            let mut items = list(store);
            for i in &mut items {
                i.icon = crate::favicons::url_for(&i.url);
            }
            Some(pages::reading_list_page(&items))
        }
        "reader" => {
            let token = parse_query(query).get("t").cloned().unwrap_or_default();
            let prefs: pages::ReaderPrefs = serde_json::from_value(Value::Object(store.settings.clone())).unwrap_or_default();
            Some(match article(&token) {
                Some(art) => pages::reader_page(&art, &prefs),
                // (Pelagic was restarted, or the article was pushed out by newer ones)
                None => pages::reader_page(&pages::ReaderArticle {
                    ok: true,
                    title: "This reader page has expired".into(),
                    html: "<p>Go back to the page it came from and press F9 again.</p>".into(),
                    ..Default::default()
                }, &prefs),
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------- commands from pages

/// Commands from the reading list and the reader page.
pub fn internal_command(app: &mut App, msg: &Value) -> Option<Effect> {
    let cmd = msg["cmd"].as_str()?;
    let url = msg["url"].as_str().unwrap_or("").to_string();
    match cmd {
        "reading_open" => {
            update(&mut app.store.lock().unwrap(), &url, Some(true), false);
            Some(if is_web(&url) {
                Effect::Open { url, new_tab: msg["new_tab"].as_bool().unwrap_or(false) }
            } else {
                Effect::None
            })
        }
        "reading_toggle" => {
            toggle(&mut app.store.lock().unwrap(), &url);
            Some(Effect::None)
        }
        "reading_remove" => {
            update(&mut app.store.lock().unwrap(), &url, None, true);
            Some(Effect::None)
        }
        "reading_clear_read" => {
            let mut store = app.store.lock().unwrap();
            let keep: Vec<pages::ReadingItem> = list(&store).into_iter().filter(|i| !i.read).collect();
            save(&mut store, &keep);
            Some(Effect::None)
        }
        "reader_exit" => Some(if is_web(&url) { Effect::Open { url, new_tab: false } } else { Effect::None }),
        "reader_summarize" => {
            app.summarize_page();
            Some(Effect::None)
        }
        "reader_prefs" => {
            let p = &msg["prefs"];
            let mut store = app.store.lock().unwrap();
            if let Some(t) = p["reader_theme"].as_str().filter(|t| matches!(*t, "dark" | "sepia" | "light")) {
                store.set("reader_theme", json!(t));
            }
            if let Some(s) = p["reader_size"].as_i64().filter(|s| (13..=32).contains(s)) {
                store.set("reader_size", json!(s));
            }
            if let Some(f) = p["reader_font"].as_str().filter(|f| matches!(*f, "serif" | "sans")) {
                store.set("reader_font", json!(f));
            }
            Some(Effect::None)
        }
        _ => None,
    }
}

/// A button of the "Added to your reading list" notice.
pub fn infobar(app: &mut App, id: &str, cmd: &str) {
    if id == "reading" && cmd == "open_list" {
        app.open("pelagic://reading-list", true);
    }
}

// ---------------------------------------------------------------------------------------------- what the keys do

impl App {
    /// Alt+Shift+R: puts the page on screen on the reading list.
    pub(crate) fn reading_add(&mut self) {
        let Some((url, title)) = self.current().map(|t| (t.url.clone(), t.title.clone())) else { return };
        if !is_web(&url) || url.starts_with(INTERNAL_PREFIX) {
            return self.show_infobar("notice", "Only web pages can go on the reading list.", &[("", "OK")]);
        }
        let added = add(&mut self.store.lock().unwrap(), &url, &title);
        let shown: String = if title.trim().is_empty() { url.clone() } else { title.chars().take(60).collect() };
        let text = if added { format!("Added \u{201c}{shown}\u{201d} to your reading list.") } else { "That page is already in your reading list.".into() };
        self.show_infobar("reading", &text, &[("open_list", "Open reading list"), ("", "OK")]);
        self.ui().later(6_000, |app| app.hide_infobar("reading"));
    }

    /// F9: the page on screen as a clean article, or back to the page.
    pub(crate) fn reader_toggle(&mut self) {
        let Some((id, url)) = self.current().map(|t| (t.id, t.url.clone())) else { return };
        if is_reader(&url) {
            match source_of(&url) {
                Some(src) if is_web(&src) => self.open(&src, false),
                _ => {
                    if let Some(v) = self.current_view() {
                        let _ = v.evaluate_script("history.back()");
                    }
                }
            }
            return;
        }
        if !(url.starts_with("http://") || url.starts_with("https://")) || url.starts_with(INTERNAL_PREFIX) {
            return self.show_infobar("notice", "Reader view only works on web pages.", &[("", "OK")]);
        }
        let ui = self.ui();
        let asked = self.current_view().is_some_and(|v| {
            v.evaluate_script_with_callback(pages::READER_JS, move |raw| {
                // the script returns JSON.stringify(...), which the web view hands back JSON-encoded once more
                let art = serde_json::from_str::<String>(&raw).ok()
                    .and_then(|s| serde_json::from_str::<pages::ReaderArticle>(&s).ok()).unwrap_or_default();
                ui.run(move |app| app.reader_show(id, art));
            }).is_ok()
        });
        if !asked {
            self.show_infobar("notice", "Reader mode couldn't read this page.", &[("", "OK")]);
        }
    }

    fn reader_show(&mut self, tab: u32, art: pages::ReaderArticle) {
        if !art.ok {
            self.show_infobar("notice", "Reader mode couldn't find an article on this page.", &[("", "OK")]);
            self.ui().later(4_000, |app| app.hide_infobar("notice"));
            return;
        }
        let token = remember_article(art);
        let url = format!("{INTERNAL_PREFIX}reader?t={token}");
        if let Some(v) = self.tab_webview(tab) {
            let _ = v.load_url(&url);
        }
    }

    /// "Summarize with AI" (the reader page's button, the menu): opens the AI panel and asks it about the page.
    pub(crate) fn summarize_page(&mut self) {
        let fresh = self.panel.is_none();
        if !self.panel_open {
            self.toggle_panel();
        }
        let text = "Summarize this page for me: the key points as a short list.".to_string();
        // (a panel that was just made needs a moment to load its page)
        self.ui().later(if fresh { 900 } else { 0 }, move |app| {
            app.panel_js("say", &[json!("You"), json!(text), json!("you")]);
            app.ask(text, true);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        let dir = std::env::temp_dir().join(format!("pelagic-reading-test-{}-{}", std::process::id(), crate::store::now() as u64));
        Store::open(dir)
    }

    #[test]
    fn the_list_adds_marks_and_removes() {
        let mut s = store();
        assert!(add(&mut s, "https://a.example/1", "One"));
        assert!(add(&mut s, "https://a.example/2", ""));
        assert!(!add(&mut s, "https://a.example/1", "One again"), "no duplicates");
        let items = list(&s);
        assert_eq!(items.iter().map(|i| i.url.as_str()).collect::<Vec<_>>(), ["https://a.example/2", "https://a.example/1"]);
        assert_eq!(items[0].title, "https://a.example/2", "an untitled page is listed by its address");
        update(&mut s, "https://a.example/1", Some(true), false);
        assert!(list(&s).iter().find(|i| i.url == "https://a.example/1").unwrap().read);
        toggle(&mut s, "https://a.example/1");
        assert!(!list(&s).iter().find(|i| i.url == "https://a.example/1").unwrap().read);
        update(&mut s, "https://a.example/2", None, true);
        assert_eq!(list(&s).len(), 1);
        let _ = std::fs::remove_dir_all(&s.root);
    }

    #[test]
    fn reader_addresses() {
        let token = remember_article(pages::ReaderArticle { ok: true, url: "https://news.example/a".into(), ..Default::default() });
        let url = format!("{INTERNAL_PREFIX}reader?t={token}");
        assert!(is_reader(&url));
        assert!(!is_reader(&format!("{INTERNAL_PREFIX}readerx")) && !is_reader("https://reader.example/"));
        assert_eq!(source_of(&url).as_deref(), Some("https://news.example/a"));
        assert_eq!(source_of(&format!("{INTERNAL_PREFIX}reader?t=nope")), None);
        assert!(is_web("https://x.example/") && !is_web("javascript:alert(1)") && !is_web("pelagic://settings"));
    }

    #[test]
    fn only_the_newest_articles_are_kept() {
        let first = remember_article(pages::ReaderArticle { ok: true, ..Default::default() });
        for _ in 0..MAX_ARTICLES + 2 {
            remember_article(pages::ReaderArticle { ok: true, ..Default::default() });
        }
        assert!(article(&first).is_none());
    }

    #[test]
    fn pages_are_served() {
        let s = store();
        let html = serve(&s, "reading-list", "").unwrap();
        assert!(html.contains("<title>Reading list</title>"));
        let expired = serve(&s, "reader", "t=gone").unwrap();
        assert!(expired.contains("This reader page has expired"));
        assert!(serve(&s, "nothing", "").is_none());
        let _ = std::fs::remove_dir_all(&s.root);
    }
}
