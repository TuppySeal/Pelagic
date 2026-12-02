//! Serves Pelagic's own pages (pelagic://start, history, bookmarks, downloads, settings, blocked) and handles the
//! commands they send. The HTML comes from the `pages` and `netfilter` crates; this module feeds them app data.

use crate::store::{SEARCH_ENGINES, Store};
use crate::{App, DownloadItem, bytes_response, html_response, not_found};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::sync::{Arc, Mutex};
use wry::http::{Request, Response};

pub enum Effect {
    None,
    Open { url: String, new_tab: bool },
    Render,
    Layout,
    /// Re-render open internal pages with this name (their data changed).
    Refresh(&'static str),
}

pub fn serve(store: &Arc<Mutex<Store>>, downloads: &Arc<Mutex<Vec<DownloadItem>>>, req: &Request<Vec<u8>>)
             -> Response<Cow<'static, [u8]>> {
    let path = req.uri().path().trim_start_matches('/').trim_end_matches('/').to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    let name = if path.is_empty() { "start".to_string() } else { path };
    if let Some((bytes, mime)) = pages::asset(&name) {
        return bytes_response(bytes, mime);
    }
    if name == "home/background" {
        let path = store.lock().unwrap().get_str("home_bg_image");
        return match home_photo(&path).and_then(|p| std::fs::read(&p).ok()) {
            Some(bytes) => {
                let mime = photo_mime(&bytes).unwrap_or("application/octet-stream");
                Response::builder().header(wry::http::header::CONTENT_TYPE, mime).body(Cow::Owned(bytes)).unwrap()
            }
            None => not_found(),
        };
    }
    if let Some(host) = name.strip_prefix("favicon/") {
        let root = store.lock().unwrap().root.clone();
        if let Some((bytes, mime)) = crate::favicons::cached(&root, host) {
            return Response::builder().header(wry::http::header::CONTENT_TYPE, mime)
                .header(wry::http::header::CACHE_CONTROL, "max-age=3600")
                .body(Cow::Owned(bytes)).unwrap();
        }
        if !crate::favicons::known_missing(&root, host) {
            crate::favicons::fetch(root, host.to_string(), vec![], || {});
        }
        return not_found();
    }
    let store = store.lock().unwrap();
    let html = match name.as_str() {
        "start" | "newtab" => start_page(&store),
        "history" => pages::history_page(&history_rows(&store)),
        "bookmarks" => {
            let marks: Vec<pages::Bookmark> = store.bookmarks.iter().map(|b| pages::Bookmark {
                url: b.url.clone(), title: b.title.clone(), folder: b.folder.clone(),
                icon: crate::favicons::url_for(&b.url) }).collect();
            pages::bookmarks_page(&marks, &store.folders)
        }
        "downloads-mini" => crate::downloads_ui::mini_page(&downloads.lock().unwrap()),
        "downloads" => pages::downloads_page(&download_rows(&downloads.lock().unwrap()), store.get_bool("download_ask", false)),
        "settings" => settings_page(&store),
        "blocked" => {
            let q = parse_query(&query);
            netfilter::blocklist::build_page(q.get("host").map(String::as_str).unwrap_or(""),
                                             q.get("domain").map(String::as_str).unwrap_or(""))
        }
        other => match crate::features::features_serve(&store, other, &query) {
            Some(h) => h,
            None => return not_found(),
        },
    };
    html_response(html)
}

pub fn parse_query(q: &str) -> std::collections::HashMap<String, String> {
    q.split('&').filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), urlencoding::decode(&v.replace('+', " ")).map(|c| c.to_string()).unwrap_or_default()))
        .collect()
}

fn home_settings(store: &Store) -> pages::HomeSettings {
    serde_json::from_value(Value::Object(store.settings.clone())).unwrap_or_default()
}

fn start_page(store: &Store) -> String {
    let settings = home_settings(store);
    let mut tiles = if settings.home_shortcuts_mode == "most_visited" {
        pages::most_visited(&history_rows(store), 8)
    } else {
        settings.home_shortcuts.clone()
    };
    for t in &mut tiles {
        t.icon = crate::favicons::url_for(&t.url);
    }
    let key = store.get_str("search_engine");
    let engine_name = SEARCH_ENGINES.iter().find(|e| e.0 == key).map(|e| e.1).unwrap_or("DuckDuckGo").to_string();
    let background_url = (settings.home_bg == "image").then(|| home_photo(&settings.home_bg_image)).flatten()
        .map(|p| {
            let v = std::fs::metadata(&p).and_then(|m| m.modified()).ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
            format!("{}home/background?v={v}", crate::store::INTERNAL_PREFIX)
        });
    pages::start_page(&settings, &tiles, &pages::StartEnv { engine_name, background_url })
}

/// The homepage photo, only if the setting names a `background.<ext>` file in a `homepage` folder (where Pelagic,
/// Rust or Python, keeps its copy) that exists.
fn home_photo(path: &str) -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(path);
    let name = p.file_name()?.to_str()?.to_ascii_lowercase();
    let in_homepage = p.parent()?.file_name()?.to_str()?.eq_ignore_ascii_case("homepage");
    (in_homepage && name.starts_with("background.") && p.is_file()).then_some(p)
}

fn photo_mime(b: &[u8]) -> Option<&'static str> {
    Some(if b.starts_with(b"\x89PNG") { "image/png" } else if b.starts_with(&[0xFF, 0xD8]) { "image/jpeg" }
         else if b.starts_with(b"GIF8") { "image/gif" } else if b.starts_with(b"BM") { "image/bmp" }
         else if b.len() > 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" { "image/webp" } else { return None })
}

/// "Choose photo…": `data` is the picked file as a data: URL. Saved as <profile>/homepage/background.<ext>.
fn save_home_photo(store: &mut Store, data: &str) -> bool {
    use base64::Engine;
    let Some(b64) = data.split_once(";base64,").map(|(_, b)| b) else { return false };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.trim()) else { return false };
    let Some(mime) = photo_mime(&bytes).filter(|_| bytes.len() <= 15 * 1024 * 1024) else { return false };
    let ext = mime.trim_start_matches("image/").replace("jpeg", "jpg");
    let dir = store.root.join("homepage");
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    for old in ["png", "jpg", "gif", "bmp", "webp"] {
        let _ = std::fs::remove_file(dir.join(format!("background.{old}")));
    }
    let path = dir.join(format!("background.{ext}"));
    if std::fs::write(&path, &bytes).is_err() {
        return false;
    }
    store.set("home_bg_image", serde_json::json!(path.to_string_lossy()));
    true
}

fn history_rows(store: &Store) -> Vec<pages::HistoryEntry> {
    store.history.iter().map(|e| pages::HistoryEntry {
        url: e.url.clone(), title: e.title.clone(), visits: e.visits as i64, last: e.last,
        icon: crate::favicons::url_for(&e.url) }).collect()
}

fn download_rows(d: &[DownloadItem]) -> Vec<pages::Download> {
    d.iter().rev().map(|i| {
        let state = match i.state.as_str() {
            "downloading" => pages::DownloadState::Running,
            "failed" => pages::DownloadState::Failed,
            _ if !std::path::Path::new(&i.path).exists() => pages::DownloadState::Missing,
            _ => pages::DownloadState::Done,
        };
        let total = std::fs::metadata(&i.path).map(|m| m.len()).unwrap_or(0);
        pages::Download {
            id: i.id as u64,
            url: i.url.clone(),
            file: std::path::Path::new(&i.path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            path: i.path.clone(),
            host: i.url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").to_string(),
            received: total,
            total,
            state,
            time: i.started,
            ..Default::default()
        }
    }).collect()
}

fn esc(s: &str) -> String {
    pages::escape(s)
}

fn settings_page(store: &Store) -> String {
    let opts: String = SEARCH_ENGINES.iter().map(|(k, n, _)| format!(
        "<option value={k} {s}>{n}</option>", s = if store.get_str("search_engine") == *k { "selected" } else { "" })).collect();
    let checked = |k: &str, d: bool| if store.get_bool(k, d) { "checked" } else { "" };
    let lines = |k: &str| store.get(k).as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join("\n")).unwrap_or_default();
    let proxy = store.get("proxy");
    let p = |k: &str| esc(proxy.get(k).and_then(|v| v.as_str()).unwrap_or(""));
    let mode = proxy.get("mode").and_then(|v| v.as_str()).unwrap_or("system").to_string();
    let modes: String = [("system", "Use the computer's settings (and any VPN app)"), ("direct", "No proxy"),
                         ("http", "HTTP proxy"), ("socks5", "SOCKS5 proxy (VPN services, Tor)")]
        .iter().map(|(k, n)| format!("<option value={k} {s}>{n}</option>", s = if mode == *k { "selected" } else { "" })).collect();
    format!(r#"<!doctype html><html><head><meta charset=utf-8><title>Settings</title><style>
body{{margin:0;background:#0f1720;color:#e8eef4;font:14px/1.5 'Segoe UI',system-ui,sans-serif}}
main{{max-width:760px;margin:0 auto;padding:28px 24px}} h1{{font-weight:600}} h2{{font-size:16px;margin-top:28px;color:#FFB98A}}
input,select,textarea{{background:#0b131b;color:#e8eef4;border:1px solid #2b3b4c;border-radius:6px;padding:5px 8px;font:inherit}}
textarea{{width:100%;height:90px}} .muted{{color:#93a4b5;font-size:13px}} label{{display:block;margin:6px 0}} .lnk{{color:#FFB98A;cursor:pointer}}
</style></head><body><main><h1>Settings</h1>
<h2>General</h2>
<label>Search engine <select data-k=search_engine>{opts}</select></label>
<label>Home page <input data-k=home value="{home}" placeholder="pelagic://start"></label>
<label><input type=checkbox data-k=bookmarks_bar {bar}> Show the bookmarks bar</label>
<label><input type=checkbox data-k=download_ask {ask}> Ask where to save each download</label>
<label>When a download starts <select data-k=downloads_ui>{dlui}</select></label>
<h2 id=ai>AI</h2>
<p><button onclick="send('openrouter_signin')">Sign in with OpenRouter…</button></p>
<div class=muted>Log in instead of pasting an API key: one OpenRouter account gives Pelagic AI Claude, GPT, Gemini and hundreds
of other models. API keys saved in the regular Pelagic, and keys in environment variables, work here too.</div>
<h2>Privacy and safety</h2>
<label><input type=checkbox data-k=safe_browsing {safe}> Warn me before opening dangerous or deceptive sites</label>
<div class=muted>Checked on this computer against public phishing and malware lists; the sites you visit aren't sent anywhere.</div>
<p><span class=lnk data-open="pelagic://passwords">Passwords</span> · <span class=lnk data-open="pelagic://autofill">Addresses and cards</span> ·
<span class=lnk data-open="pelagic://permissions">Site permissions</span> · <span class=lnk data-open="pelagic://extensions">Extensions</span> ·
<span class=lnk data-open="pelagic://automations">Automations</span> · <span class=lnk data-open="pelagic://sync">Sync</span> ·
<span class=lnk data-open="pelagic://profiles">Profiles</span></p>
<h2>Ads and blocked domains</h2>
<label><input type=checkbox data-k=adblock {ad}> Block ads and trackers (EasyList and EasyPrivacy)</label>
<label><input type=checkbox data-k=domain_block {db}> Block these domains and their subdomains everywhere (like Pi-hole)</label>
<textarea data-k=blocked_domains data-lines placeholder="example.com">{blocked}</textarea>
<div class=muted>Blocklists to download (hosts files or domain lists), one address per line:</div>
<textarea data-k=blocklist_urls data-lines placeholder="https://raw.githubusercontent.com/StevenBlack/hosts/master/hosts">{lists}</textarea>
<div class=muted>Never block:</div>
<textarea data-k=allowed_domains data-lines>{allowed}</textarea>
<h2>Proxy and VPN</h2>
<label>Connection <select id=pmode>{modes}</select></label>
<label>Server <input id=phost value="{phost}" placeholder="127.0.0.1"> Port <input id=pport value="{pport}" size=6 placeholder="1080"></label>
<div class=muted>Takes effect when Pelagic restarts. A VPN app on this computer already covers Pelagic with the first choice.</div>
</main><script>
const send=(cmd,x)=>window.ipc.postMessage(JSON.stringify(Object.assign({{cmd}},x||{{}})));
document.querySelectorAll('[data-k]').forEach(el=>el.addEventListener('change',()=>{{
  let v = el.type==='checkbox' ? el.checked : el.value;
  if (el.hasAttribute('data-lines')) v = el.value.split('\n').map(s=>s.trim()).filter(Boolean);
  send('set',{{key:el.dataset.k,value:v}});
}}));
document.querySelectorAll('[data-open]').forEach(a=>a.addEventListener('click',e=>{{e.preventDefault();send('open',{{url:a.dataset.open,newTab:false}});}}));
const proxy=()=>send('set',{{key:'proxy',value:{{mode:pmode.value,host:phost.value.trim(),port:pport.value.trim()}}}});
[pmode,phost,pport].forEach(e=>e.addEventListener('change',proxy));
</script></body></html>"#,
        dlui = [("overlay", "Show a downloads bubble under the toolbar"), ("tab", "Open the downloads page in a new tab"),
                ("window", "Open a small Downloads window")].iter().map(|(k, n)| format!("<option value={k} {s}>{n}</option>",
                s = if crate::downloads_ui::mode_of(store) == *k { "selected" } else { "" })).collect::<String>(),
        home = esc(&store.get_str("home")), bar = checked("bookmarks_bar", true), ask = checked("download_ask", false),
        ad = checked("adblock", true), db = checked("domain_block", true), safe = checked("safe_browsing", true),
        blocked = esc(&lines("blocked_domains")), lists = esc(&lines("blocklist_urls")), allowed = esc(&lines("allowed_domains")),
        phost = p("host"), pport = p("port"))
}

/// Commands from Pelagic's own pages (the caller has already checked the page is one of ours).
pub fn handle(app: &mut App, msg: &Value) -> Effect {
    let cmd = msg["cmd"].as_str().unwrap_or("");
    let s = |k: &str| msg[k].as_str().unwrap_or("").to_string();
    let new_tab = msg["new_tab"].as_bool().or(msg["newTab"].as_bool()).unwrap_or(false);
    let mut store = app.store.lock().unwrap();
    match cmd {
        "search" => {
            let q = s("query");
            if q.trim().is_empty() { return Effect::None; }
            Effect::Open { url: store.search_url(q.trim()), new_tab: false }
        }
        "open" => Effect::Open { url: s("url"), new_tab },
        "open_settings" => Effect::Open { url: "pelagic://settings".into(), new_tab: true },
        // start page
        "shortcut_add" | "shortcut_set" | "shortcut_remove" => {
            let mut list: Vec<Value> = store.get("home_shortcuts").as_array().cloned().unwrap_or_default();
            let index = msg["index"].as_u64().map(|i| i as usize);
            let item = json!({"title": s("title"), "url": pages::normalize_url(&s("url"))});
            match (cmd, index) {
                ("shortcut_add", _) if list.len() < pages::MAX_SHORTCUTS && !s("url").trim().is_empty() => list.push(item),
                ("shortcut_set", Some(i)) if i < list.len() => list[i] = item,
                ("shortcut_remove", Some(i)) if i < list.len() => { list.remove(i); }
                _ => return Effect::None,
            }
            store.set("home_shortcuts", Value::Array(list));
            Effect::Refresh("start")
        }
        "home_set_image" => {
            save_home_photo(&mut store, msg["data"].as_str().unwrap_or(""));
            Effect::None
        }
        "home_save" => {
            if let Value::Object(map) = &msg["settings"] {
                for (k, v) in map {
                    // the photo's path is set by home_set_image; the page only shows its file name
                    if k == "home_bg_image" && v.as_str().is_some_and(|s| !s.is_empty()) {
                        continue;
                    }
                    if k.starts_with("home_") {
                        store.settings.insert(k.clone(), v.clone());
                    }
                }
                store.save_settings();
            }
            Effect::Refresh("start")
        }
        // history
        "history_delete" => {
            for u in msg["urls"].as_array().into_iter().flatten().filter_map(|v| v.as_str()) {
                store.remove_history(u);
            }
            Effect::None
        }
        "history_remove" => { store.remove_history(&s("url")); Effect::None }
        "history_clear" => { store.clear_history(); Effect::None }
        // bookmarks
        "bookmark_remove" => { store.remove_bookmark(&s("url")); Effect::Render }
        "bookmark_edit" => {
            store.edit_bookmark(&s("url"), msg["title"].as_str(), msg["folder"].as_str(), msg["new_url"].as_str());
            Effect::Render
        }
        "bookmark_move" => { store.edit_bookmark(&s("url"), None, Some(&s("folder")), None); Effect::Render }
        "bookmark_open_all" => {
            let folder = s("folder");
            let urls: Vec<String> = store.bookmarks.iter()
                .filter(|b| b.folder.as_deref().unwrap_or("") == folder).map(|b| b.url.clone()).collect();
            drop(store);
            for u in urls {
                app.open(&u, true);
            }
            Effect::None
        }
        "folder_add" => { store.add_folder(&s("name")); Effect::None }
        "folder_rename" => { store.rename_folder(&s("old"), &s("new")); Effect::Render }
        "folder_delete" => { store.delete_folder(&s("name"), msg["keep_bookmarks"].as_bool().unwrap_or(true)); Effect::Render }
        // downloads
        "download_open" | "download_show" | "download_folder" => {
            let id = msg["id"].as_u64().unwrap_or(0) as u32;
            if let Some(p) = app.downloads.lock().unwrap().iter().find(|d| d.id == id).map(|d| d.path.clone()) {
                open_path(&p, cmd != "download_open");
            }
            Effect::None
        }
        "download_retry" => {
            let id = msg["id"].as_u64().unwrap_or(0) as u32;
            let url = app.downloads.lock().unwrap().iter().find(|d| d.id == id).map(|d| d.url.clone());
            url.map(|u| Effect::Open { url: u, new_tab: true }).unwrap_or(Effect::None)
        }
        "download_remove" => {
            let id = msg["id"].as_u64().unwrap_or(0) as u32;
            app.downloads.lock().unwrap().retain(|d| d.id != id);
            Effect::None
        }
        "downloads_clear" => { app.downloads.lock().unwrap().retain(|d| d.state == "downloading"); Effect::Refresh("downloads") }
        "downloads_open_folder" => {
            if let Some(d) = dirs::download_dir() { open_path(&d.to_string_lossy(), false); }
            Effect::None
        }
        "download_ask" => { store.set("download_ask", Value::Bool(msg["value"].as_bool().unwrap_or(false))); Effect::None }
        // settings page
        "openrouter_signin" => {
            drop(store);
            app.openrouter_signin();
            Effect::None
        }
        "set" => {
            let key = s("key");
            let allowed = key.starts_with("home") || matches!(key.as_str(), "search_engine" | "bookmarks_bar" | "download_ask" | "downloads_ui"
                | "adblock" | "domain_block" | "blocked_domains" | "allowed_domains" | "blocklist_urls" | "proxy"
                | "safe_browsing");
            if !allowed { return Effect::None; }
            store.set(&key, msg["value"].clone());
            drop(store);
            if matches!(key.as_str(), "domain_block" | "blocked_domains" | "allowed_domains" | "blocklist_urls") {
                app.refresh_domains();
            }
            if key == "bookmarks_bar" { Effect::Layout } else { Effect::Render }
        }
        _ => {
            drop(store);
            app.features_internal_command(msg).unwrap_or(Effect::None)
        }
    }
}

fn open_path(path: &str, reveal: bool) {
    #[cfg(windows)]
    {
        let _ = if reveal {
            std::process::Command::new("explorer").arg(format!("/select,{path}")).spawn()
        } else {
            std::process::Command::new("explorer").arg(path).spawn()
        };
    }
    #[cfg(not(windows))]
    {
        let target = if reveal {
            std::path::Path::new(path).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
        } else {
            path.to_string()
        };
        let _ = std::process::Command::new("xdg-open").arg(target).spawn();
    }
}
