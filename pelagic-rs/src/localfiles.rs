//! Files from the computer that Pelagic shows itself (`fileview.py` in the Python Pelagic): Markdown formatted, with
//! its source a click away, and text files (.txt, .log, .json, .csv, code…) in a readable page, in the reader's
//! colours (dark, light or sepia, shared with reader view). Other files a browser can show itself open as usual.
//!
//! A navigation to such a file — typed or pasted as a path, Ctrl+O, "Open with Pelagic", a file dropped on a page,
//! a link in another file — is turned into a page that Pelagic writes into `<profile>/file view/` and loads instead
//! ([`nav_check`]). The tab still stands for the file: the address bar, history, bookmarks and Reload all go by the
//! file ([`shown_as`], [`wants`]). The links in the page's bar come back to [`nav_check`] as navigations.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use pages::fileview::{self, FilePage, Kind};
use serde_json::json;

use crate::App;
use crate::features::NavCheck;
use crate::openas::file_url;
use crate::store::Store;

/// The pages' folder, in the profile.
const FOLDER: &str = "file view";
/// Pages left by an earlier run are removed once they are this old.
const STALE: Duration = Duration::from_secs(24 * 3600);

/// What one page shows.
#[derive(Clone)]
struct Shown {
    /// The file's address (no `#part`).
    source: String,
    /// Markdown formatted (else as written).
    formatted: bool,
}

struct Views {
    folder: PathBuf,
    /// The folder as an address, lower case, ending in `/`.
    prefix: String,
    /// Page file name -> what it shows.
    shown: HashMap<String, Shown>,
}

static VIEWS: OnceLock<Mutex<Views>> = OnceLock::new();

fn views(root: &Path) -> &'static Mutex<Views> {
    VIEWS.get_or_init(|| {
        let folder = root.join(FOLDER);
        let prefix = file_url(&folder.to_string_lossy()).map(|u| format!("{}/", u.trim_end_matches('/'))).unwrap_or_default();
        Mutex::new(Views { folder, prefix: prefix.to_ascii_lowercase(), shown: HashMap::new() })
    })
}

/// The file a `file:` address names.
fn path_of(url: &str) -> Option<PathBuf> {
    let rest = url.get(..7).filter(|s| s.eq_ignore_ascii_case("file://")).map(|_| &url[7..])?;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let rest = rest.strip_prefix("localhost").filter(|r| r.starts_with('/')).unwrap_or(rest);
    let decoded = urlencoding::decode(rest).ok()?.into_owned();
    let local = |p: &str| PathBuf::from(if cfg!(windows) { p.replace('/', "\\") } else { p.to_string() });
    if let Some(p) = decoded.strip_prefix('/') {
        let b = p.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return Some(local(p)); // file:///C:/notes/todo.md
        }
        return (!cfg!(windows)).then(|| PathBuf::from(&decoded));
    }
    // file://server/share/notes.md: a network share
    (!decoded.is_empty()).then(|| local(&format!("//{decoded}")))
}

/// The page file name of one of Pelagic's file pages, from its address.
fn page_name(views: &Views, url: &str) -> Option<String> {
    let base = url.split(['?', '#']).next()?;
    let lower = base.to_ascii_lowercase();
    let name = lower.strip_prefix(views.prefix.as_str()).filter(|_| !views.prefix.is_empty())?;
    (name.starts_with("fileview-") && !name.contains('/')).then(|| base[base.len() - name.len()..].to_string())
}

/// A Markdown or text file Pelagic shows itself (and not one of its own pages for one).
pub fn wants(url: &str) -> bool {
    if !url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")) {
        return false;
    }
    if VIEWS.get().and_then(|v| v.lock().ok()).is_some_and(|v| page_name(&v, url).is_some()) {
        return false;
    }
    path_of(url).and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).is_some_and(|n| fileview::kind_of(&n).is_some())
}

/// The address a tab stands for when it shows one of the file pages: the file's. None for any other address.
pub fn shown_as(url: &str) -> Option<String> {
    if !url.starts_with("file:") {
        return None;
    }
    let views = VIEWS.get()?.lock().ok()?;
    let shown = views.shown.get(&page_name(&views, url)?)?;
    Some(match url.split_once('#').map(|(_, f)| f).filter(|f| !f.is_empty()) {
        Some(part) => format!("{}#{part}", shown.source),
        None => shown.source.clone(),
    })
}

/// The file's text and a note for above it (the file couldn't be read, or only its start is shown).
fn read(path: &Path) -> (String, String) {
    use std::io::Read;
    let mut data = Vec::new();
    match fs::File::open(path).and_then(|f| f.take(fileview::MAX_BYTES as u64 + 1).read_to_end(&mut data)) {
        Ok(_) => {
            let note = if data.len() > fileview::MAX_BYTES { "This file is large; only the first 8 MB is shown." } else { "" };
            (fileview::decode(&data), note.to_string())
        }
        Err(e) => (String::new(), format!("Couldn't open this file: {e}")),
    }
}

/// A short fixed name for a file's address (FNV-1a).
fn name_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// Writes the page for a file (`url`, maybe with a `#part`) as shown in tab `tab`, and returns the page's address.
/// `formatted` None: as this tab showed the file last (formatted the first time).
fn render(store: &Mutex<Store>, views: &Mutex<Views>, tab: u32, url: &str, formatted: Option<bool>) -> Option<String> {
    let (source, part) = match url.split_once('#') {
        Some((s, p)) => (s, Some(p).filter(|p| !p.is_empty())),
        None => (url, None),
    };
    let path = path_of(source)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let kind = fileview::kind_of(&name).unwrap_or(Kind::Text);
    let theme = store.lock().map(|s| s.get_str("reader_theme")).unwrap_or_default();
    let (text, note) = read(&path);
    let folder = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
    let base = path.parent().and_then(|p| file_url(&p.to_string_lossy())).map(|u| format!("{}/", u.trim_end_matches('/'))).unwrap_or_default();
    let mut views = views.lock().ok()?;
    // one page per tab and file, written again each time: Back and Forward go between files, not between looks
    let page = format!("fileview-{}-{tab}-{:016x}.html", std::process::id(), name_hash(source));
    let formatted = formatted.or_else(|| views.shown.get(&page).map(|s| s.formatted)).unwrap_or(true);
    let page_path = views.folder.join(&page);
    let me = file_url(&page_path.to_string_lossy())?;
    let html = fileview::file_page(&FilePage {
        name: &name, folder: &folder, base: &base, me: &me, kind, formatted, theme: &theme, text: &text, note: &note,
    });
    if let Err(e) = fs::create_dir_all(&views.folder).and_then(|_| fs::write(&page_path, html)) {
        eprintln!("couldn't show {name} as a page: {e}");
        return None; // the browser shows the file itself
    }
    views.shown.insert(page, Shown { source: source.to_string(), formatted });
    Some(match part {
        Some(p) => format!("{me}#{p}"),
        None => me,
    })
}

/// The navigation check: a file Pelagic shows itself becomes its page, and a link of a page's bar (Show source,
/// Reload, a colour) builds the page again.
fn check(store: &Mutex<Store>, views: &Mutex<Views>, tab: u32, url: &str) -> Option<String> {
    if !url.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("file:")) {
        return None;
    }
    let page = views.lock().ok().and_then(|v| page_name(&v, url));
    if let Some(page) = page {
        // one of the pages: a link of its bar, or just the page again (Back, Forward, a #part)
        let act = fileview::action_of(url)?;
        let shown = views.lock().ok()?.shown.get(&page).cloned()?;
        let formatted = match act.as_str() {
            "file-source" => false,
            "file-rendered" => true,
            "file-reload" => shown.formatted,
            other => {
                let theme = other.strip_prefix("file-theme-").filter(|t| fileview::themes().contains(t))?;
                store.lock().ok()?.set("reader_theme", json!(theme));
                shown.formatted
            }
        };
        return render(store, views, tab, &shown.source, Some(formatted));
    }
    let name = path_of(url)?.file_name()?.to_string_lossy().into_owned();
    fileview::kind_of(&name)?;
    render(store, views, tab, url, None)
}

pub fn nav_check(app: &mut App) -> Option<NavCheck> {
    let root = app.store.lock().unwrap().root.clone();
    let views = views(&root);
    let store = app.store.clone();
    Some(Arc::new(move |tab: u32, url: &str| check(&store, views, tab, url)))
}

fn tidy(keep_mine: bool) {
    let Some(views) = VIEWS.get() else { return };
    let Some(folder) = views.lock().ok().map(|v| v.folder.clone()) else { return };
    let Ok(entries) = fs::read_dir(&folder) else { return };
    let mine = format!("fileview-{}-", std::process::id());
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("fileview-") || !name.ends_with(".html") {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age > STALE);
        if (name.starts_with(&mine) && !keep_mine) || (old && !name.starts_with(&mine)) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// At start: pages an earlier run left behind are cleared away.
pub fn start(app: &mut App) {
    let root = app.store.lock().unwrap().root.clone();
    views(&root);
    tidy(true);
}

/// At exit: this run's pages go.
pub fn exit(_app: &mut App) {
    tidy(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pelagic-fileview-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn file_addresses_name_files() {
        assert_eq!(path_of("file:///C:/My%20Notes/todo.md#part"), Some(PathBuf::from(r"C:\My Notes\todo.md")));
        assert_eq!(path_of("FILE:///c:/a.txt?x=1"), Some(PathBuf::from(r"c:\a.txt")));
        assert_eq!(path_of("file://localhost/C:/a.md"), Some(PathBuf::from(r"C:\a.md")));
        assert_eq!(path_of("file://nas/share/a%20b.md"), Some(PathBuf::from(r"\\nas\share\a b.md")));
        assert_eq!(path_of("https://example.com/a.md"), None);
        assert_eq!(path_of("file:///"), None);
    }

    #[test]
    fn files_become_pages_that_stand_for_them() {
        let root = temp("root");
        let docs = temp("docs");
        fs::write(docs.join("notes.md"), "# Notes\n\nSee [other](other.md).").unwrap();
        fs::write(docs.join("old.txt"), b"caf\xe9").unwrap();
        fs::write(root.join("settings.json"), "{}").unwrap(); // (not a first run: nothing is brought over from elsewhere)
        let store = Mutex::new(Store::open(root.clone()));
        let views = Mutex::new(Views {
            folder: root.join(FOLDER),
            prefix: format!("{}/", file_url(&root.join(FOLDER).to_string_lossy()).unwrap()).to_ascii_lowercase(),
            shown: HashMap::new(),
        });
        let notes = file_url(&docs.join("notes.md").to_string_lossy()).unwrap();
        // not ours: web pages, other files
        assert_eq!(check(&store, &views, 1, "https://example.com/notes.md"), None);
        assert_eq!(check(&store, &views, 1, &file_url(&docs.join("page.html").to_string_lossy()).unwrap()), None);
        // a Markdown file: a page, formatted, standing for the file
        let page = check(&store, &views, 1, &format!("{notes}#part")).expect("a page");
        assert!(page.ends_with("#part") && page.to_ascii_lowercase().starts_with(&views.lock().unwrap().prefix), "{page}");
        let path = path_of(&page).unwrap();
        let html = fs::read_to_string(&path).unwrap();
        assert!(html.contains("<h1 id=\"notes\">Notes</h1>") && html.contains("href=\"other.md\"") && html.contains("Show source"), "{html}");
        let lookup = |url: &str| {
            let v = views.lock().unwrap();
            v.shown.get(&page_name(&v, url).unwrap()).map(|s| s.source.clone())
        };
        assert_eq!(lookup(&page).as_deref(), Some(notes.as_str()));
        // the bar's links: source, then a colour (remembered), then formatted again — the same page each time
        let bare = page.split('#').next().unwrap().to_string();
        let again = check(&store, &views, 1, &format!("{bare}?pelagic=file-source")).unwrap();
        assert_eq!(again, bare);
        assert!(fs::read_to_string(&path).unwrap().contains("<pre class=\"text\"># Notes"));
        check(&store, &views, 1, &format!("{bare}?pelagic=file-theme-sepia")).unwrap();
        assert_eq!(store.lock().unwrap().get_str("reader_theme"), "sepia");
        let sepia = fs::read_to_string(&path).unwrap();
        assert!(sepia.contains("#f4ecd8") && sepia.contains("Show formatted"), "the look and the mode stay");
        assert_eq!(check(&store, &views, 1, &format!("{bare}?pelagic=file-theme-<b>")), None);
        // opening it again in the same tab keeps the mode; another tab gets a page of its own
        assert_eq!(check(&store, &views, 1, &notes).unwrap(), bare);
        assert!(fs::read_to_string(&path).unwrap().contains("Show formatted"));
        let other_tab = check(&store, &views, 2, &notes).unwrap();
        assert_ne!(other_tab, bare);
        assert!(fs::read_to_string(path_of(&other_tab).unwrap()).unwrap().contains("Show source"));
        // the page itself (Back, Forward) is left alone
        assert_eq!(check(&store, &views, 1, &bare), None);
        // a text file in an old Windows encoding; a file that isn't there
        let old = check(&store, &views, 1, &file_url(&docs.join("old.txt").to_string_lossy()).unwrap()).unwrap();
        assert!(fs::read_to_string(path_of(&old).unwrap()).unwrap().contains("caf\u{e9}"));
        let gone = check(&store, &views, 1, &file_url(&docs.join("gone.md").to_string_lossy()).unwrap()).unwrap();
        assert!(fs::read_to_string(path_of(&gone).unwrap()).unwrap().contains("Couldn&#x27;t open this file"));
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&docs);
    }
}
